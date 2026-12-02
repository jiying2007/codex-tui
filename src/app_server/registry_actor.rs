//! Registry actor: native authority plus bounded read-only local writer observation.
use super::*;

pub(super) async fn run_registry_actor(
    mut rpc: RpcSession,
    initial_threads: Vec<ThreadSummary>,
    mut status: BackendStatus,
    tx: watch::Sender<BackendSnapshot>,
    conversation_tx: mpsc::Sender<ConversationEvent>,
    mut command_rx: mpsc::Receiver<BackendCommand>,
    setup: (Option<RegistryHydration>, ResolvedAppServerTarget, WatchSet),
) {
    let (mut hydration, target, watched_threads) = setup;
    let _watch_guard = WatchSetGuard::new(watched_threads.clone());
    let mut history_changes = watched_threads.changes();
    let mut generation = 0_u64;
    let mut threads = by_id(initial_threads);
    let writer_home = local_writer::local_home(&target, &status);
    let mut writer_tick = tokio::time::interval(Duration::from_secs(3));
    writer_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut writer_scan = JoinSet::new();
    let mut writer_read_cursor = None;
    let mut missing_writer_reads = BTreeSet::new();
    let mut pending_requests: BTreeMap<RpcRequestId, PendingServerRequest> = BTreeMap::new();
    let mut goal_supported: Option<bool> = None;
    let mut search_generation = 0_u64;
    let mut search_tasks = JoinSet::new();
    let mut active_search_query = String::new();
    let mut goal_probed = BTreeSet::new();
    let mut goal_queued = BTreeSet::new();
    let mut goal_probe_queue = VecDeque::new();
    reset_eager_goal_queue(
        &threads,
        &goal_probed,
        &mut goal_queued,
        &mut goal_probe_queue,
    );

    let mut refresh = tokio::time::interval(REFRESH_INTERVAL);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    refresh.tick().await;
    let mut authoritative_refresh_queued = false;

    let mut hydration_tick = tokio::time::interval(REGISTRY_HYDRATION_YIELD_INTERVAL);
    hydration_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut hydration_pending_publish = false;
    let mut reconcile: Option<RegistryReconcile> = None;
    let mut loaded_hydration = Some(LoadedIdHydration::default());

    let mut goal_probe = tokio::time::interval(GOAL_PROBE_INTERVAL);
    goal_probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    goal_probe.tick().await;

    loop {
        // An awaited RPC can yield on a pending interactive server request.
        // Drain that semantic backlog *before* serving newly queued commands,
        // otherwise the actor can immediately enter another 5-second RPC.
        let semantic_backlog = rpc.has_queued_messages();
        let desired_subscriptions = subscriptions::desired(&watched_threads, &pending_requests);
        let subscription_action = (!semantic_backlog)
            .then(|| rpc.subscriptions.next_action(&desired_subscriptions))
            .flatten()
            .filter(|(_, subscribe)| !*subscribe || command_rx.is_empty());
        let subscription_deadline = rpc.subscriptions.deadline();
        let registry_page_can_advance =
            (hydration.is_some() || reconcile.is_some() || loaded_hydration.is_some())
                && !semantic_backlog;
        tokio::select! {
            biased;
            _ = history_changes.changed() => {}
            _ = tokio::time::sleep_until(subscription_deadline.unwrap_or_else(|| tokio::time::Instant::now() + REFRESH_INTERVAL)), if subscription_deadline.is_some() && !semantic_backlog => {
                self_quarantine(&mut rpc, &anyhow!("App Server subscription acknowledgement timed out; connection stopped without replaying the request"));
            }
            _ = std::future::ready(()), if subscription_action.is_some() => {
                let (thread_id, subscribe) = subscription_action.expect("checked subscription work");
                match rpc.change_subscription(&thread_id, subscribe).await {
                    Ok(()) if subscribe => {
                        subscriptions::refresh_owned(&mut rpc, thread_id, &watched_threads, &conversation_tx).await;
                    }
                    Ok(()) => {}
                    Err(error) => {
                        status.error = Some(format!("App Server subscription change failed: {error}"));
                        generation = generation.saturating_add(1);
                        let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                    }
                }
            }
            command = command_rx.recv(), if !semantic_backlog => {
                let Some(command) = command else {
                    return;
                };
                match command {
                    BackendCommand::SubmitUserResponse(submission) => {
                        let ticket = submission.ticket;
                        let outcome = user_response::send(&mut rpc, &mut pending_requests, &threads, submission).await;
                        let unknown = matches!(&outcome, crate::user_response::UserResponseOutcome::Unknown(_));
                        send_conversation_event(&conversation_tx, ConversationEvent::UserResponse { ticket, outcome }).await;
                        if unknown {
                            status.connected = false;
                            status.error = Some("interactive response transport failed; delivery unconfirmed; connection stopped".into());
                            generation = generation.saturating_add(1);
                            let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                            return;
                        }
                    }
                    BackendCommand::LoadConversation(thread_id) => {
                        if !watched_threads.contains(&thread_id.0) { continue; }
                        let readable = rpc.ensure_readable(&thread_id).await;
                        hydration_pending_publish |= rpc.subscriptions.external_writer(&thread_id.0);
                        match readable {
                            Ok(()) if watched_threads.contains(&thread_id.0) => {
                                emit_conversation_load(&mut rpc, thread_id, &conversation_tx).await;
                            }
                            Ok(()) => {}
                            Err(error) => {
                                send_conversation_event(&conversation_tx, ConversationEvent::Failed {
                                    thread_id, error: format!("subscribe to conversation: {error}"),
                                }).await;
                            }
                        }
                    }
                    BackendCommand::LoadOlderConversation {
                        thread_id,
                        turn_cursor,
                        item_cursor,
                    } => {
                        if !watched_threads.contains(&thread_id.0) { continue; }
                        match async {
                            rpc.ensure_readable(&thread_id).await?;
                            load_older_conversation(
                            &mut rpc,
                            thread_id.clone(),
                            turn_cursor.clone(),
                            item_cursor.clone(),
                            ).await
                        }.await
                        {
                            Ok(page) => {
                                hydration_pending_publish |= rpc.subscriptions.external_writer(&thread_id.0);
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::OlderLoaded { page, turn_cursor, item_cursor },
                                )
                                .await;
                            }
                            Err(error) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::OlderFailed {
                                        thread_id,
                                        turn_cursor,
                                        item_cursor,
                                        error: error.to_string(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                    BackendCommand::SubmitPrompt {
                        thread_id,
                        request_id,
                        text,
                        active_turn_id,
                    } => {
                        match submit_prompt(
                            &mut rpc,
                            &mut threads,
                            &thread_id,
                            text,
                            active_turn_id,
                        )
                        .await
                        {
                            Ok(turn_id) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::PromptSubmitted {
                                        thread_id: thread_id.clone(),
                                        request_id,
                                        turn_id,
                                    },
                                )
                                .await;
                                emit_conversation_load(
                                    &mut rpc,
                                    thread_id,
                                    &conversation_tx,
                                )
                                .await;
                            }
                            Err(error) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::PromptFailed {
                                        thread_id,
                                        request_id,
                                        error: error.to_string(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                    BackendCommand::SubmitHandoff {
                        thread_id,
                        request_id,
                        text,
                        expected_cwd,
                    } => {
                        match submit_handoff(
                            &mut rpc,
                            &mut threads,
                            &thread_id,
                            text,
                            &expected_cwd,
                        )
                        .await
                        {
                            Ok(turn_id) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::PromptSubmitted {
                                        thread_id: thread_id.clone(),
                                        request_id,
                                        turn_id,
                                    },
                                )
                                .await;
                                emit_conversation_load(
                                    &mut rpc,
                                    thread_id,
                                    &conversation_tx,
                                )
                                .await;
                            }
                            Err(error) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::PromptFailed {
                                        thread_id,
                                        request_id,
                                        error: error.to_string(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                    BackendCommand::InterruptTurn { thread_id, turn_id } => {
                        match interrupt_turn(&mut rpc, &thread_id, &turn_id).await {
                            Ok(()) => {
                                emit_conversation_load(
                                    &mut rpc,
                                    thread_id,
                                    &conversation_tx,
                                )
                                .await;
                            }
                            Err(error) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::Failed {
                                        thread_id,
                                        error: error.to_string(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                    BackendCommand::RefreshGoal(thread_id) => {
                        match load_goal(&mut rpc, thread_id.clone()).await {
                            Ok(Some(goal)) => {
                                goal_supported = Some(true);
                                goal_probed.insert(thread_id.0.clone());
                                mark_goal_supported(&mut status);
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::GoalObserved(goal),
                                )
                                .await;
                            }
                            Ok(None) => {
                                goal_supported = Some(true);
                                goal_probed.insert(thread_id.0.clone());
                                mark_goal_supported(&mut status);
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::GoalCleared(thread_id),
                                )
                                .await;
                            }
                            Err(error) if is_goal_unsupported(&error) => {
                                goal_supported = Some(false);
                                goal_probe_queue.clear();
                                goal_queued.clear();
                                mark_goal_unsupported(&mut status);
                            }
                            Err(error) => {
                                status.error = Some(format!("Goal refresh failed: {error}"));
                            }
                        }
                    }
                    BackendCommand::SearchTranscript(query) => {
                        // Read-only full-history search never monopolizes the live
                        // registry/approval/prompt connection. Only one isolated
                        // auxiliary target session exists at a time.
                        search_tasks = JoinSet::new();
                        search_generation = search_generation.saturating_add(1);
                        let generation = search_generation;
                        active_search_query = query.clone();
                        let search_target = target.clone();
                        let expected_home = status.codex_home.clone();
                        search_tasks.spawn(async move {
                            let result = tokio::time::timeout(
                                SEARCH_TOTAL_TIMEOUT,
                                isolated_transcript_search(&search_target, query.clone(), expected_home.as_deref()),
                            )
                            .await
                            .unwrap_or_else(|_| Err(anyhow!(
                                "transcript search exceeded bounded {}s deadline",
                                SEARCH_TOTAL_TIMEOUT.as_secs()
                            )));
                            (generation, query, result)
                        });
                    }
                    BackendCommand::JumpToTranscriptHit(hit) => {
                        let thread_id = hit.thread_id.clone();
                        if !watched_threads.contains(&thread_id.0) { continue; }
                        match async {
                            rpc.ensure_readable(&thread_id).await?;
                            load_transcript_hit(&mut rpc, &hit).await
                        }.await {
                            Ok(page) => {
                                hydration_pending_publish |= rpc.subscriptions.external_writer(&thread_id.0);
                                let item_id = hit.item_id.clone().unwrap_or_default();
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::TranscriptSearchJumpLoaded {
                                        page,
                                        item_id,
                                    },
                                )
                                .await;
                            }
                            Err(error) => {
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::Failed {
                                        thread_id,
                                        error: error.to_string(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                    BackendCommand::StartThread { cwd } => {
                        lifecycle::handle_start_thread(
                            &mut rpc,
                            cwd,
                            &mut threads,
                            &mut status,
                            &mut generation,
                            &tx,
                            &conversation_tx,
                        )
                        .await;
                        hydration_pending_publish = true;
                    }
                    BackendCommand::ForkThread { thread_id } => {
                        lifecycle::handle_fork_thread(
                            &mut rpc,
                            thread_id,
                            &mut threads,
                            &mut status,
                            &mut generation,
                            &tx,
                            &conversation_tx,
                        )
                        .await;
                        hydration_pending_publish = true;
                    }
                }
            }
            _ = writer_tick.tick(), if !semantic_backlog => {
                if let Some(home) = &writer_home
                    && writer_scan.is_empty()
                {
                    let home = home.clone();
                    writer_scan.spawn_blocking(move || local_writer::scan(&home));
                }
                local_writer::refresh_one(
                    &mut rpc, &watched_threads, &conversation_tx, &mut writer_read_cursor,
                ).await;
            }
            result = writer_scan.join_next(), if !semantic_backlog && !writer_scan.is_empty() => {
                match result {
                    Some(Ok(Ok(mut ids))) => {
                        // Loaded inventory and confirmed subscriptions belong to this
                        // actor. A kernel writer is not a claim of model activity.
                        ids.retain(|id| !rpc.subscriptions.confirmed(id)
                            && threads.get(id).is_none_or(|thread| thread.metadata.loaded != Some(true)));
                        missing_writer_reads.retain(|id| ids.contains(id));
                        let changed = rpc.subscriptions.set_writer_locks(ids.clone());
                        mark_optional_capability(&mut status, "local-writer-lock-observation", true);
                        if hydration.is_none() && reconcile.is_none() && loaded_hydration.is_none()
                            && let Some(id) = ids.iter().find(|id| !threads.contains_key(*id)
                                && !missing_writer_reads.contains(*id)).cloned()
                        {
                            missing_writer_reads.insert(id.clone());
                            if let Ok(thread) = local_writer::read_missing_thread(&mut rpc, &id).await {
                                threads.insert(id, thread);
                                hydration_pending_publish = true;
                            }
                        }
                        hydration_pending_publish |= changed;
                    }
                    _ => {
                        // Failure is not evidence that all writers have exited.
                        mark_optional_capability(&mut status, "local-writer-lock-observation", false);
                        hydration_pending_publish = true;
                    }
                }
            }
            _ = hydration_tick.tick(), if registry_page_can_advance => {
                if let Some(state) = hydration.as_mut() {
                    match guarded_registry_page(
                        &mut rpc,
                        Some(state.cursor.clone()),
                        state.use_state_db_only,
                        state.optimized_query,
                        state.source_scope,
                        &mut state.budget,
                    )
                    .await
                    {
                        Ok(page) => {
                            let next_cursor = page.next_cursor;
                            state.optimized_query = page.optimized_query;
                            state.source_scope = page.source_scope;
                            merge_registry_hydration_page(
                                &mut threads,
                                page.threads,
                                &state.tombstones,
                            );
                            status.last_refresh_unix_ms = Some(now_unix_ms());

                            state.pages_since_publish =
                                state.pages_since_publish.saturating_add(1);
                            let hydration_complete = next_cursor.is_none();
                            let publish_due = hydration_publish_due(
                                state.pages_since_publish,
                                hydration_complete,
                            );

                            if let Some(next_cursor) = next_cursor {
                                state.cursor = next_cursor;
                                if publish_due {
                                    state.pages_since_publish = 0;
                                }
                            } else {
                                let scope = state.source_scope;
                                hydration = None;
                                status.registry_complete = true;
                                apply_registry_source_coverage(&mut status, scope);
                                if goal_supported != Some(false) {
                                    reset_eager_goal_queue(
                                        &threads,
                                        &goal_probed,
                                        &mut goal_queued,
                                        &mut goal_probe_queue,
                                    );
                                }
                            }
                            hydration_pending_publish |= publish_due;
                            hydration_tick.reset();
                        }
                        Err(error) => {
                            status.registry_complete = false;
                            status.error = Some(format!("Registry hydration failed: {error}"));
                            hydration = None;
                            hydration_pending_publish = true;
                        }
                    }
                } else if let Some(reconcile_state) = reconcile.as_mut() {
                    let state = &mut reconcile_state.hydration;
                    match guarded_registry_page(
                        &mut rpc,
                        Some(state.cursor.clone()),
                        state.use_state_db_only,
                        state.optimized_query,
                        state.source_scope,
                        &mut state.budget,
                    )
                    .await
                    {
                        Ok(page) => {
                            let next_cursor = page.next_cursor;
                            state.optimized_query = page.optimized_query;
                            state.source_scope = page.source_scope;
                            merge_registry_hydration_page(
                                &mut reconcile_state.candidate,
                                page.threads,
                                &state.tombstones,
                            );

                            if let Some(next_cursor) = next_cursor {
                                state.cursor = next_cursor;
                            } else {
                                let finished = reconcile.take().expect("reconcile state");
                                finish_registry_reconcile(finished, &mut threads, &mut status);
                                loaded_hydration = Some(LoadedIdHydration::default());
                                if goal_supported != Some(false) {
                                    reset_eager_goal_queue(
                                        &threads,
                                        &goal_probed,
                                        &mut goal_queued,
                                        &mut goal_probe_queue,
                                    );
                                }
                                hydration_pending_publish = true;
                            }
                            hydration_tick.reset();
                        }
                        Err(error) => {
                            status.registry_complete = false;
                            status.error = Some(format!("Registry reconcile failed: {error}"));
                            reconcile = None;
                            hydration_pending_publish = true;
                        }
                    }
                } else if loaded_hydration.is_some() {
                    let mut state = loaded_hydration.take().expect("loaded hydration state");
                    match guarded_loaded_page(&mut rpc, state.cursor.clone(), &mut state.budget).await {
                        Ok((ids, next_cursor)) => {
                            state.ids.extend(ids);
                            if let Some(next_cursor) = next_cursor {
                                state.cursor = Some(next_cursor);
                                loaded_hydration = Some(state);
                            } else {
                                finish_loaded_id_hydration(state, &mut threads, &mut status);
                                hydration_pending_publish = true;
                            }
                            hydration_tick.reset();
                        }
                        Err(error) => {
                            mark_loaded_unsupported(&mut status);
                            status.error = Some(format!("Loaded inventory incomplete: {error}"));
                            hydration_pending_publish = true;
                        }
                    }
                }
            }
            _ = goal_probe.tick(), if !semantic_backlog => {
                if goal_supported != Some(false)
                    && let Some(thread_id) = goal_probe_queue.pop_front()
                {
                    goal_queued.remove(&thread_id.0);
                    if !goal_probed.contains(&thread_id.0) {
                        match load_goal(&mut rpc, thread_id.clone()).await {
                            Ok(Some(goal)) => {
                                goal_supported = Some(true);
                                goal_probed.insert(thread_id.0.clone());
                                mark_goal_supported(&mut status);
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::GoalObserved(goal),
                                )
                                .await;
                            }
                            Ok(None) => {
                                goal_supported = Some(true);
                                goal_probed.insert(thread_id.0.clone());
                                mark_goal_supported(&mut status);
                                send_conversation_event(
                                    &conversation_tx,
                                    ConversationEvent::GoalCleared(thread_id),
                                )
                                .await;
                            }
                            Err(error) if is_goal_unsupported(&error) => {
                                goal_supported = Some(false);
                                goal_probe_queue.clear();
                                goal_queued.clear();
                                mark_goal_unsupported(&mut status);
                            }
                            Err(_) => {
                                goal_probed.insert(thread_id.0);
                            }
                        }
                    }
                }
            }
            _ = refresh.tick(), if !semantic_backlog && hydration.is_none() && reconcile.is_none() && loaded_hydration.is_none() => {
                authoritative_refresh_queued = false;
                match load_registry_with_page_limit(&mut rpc, true, Some(1)).await {
                    Ok(load) if load.registry_complete => {
                        apply_full_registry_refresh(
                            load.threads,
                            &mut threads,
                            &mut status,
                            load.source_scope,
                        );
                        loaded_hydration = Some(LoadedIdHydration::default());
                        hydration_tick.reset();
                        if goal_supported != Some(false) {
                            reset_eager_goal_queue(
                                &threads,
                                &goal_probed,
                                &mut goal_queued,
                                &mut goal_probe_queue,
                            );
                        }
                        generation = generation.saturating_add(1);
                        let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                    }
                    Ok(load) if load.hydration.is_some() => {
                        reconcile = Some(RegistryReconcile {
                            hydration: load.hydration.expect("checked Registry continuation"),
                            candidate: by_id(load.threads),
                            live_overrides: BTreeSet::new(),
                        });
                        hydration_tick.reset();
                    }
                    Ok(load) => {
                        status.registry_complete = false;
                        status.error = load.error;
                        generation = generation.saturating_add(1);
                        let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                    }
                    Err(error) => {
                        status.registry_complete = false;
                        status.error = Some(error.to_string());
                        generation = generation.saturating_add(1);
                        let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                    }
                }
            }
            search_done = search_tasks.join_next(), if !semantic_backlog && !search_tasks.is_empty() => {
                if let Some(Ok((completed_generation, query, result))) = search_done {
                    if completed_generation != search_generation {
                        continue;
                    }
                    match result {
                        Ok(results) => {
                            mark_optional_capability(&mut status, "thread/search", true);
                            send_conversation_event(
                                &conversation_tx,
                                ConversationEvent::TranscriptSearchLoaded(results),
                            ).await;
                        }
                        Err(error) => {
                            if is_transcript_search_unsupported(&error) {
                                mark_optional_capability(&mut status, "thread/search", false);
                            }
                            send_conversation_event(
                                &conversation_tx,
                                ConversationEvent::TranscriptSearchFailed {
                                    query,
                                    error: error.to_string(),
                                },
                            ).await;
                        }
                    }
                } else {
                    send_conversation_event(
                        &conversation_tx,
                        ConversationEvent::TranscriptSearchFailed {
                            query: active_search_query.clone(),
                            error: "isolated transcript search task failed".into(),
                        },
                    ).await;
                }
            }
            message = rpc.read_message() => {
                match message {
                    Ok(Some(message)) => {
                        // Recover metadata from upstream, not by manufacturing a
                        // thread on a notification without its Thread object.
                        let authoritative_refresh_required =
                            requires_authoritative_registry_refresh(&message);
                        if authoritative_refresh_required && !authoritative_refresh_queued {
                            authoritative_refresh_queued = true;
                            refresh.reset_at(tokio::time::Instant::now());
                        }
                        if let Some(loaded_hydration) = loaded_hydration.as_mut() {
                            observe_loaded_hydration_message(loaded_hydration, &message);
                        }
                        if let Some(hydration) = hydration.as_mut() {
                            observe_registry_hydration_message(hydration, &message);
                        }
                        if let Some(reconcile) = reconcile.as_mut() {
                            observe_registry_hydration_message(&mut reconcile.hydration, &message);
                            observe_registry_reconcile_message(reconcile, &message);
                        }
                        let registry_changed = match handle_unsolicited(
                            &mut rpc,
                            message,
                            &mut threads,
                            &mut pending_requests,
                            &watched_threads,
                            &conversation_tx,
                        )
                        .await
                        {
                            Ok(changed) => changed,
                            Err(error) => {
                                status.error = Some(error.to_string());
                                true
                            }
                        };
                        if registry_changed {
                            generation = generation.saturating_add(1);
                            let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                            hydration_pending_publish = false;
                        }
                    }
                    Ok(None) => {
                        status.connected = false;
                        status.error = Some("codex app-server closed stdout".into());
                        generation = generation.saturating_add(1);
                        let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                        return;
                    }
                    Err(error) => {
                        status.connected = false;
                        status.error = Some(error.to_string());
                        generation = generation.saturating_add(1);
                        let _ = tx.send(local_writer::snapshot(generation, &threads, &status, &rpc.subscriptions));
                        return;
                    }
                }
            }
        }

        if hydration_pending_publish && !rpc.has_queued_messages() {
            generation = generation.saturating_add(1);
            let _ = tx.send(local_writer::snapshot(
                generation,
                &threads,
                &status,
                &rpc.subscriptions,
            ));
            hydration_pending_publish = false;
        }
    }
}

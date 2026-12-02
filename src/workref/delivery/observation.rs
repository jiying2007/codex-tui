//! Native result references only; never persist or interpret assistant message text.
use super::*;
use crate::conversation::{ConversationItemKind, ConversationPage};
use std::collections::{BTreeMap, BTreeSet};

const MAX_OBSERVED_ITEMS: usize = 8;

fn valid_item_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

pub(in crate::workref) fn validate_observed_items(handoff: &HandoffRef) -> Result<()> {
    let items = &handoff.observed_assistant_items;
    ensure!(
        items.is_empty() || handoff.status == "completed",
        "assistant result references require a completed native handoff"
    );
    ensure!(
        items.len() <= MAX_OBSERVED_ITEMS
            && items.iter().all(|id| valid_item_id(id))
            && items.iter().collect::<BTreeSet<_>>().len() == items.len(),
        "invalid or duplicate assistant result references"
    );
    Ok(())
}

struct Observation {
    status: &'static str,
    items: Vec<String>,
}

fn observation(
    sessions: &BTreeMap<String, SessionRef>,
    handoff: &HandoffRef,
    target: &str,
    home: &str,
    page: &ConversationPage,
) -> Option<Observation> {
    let to = sessions.get(&handoff.to_alias)?;
    if to.target_identity != target
        || to.codex_home != home
        || to.thread_id != page.thread_id.0
    {
        return None;
    }
    let turn_id = handoff.receipt.as_deref()?.strip_prefix("native-turn:")?;
    let status = match handoff.status.as_str() {
        "submitted" => native_terminal_state(page, turn_id)?,
        "completed" => {
            // A later item-only page can enrich an already durable completion.
            // Contradictory or nonterminal turn data cannot add references.
            if page.turns.iter().any(|turn| turn.id == turn_id)
                && native_terminal_state(page, turn_id) != Some("completed")
            {
                return None;
            }
            "completed"
        }
        _ => return None,
    };
    let mut items = Vec::new();
    if status == "completed" {
        for item in &page.items {
            if handoff.observed_assistant_items.len() + items.len() >= MAX_OBSERVED_ITEMS {
                break;
            }
            if item.turn_id == turn_id
                && item.kind == ConversationItemKind::Assistant
                && valid_item_id(&item.item_id)
                && !handoff.observed_assistant_items.contains(&item.item_id)
                && !items.contains(&item.item_id)
            {
                items.push(item.item_id.clone());
            }
        }
    }
    if status == handoff.status && items.is_empty() {
        return None;
    }
    Some(Observation { status, items })
}

pub fn has_terminal_observation(
    ledger: &WorkRefLedger,
    target: &str,
    home: &str,
    page: &ConversationPage,
) -> bool {
    ledger.items.values().any(|item| {
        item.handoffs.iter().any(|handoff| {
            observation(&item.sessions, handoff, target, home, page).is_some()
        })
    })
}

/// Exact recipient and turn only. Missing or truncated pages never prove that
/// all output was observed, and an observed assistant message is not acceptance.
pub fn observe_native_turns(
    ledger: &mut WorkRefLedger,
    target: &str,
    home: &str,
    page: &ConversationPage,
) -> bool {
    let mut changed = false;
    for item in ledger.items.values_mut() {
        for handoff in &mut item.handoffs {
            let Some(update) = observation(&item.sessions, handoff, target, home, page) else {
                continue;
            };
            handoff.status = update.status.into();
            handoff.observed_assistant_items.extend(update.items);
            changed = true;
        }
    }
    changed
}

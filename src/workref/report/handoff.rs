use super::*;

pub(super) fn row(index: usize, handoff: &HandoffRef, native: bool) -> Value {
    json!({
        "index": index,
        "fromAlias": handoff.from_alias,
        "toAlias": handoff.to_alias,
        "replyTo": handoff.reply_to,
        "status": handoff.status,
        "sourceCall": handoff.source_call,
        "observedAssistantItemIds": handoff.observed_assistant_items,
        "receiptAuthority": if native {
            "native-turn"
        } else if handoff.status == "acknowledged" {
            "manual-unverified"
        } else {
            "none"
        },
        "nativeTurnId": if native {
            handoff.receipt.as_deref().and_then(|value| value.strip_prefix("native-turn:"))
        } else {
            None
        },
    })
}

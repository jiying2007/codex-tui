//! A native source decision reference, never a reusable authorization.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceCallRef {
    pub turn_id: String,
    pub item_id: String,
}

impl SourceCallRef {
    pub fn valid_id(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 160
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            Self::valid_id(&self.turn_id) && Self::valid_id(&self.item_id),
            "invalid native source call reference"
        );
        Ok(())
    }
}

pub(super) fn validate_receipt(handoff: &HandoffRef) -> Result<()> {
    if let Some(source) = &handoff.source_call {
        ensure!(
            handoff.status != "prepared" && handoff.reply_to.is_none(),
            "source call evidence requires an admitted original handoff"
        );
        source.validate()?;
    }
    Ok(())
}

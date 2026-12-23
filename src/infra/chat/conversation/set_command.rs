use crate::infra::chat::Conversation;

use anyhow::{Result, anyhow};

/// The keys of `:set`: what tunes the model of the conversation, until the user leaves.
/// The other settings are in `config.yaml`, which `:config` opens and PenPen reloads.
pub(super) const SETTABLE: [&str; 5] = [
    "temperature",
    "top_p",
    "max_output_tokens",
    "reasoning",
    "use_tools",
];

impl Conversation {
    pub fn set_wrap(&mut self, value: &str) -> Result<()> {
        if value == "no" {
            self.settings.display.write().wrap = None;
        } else if value == "auto" {
            self.settings.display.write().wrap = Some(value.into());
        } else {
            value
                .parse::<u16>()
                .map_err(|_| anyhow!("Invalid wrap value"))?;
            self.settings.display.write().wrap = Some(value.into())
        }
        Ok(())
    }
}

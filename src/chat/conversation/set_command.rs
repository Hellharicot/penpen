use crate::chat::{AppContext, Conversation};
use crate::config::env::parse_value;

use anyhow::{Result, anyhow, bail};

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
    pub fn update(config: &AppContext, data: &str) -> Result<()> {
        // The value may be JSON with spaces.
        let (key, value) = match data.split_once(' ') {
            Some((key, value)) => (key, value.trim()),
            None => bail!("Usage: :set <key> <value>. If value is null, unset key."),
        };
        if value.is_empty() {
            bail!("Usage: :set <key> <value>. If value is null, unset key.");
        }
        let token = value.split_whitespace().next().unwrap_or(value);
        match key {
            "temperature" => {
                let value = parse_value(token)?;
                config.conversation.write().set_temperature(value);
            }
            "top_p" => {
                let value = parse_value(token)?;
                config.conversation.write().set_top_p(value);
            }
            "use_tools" => {
                let value = parse_value(token)?;
                config.conversation.write().set_use_tools(value);
            }
            "max_output_tokens" => {
                let value = parse_value(token)?;
                config.conversation.write().set_max_output_tokens(value);
            }
            "reasoning" => {
                config.conversation.write().set_reasoning(value);
            }
            _ => bail!("Unknown key '{key}'"),
        }
        Ok(())
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_model_is_tuned_here() {
        let global = AppContext::default();
        Conversation::update(&global, "temperature 0.2").unwrap();
        for key in ["ask_before", "stream", "compress_model", "debug"] {
            let err = Conversation::update(&global, &format!("{key} x")).unwrap_err();
            assert!(err.to_string().contains("Unknown key"), "{key}: {err}");
        }
    }
}

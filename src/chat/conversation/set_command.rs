use crate::chat::{AppContext, Conversation};
use crate::client::set_debug;
use crate::config::env::parse_value;

use anyhow::{Context, Result, anyhow, bail};

/// The keys of `:set`.
pub(super) const SETTABLE: [&str; 20] = [
    "temperature",
    "top_p",
    "use_tools",
    "search",
    "max_output_tokens",
    "reasoning",
    "save_session",
    "compress_threshold",
    "compress_keep_last",
    "compress_model",
    "compress_merge",
    "rag_reranker_model",
    "rag_top_k",
    "debug",
    "function_calling",
    "stream",
    "save",
    "highlight",
    "show_thinking",
    "approval",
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
            "search" => {
                let provider = match token {
                    "null" => None,
                    name => Some(serde_json::from_value(name.into())?),
                };
                config.settings.search.write().provider = provider;
            }
            "max_output_tokens" => {
                let value = parse_value(token)?;
                config.conversation.write().set_max_output_tokens(value);
            }
            "save_session" => {
                let value = parse_value(token)?;
                config.conversation.write().set_save_session(value);
            }
            "compress_threshold" => {
                let value = parse_value(token)?;
                config.conversation.write().set_compress_threshold(value);
            }
            "compress_keep_last" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.settings.sessions.write().compress_keep_last = value;
            }
            "compress_model" => {
                let value = parse_value(token)?;
                config.settings.sessions.write().compress_model = value;
            }
            "compress_merge" => {
                let value = token.parse::<bool>().with_context(|| "Invalid value")?;
                config.settings.sessions.write().compress_merge = value;
            }
            "rag_reranker_model" => {
                let value = parse_value(token)?;
                Self::set_rag_reranker_model(config, value)?;
            }
            "rag_top_k" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                Self::set_rag_top_k(config, value)?;
            }
            "debug" => {
                set_debug(token.parse().with_context(|| "Invalid value")?);
            }
            "function_calling" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                if value && config.tool_registry.write().functions.is_empty() {
                    bail!("Function calling cannot be enabled because no functions are installed.")
                }
                config.settings.tools.write().function_calling = value;
            }
            "stream" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.settings.run.write().stream = value;
            }
            "save" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.settings.sessions.write().save = value;
            }
            "highlight" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.settings.display.write().highlight = value;
            }
            "show_thinking" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.settings.display.write().show_thinking = value;
            }
            "approval" => config.settings.set_approval(token)?,
            "reasoning" => {
                config.conversation.write().set_reasoning(value)?;
            }
            _ => bail!("Unknown key '{key}'"),
        }
        Ok(())
    }

    pub fn set_save_session(&mut self, value: Option<bool>) {
        if let Some(session) = self.session.as_mut() {
            session.set_save_session(value);
        } else {
            self.settings.sessions.write().save_session = value;
        }
    }

    pub fn set_compress_threshold(&mut self, value: Option<usize>) {
        if let Some(session) = self.session.as_mut() {
            session.set_compress_threshold(value);
        } else {
            self.settings.sessions.write().compress_threshold = value.unwrap_or_default();
        }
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
    fn set_compress_model_updates_and_unsets_the_setting() {
        let global = AppContext::default();
        Conversation::update(&global, "compress_model openai:mini").unwrap();
        assert_eq!(
            global.settings.sessions.read().compress_model.as_deref(),
            Some("openai:mini")
        );

        Conversation::update(&global, "compress_model null").unwrap();
        assert_eq!(global.settings.sessions.read().compress_model, None);
    }

    #[test]
    fn set_approval_takes_one_of_the_levels() {
        let global = AppContext::default();
        assert_eq!(global.settings.approval().name(), "commit");
        Conversation::update(&global, "approval merge").unwrap();
        assert_eq!(global.settings.approval().name(), "merge");
        assert!(Conversation::update(&global, "approval never").is_err());
        assert_eq!(global.settings.approval().name(), "merge");
    }

    #[test]
    fn set_compress_keep_last_updates_the_setting() {
        let global = AppContext::default();
        Conversation::update(&global, "compress_keep_last 4").unwrap();
        assert_eq!(global.settings.sessions.read().compress_keep_last, 4);
    }

    #[test]
    fn set_compress_merge_updates_the_setting() {
        let global = AppContext::default();
        assert!(global.settings.sessions.read().compress_merge);
        Conversation::update(&global, "compress_merge false").unwrap();
        assert!(!global.settings.sessions.read().compress_merge);
        Conversation::update(&global, "compress_merge true").unwrap();
        assert!(global.settings.sessions.read().compress_merge);
    }
}

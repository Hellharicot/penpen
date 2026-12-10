use crate::chat::{AppContext, Conversation};
use crate::config::env::parse_value;

use anyhow::{Context, Result, anyhow, bail};

impl Conversation {
    pub fn update(config: &AppContext, data: &str) -> Result<()> {
        // `value` = tout le reste de la ligne (supporte le JSON avec espaces,
        // ex. `:set reasoning {"reasoning_effort": "high"}`).
        let (key, value) = match data.split_once(' ') {
            Some((key, value)) => (key, value.trim()),
            None => bail!("Usage: /set <key> <value>. If value is null, unset key."),
        };
        if value.is_empty() {
            bail!("Usage: /set <key> <value>. If value is null, unset key.");
        }
        // Premier token pour les clés historiques qui n'acceptent qu'un seul
        // token (comportement identique à l'ancien parsing par split_whitespace).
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
            "save_session" => {
                let value = parse_value(token)?;
                config.conversation.write().set_save_session(value);
            }
            "compress_threshold" => {
                let value = parse_value(token)?;
                config.conversation.write().set_compress_threshold(value);
            }
            "rag_reranker_model" => {
                let value = parse_value(token)?;
                Self::set_rag_reranker_model(config, value)?;
            }
            "rag_top_k" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                Self::set_rag_top_k(config, value)?;
            }
            "dry_run" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.settings.run.write().dry_run = value;
            }
            "function_calling" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                if value && config.settings.tools.write().functions.is_empty() {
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

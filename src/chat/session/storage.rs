//! Loading, saving and leaving a session, and exporting it for `:info`.
use super::{AutoName, RE_AUTONAME_PREFIX, Session};
use crate::chat::role::RoleLike;
use crate::chat::{Conversation, TEMP_SESSION_NAME};
use crate::client::{Model, ModelType};
use crate::config::ensure_parent_exists;

use anyhow::{Context, Result, bail};
use inquire::validator::Validation;
use inquire::{Confirm, Text};
use serde_json::json;

use std::fs::{read_to_string, write};
use std::path::Path;

impl Session {
    pub fn load(config: &Conversation, name: &str, path: &Path) -> Result<Self> {
        let content = read_to_string(path)
            .with_context(|| format!("Failed to load session {} at {}", name, path.display()))?;
        let mut session: Self =
            serde_yaml_ng::from_str(&content).with_context(|| format!("Invalid session {name}"))?;

        session.model = Model::retrieve_model(
            &config.settings.providers.read(),
            &session.model_id,
            ModelType::Chat,
        )?;

        if let Some(autoname) = name.strip_prefix("_/") {
            session.name = TEMP_SESSION_NAME.to_string();
            session.path = None;
            if let Ok(true) = RE_AUTONAME_PREFIX.is_match(autoname) {
                session.autoname = Some(AutoName::new(autoname[16..].to_string()));
            }
        } else {
            session.name = name.to_string();
            session.path = Some(path.display().to_string());
        }

        if let Some(role_name) = &session.role_name
            && let Ok(role) = config.retrieve_role(role_name)
        {
            session.role_prompt = role.prompt().to_string();
        }

        session.update_tokens();

        Ok(session)
    }

    pub fn export(&self) -> Result<String> {
        let mut data = json!({
            "path": self.path,
            "model": self.model().id(),
        });
        if let Some(temperature) = self.temperature() {
            data["temperature"] = temperature.into();
        }
        if let Some(top_p) = self.top_p() {
            data["top_p"] = top_p.into();
        }
        if let Some(use_tools) = self.use_tools() {
            data["use_tools"] = use_tools.into();
        }
        if let Some(save_session) = self.save_session() {
            data["save_session"] = save_session.into();
        }
        let (tokens, percent) = self.tokens_usage();
        data["total_tokens"] = tokens.into();
        if self.total_input_tokens > 0
            || self.total_output_tokens > 0
            || self.subagent_cost_usd > 0.0
        {
            data["billed_input_tokens"] = self.total_input_tokens.into();
            data["billed_cached_tokens"] = self.total_cached_tokens.into();
            data["billed_output_tokens"] = self.total_output_tokens.into();
            if self.subagent_input_tokens > 0 || self.subagent_output_tokens > 0 {
                data["subagent_input_tokens"] = self.subagent_input_tokens.into();
                data["subagent_cached_tokens"] = self.subagent_cached_tokens.into();
                data["subagent_output_tokens"] = self.subagent_output_tokens.into();
                data["subagent_cost_usd"] = format!("{:.4}", self.subagent_cost_usd).into();
            }
            if let Some(cost) = self.total_cost() {
                data["total_cost_usd"] = format!("{cost:.4}").into();
            }
        }
        if let Some(max_input_tokens) = self.model().max_input_tokens() {
            data["max_input_tokens"] = max_input_tokens.into();
        }
        if percent != 0.0 {
            data["total/max"] = format!("{percent}%").into();
        }
        data["messages"] = json!(self.messages);

        let output = serde_yaml_ng::to_string(&data)
            .with_context(|| format!("Unable to show info about session '{}'", self.name))?;
        Ok(output)
    }

    pub fn set_save_session(&mut self, value: Option<bool>) {
        if self.save_session != value {
            self.save_session = value;
            self.dirty = true;
        }
    }

    pub fn set_save_session_this_time(&mut self) {
        self.save_session_this_time = true;
    }

    pub fn exit(&mut self, session_dir: &Path, is_repl: bool) -> Result<()> {
        let mut save_session = self.save_session();
        if self.save_session_this_time {
            save_session = Some(true);
        }
        if self.dirty && !self.is_empty() && save_session != Some(false) {
            let mut session_dir = session_dir.to_path_buf();
            let mut session_name = self.name().to_string();
            if save_session.is_none() {
                if !is_repl {
                    return Ok(());
                }
                let ans = Confirm::new("Save session?").with_default(false).prompt()?;
                if !ans {
                    return Ok(());
                }
                if session_name == TEMP_SESSION_NAME {
                    session_name = Text::new("Session name:")
                        .with_validator(|input: &str| {
                            let input = input.trim();
                            if input.is_empty() {
                                Ok(Validation::Invalid("This name is required".into()))
                            } else if input == TEMP_SESSION_NAME {
                                Ok(Validation::Invalid("This name is reserved".into()))
                            } else {
                                Ok(Validation::Valid)
                            }
                        })
                        .prompt()?;
                }
            } else if save_session == Some(true) && session_name == TEMP_SESSION_NAME {
                session_dir = session_dir.join("_");
                ensure_parent_exists(&session_dir).with_context(|| {
                    format!("Failed to create directory '{}'", session_dir.display())
                })?;

                session_name = jiff::Zoned::now().strftime("%Y%m%dT%H%M%S").to_string();
                if let Some(autoname) = self.autoname() {
                    session_name = format!("{session_name}-{autoname}")
                }
            }
            let session_path = session_dir.join(format!("{session_name}.yaml"));
            self.save(&session_name, &session_path, is_repl)?;
        }
        Ok(())
    }

    pub fn save(&mut self, session_name: &str, session_path: &Path, is_repl: bool) -> Result<()> {
        ensure_parent_exists(session_path)?;

        self.path = Some(session_path.display().to_string());

        let content = serde_yaml_ng::to_string(&self)
            .with_context(|| format!("Failed to serde session '{}'", self.name))?;
        write(session_path, content).with_context(|| {
            format!(
                "Failed to write session '{}' to '{}'",
                self.name,
                session_path.display()
            )
        })?;

        if is_repl {
            println!("✓ Saved the session to '{}'.", session_path.display());
        }

        if self.name() != session_name {
            self.name = session_name.to_string()
        }

        self.dirty = false;

        Ok(())
    }

    pub fn guard_empty(&self) -> Result<()> {
        if !self.is_empty() {
            bail!(
                "Cannot perform this operation because the session has messages, please `.empty session` first."
            );
        }
        Ok(())
    }
}

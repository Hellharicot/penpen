//! Loading, saving and leaving a session, and exporting it for `:info`.
use super::Session;
use crate::chat::Conversation;
use crate::chat::conversation::format_cost;
use crate::chat::role::RoleLike;
use crate::client::Model;
use crate::config::ensure_parent_exists;
use crate::utils::ui::{self, say};

use anyhow::{Context, Result, bail};
use serde_json::json;

use std::fs::{read_to_string, write};
use std::path::Path;

/// `name`, or `folder/name`: a session stays in the folder of sessions.
pub(in crate::chat) fn check_session_name(name: &str) -> Result<(), String> {
    let is_plain = |part: &str| {
        !matches!(part, "" | "." | "..")
            && !part.contains('\\')
            // `C:name` is on another drive.
            && !(cfg!(windows) && part.contains(':'))
    };
    let parts: Vec<&str> = name.split('/').collect();
    match parts.len() <= 2 && parts.into_iter().all(is_plain) {
        true => Ok(()),
        false => Err(format!(
            "Invalid session name '{name}': use `name`, or `folder/name`"
        )),
    }
}

/// A name by the date for a temporary session, in `_/`, that no other has.
pub(in crate::chat) fn dated_name(dir: &Path) -> String {
    let date = jiff::Zoned::now().strftime("%Y%m%dT%H%M%S").to_string();
    let mut name = date.clone();
    let mut count = 1;
    while dir.join(format!("{name}.yaml")).exists() {
        count += 1;
        name = format!("{date}-{count}");
    }
    name
}

impl Session {
    pub fn load(config: &Conversation, name: &str, path: &Path) -> Result<Self> {
        let content = read_to_string(path)
            .with_context(|| format!("Failed to load session {} at {}", name, path.display()))?;
        let mut session: Self =
            serde_yaml_ng::from_str(&content).with_context(|| format!("Invalid session {name}"))?;

        session.model =
            Model::retrieve_model(&config.settings.providers.read(), &session.model_id)?;

        // Archived unnamed sessions live in `_/`, named by date.
        if name.starts_with("_/") {
            session.name = None;
            session.path = None;
        } else {
            session.name = Some(name.to_string());
            session.path = Some(path.display().to_string());
        }

        if let Some(role_name) = &session.role_name
            && let Ok(role) = config.retrieve_agent(role_name)
        {
            session.role_prompt = role.prompt().to_string();
            session.compress_threshold = role.compress_threshold();
            session.compress_keep_last = role.compress_keep_last();
            session.compress_merge = role.compress_merge();
        }

        session.put_summary_first();
        session.update_tokens();
        session.guess_missing_cost();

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
        let context = self.context_size();
        let percent = context.percent();
        data["context_tokens"] = context.tokens.into();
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
                data["subagent_cost_usd"] = format_cost(self.subagent_cost_usd).into();
            }
            if let Some(cost) = self.total_cost() {
                data["total_cost_usd"] = format_cost(cost).into();
            }
            let notes = self.cost_notes();
            if !notes.is_empty() {
                data["cost_note"] = notes.join(", ").into();
            }
        }
        if let Some(max_input_tokens) = self.model().max_input_tokens() {
            data["max_input_tokens"] = max_input_tokens.into();
        }
        if percent != 0.0 {
            data["context/max"] = format!("{percent}%").into();
        }
        data["messages"] = json!(self.messages);

        let output = serde_yaml_ng::to_string(&data).with_context(|| {
            format!(
                "Unable to show info about session '{}'",
                self.display_name()
            )
        })?;
        Ok(output)
    }

    pub fn set_save_session(&mut self, value: Option<bool>) {
        if self.save_session != value {
            self.save_session = value;
            self.dirty = true;
        }
    }

    pub fn exit(&mut self, session_dir: &Path, is_repl: bool) -> Result<()> {
        let save_session = self.save_session();
        if self.dirty && !self.is_empty() && save_session != Some(false) {
            let mut session_dir = session_dir.to_path_buf();
            let session_name = match save_session {
                None => {
                    if !is_repl {
                        return Ok(());
                    }
                    if ui::confirm("Save session?", false) != Some(true) {
                        return Ok(());
                    }
                    match self.name.clone() {
                        Some(name) => name,
                        None => {
                            let Some(name) = ui::ask_valid("Session name:", check_session_name)
                            else {
                                return Ok(());
                            };
                            name
                        }
                    }
                }
                Some(true) => match self.name.clone() {
                    Some(name) => name,
                    None => {
                        session_dir = session_dir.join("_");
                        ensure_parent_exists(&session_dir).with_context(|| {
                            format!("Failed to create directory '{}'", session_dir.display())
                        })?;
                        dated_name(&session_dir)
                    }
                },
                Some(false) => unreachable!(),
            };
            let session_path = session_dir.join(format!("{session_name}.yaml"));
            self.save(&session_name, &session_path, is_repl)?;
        }
        Ok(())
    }

    pub fn save(&mut self, session_name: &str, session_path: &Path, is_repl: bool) -> Result<()> {
        ensure_parent_exists(session_path)?;

        self.path = Some(session_path.display().to_string());

        let content = serde_yaml_ng::to_string(&self)
            .with_context(|| format!("Failed to serde session '{}'", self.display_name()))?;
        write(session_path, content).with_context(|| {
            format!(
                "Failed to write session '{}' to '{}'",
                self.display_name(),
                session_path.display()
            )
        })?;

        if is_repl {
            say!(Done, "Saved the session to '{}'.", session_path.display());
        }

        if self.name.as_deref() != Some(session_name) {
            self.name = Some(session_name.to_string());
        }

        self.dirty = false;

        Ok(())
    }

    pub fn guard_empty(&self) -> Result<()> {
        if !self.is_empty() {
            bail!(
                "Cannot perform this operation because the session has messages, please `:clear` or `:new` first."
            );
        }
        Ok(())
    }
}

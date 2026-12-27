use crate::domain::client::{Message, Model};
use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::conversation::usage::format_cost;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

use std::collections::HashMap;

/// The kind of quit requested by the user.
///
/// `Ask` requests the confirmation-driven quit flow, while `SaveAndQuit`
/// plans non-interactive saves for the `:wq` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitKind {
    Ask,
    SaveAndQuit,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent YAML/serde session flags preserved on disk"
)]
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Session {
    #[serde(rename(serialize = "model", deserialize = "model"))]
    pub(crate) model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) top_p: Option<f64>,
    #[serde(
        rename = "tools",
        alias = "use_tools",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) use_tools: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) save_session: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compress_threshold: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compress_keep_last: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compress_merge: Option<bool>,

    /// The agent it talks with, brought back when the session is opened again.
    #[serde(rename = "agent", skip_serializing_if = "Option::is_none")]
    pub(crate) role_name: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) compressed_messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compressed_up_to: usize,
    pub(crate) messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) prompt_date: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub(crate) data_urls: HashMap<String, String>,
    #[serde(default)]
    pub(crate) total_input_tokens: u64,
    #[serde(default)]
    pub(crate) total_cached_tokens: u64,
    #[serde(default)]
    pub(crate) total_output_tokens: u64,
    /// Without that of the agents that were called. Each request at the price of its model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total_cost_usd: Option<f64>,
    #[serde(default)]
    pub(crate) subagent_input_tokens: u64,
    #[serde(default)]
    pub(crate) subagent_cached_tokens: u64,
    #[serde(default)]
    pub(crate) subagent_output_tokens: u64,
    #[serde(default)]
    pub(crate) subagent_cost_usd: f64,
    /// Some requests went to a model without a price.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) cost_is_incomplete: bool,
    /// The costs were not kept: that of the model of the session was used.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) cost_is_estimated: bool,
    /// What the last reply read and wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context_tokens: Option<u64>,

    #[serde(skip)]
    pub(crate) model: Model,
    #[serde(skip)]
    pub(crate) role_prompt: String,
    #[serde(skip)]
    pub(crate) name: Option<String>,
    #[serde(skip)]
    pub(crate) path: Option<String>,
    #[serde(skip)]
    pub(crate) dirty: bool,
    #[serde(skip)]
    pub(crate) compressing_id: u64,
    #[serde(skip)]
    pub(crate) tokens: usize,
    /// Dynamic cooldown `(configured_threshold, next_trigger_threshold)` set after a
    /// compression that barely shrank (or grew) the context. In-memory only.
    #[serde(skip)]
    pub(crate) next_compress_threshold: Option<(usize, usize)>,
    /// Incremented on destructive resets (`clear_messages`) so in-flight async compressions
    /// cannot commit stale state.
    #[serde(skip)]
    pub(crate) compress_gen: u64,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

impl Session {
    pub fn new(role: Role, save_session: Option<bool>, name: Option<&str>) -> Self {
        let mut session = Self {
            name: name.map(str::to_string),
            save_session,
            ..Default::default()
        };
        session.set_role(role);
        session.dirty = false;
        session
    }

    /// The date frozen for this conversation, if it has already been initialized.
    pub(crate) fn prompt_date(&self) -> Option<String> {
        self.prompt_date.clone()
    }

    /// Freezes an explicitly supplied current date for this conversation.
    pub(crate) fn initialize_prompt_date(&mut self, current_date: &str) -> Option<String> {
        let date = Self::valid_prompt_date(current_date);
        self.set_prompt_date(date);
        self.prompt_date()
    }

    /// Adopts the date from the first system message of an older session.
    pub(crate) fn adopt_prompt_date(&mut self) -> Option<String> {
        let date = self.messages.first().and_then(|message| {
            if !message.role.is_system() {
                return None;
            }
            message.content.to_text().lines().find_map(|line| {
                line.strip_prefix("Current date:")
                    .and_then(|date| Self::valid_prompt_date(date.trim()))
            })
        });
        self.set_prompt_date(date);
        self.prompt_date()
    }

    fn set_prompt_date(&mut self, date: Option<String>) {
        if self.prompt_date.is_none()
            && let Some(date) = date
        {
            self.prompt_date = Some(date);
            self.dirty = true;
        }
    }

    fn valid_prompt_date(date: &str) -> Option<String> {
        let bytes = date.as_bytes();
        if bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes
                .iter()
                .enumerate()
                .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
            && date.parse::<jiff::civil::Date>().is_ok()
        {
            Some(date.to_string())
        } else {
            None
        }
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty() && self.compressed_messages.is_empty()
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or("unnamed")
    }

    pub fn is_named(&self) -> bool {
        self.name.is_some()
    }

    pub fn role_name(&self) -> Option<&str> {
        self.role_name.as_deref()
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn save_session(&self) -> Option<bool> {
        self.save_session
    }

    pub fn compress_threshold(&self) -> Option<usize> {
        self.compress_threshold
    }

    pub fn compress_keep_last(&self) -> Option<usize> {
        self.compress_keep_last
    }

    pub fn compress_merge(&self) -> Option<bool> {
        self.compress_merge
    }

    #[cfg(test)]
    pub fn tokens(&self) -> usize {
        self.tokens
    }

    pub fn update_tokens(&mut self) {
        self.tokens = Model::total_tokens(&self.messages);
    }

    pub fn set_save_session(&mut self, value: Option<bool>) {
        if self.save_session != value {
            self.save_session = value;
            self.dirty = true;
        }
    }

    pub fn guard_empty(&self) -> Result<()> {
        if !self.is_empty() {
            bail!(
                "Cannot perform this operation because the session has messages, please `:clear` or `:new` first."
            );
        }
        Ok(())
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
            data["tools"] = use_tools.into();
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
}

//! A conversation kept across messages: its messages, role, usage, and how it is saved.
//! Each file adds one concern to `Session`.

mod compress;
mod display;
mod messages;
mod role;
mod storage;
mod usage;

pub(crate) use self::messages::mask_old_tool_outputs;
pub(in crate::chat) use self::storage::{check_session_name, dated_name};
pub(in crate::chat) use self::usage::SOME_WITHOUT_PRICE;
use crate::chat::Conversation;
use crate::chat::role::RoleLike;
use crate::client::{Message, Model};

use serde::{Deserialize, Serialize};

use std::collections::HashMap;
use std::path::PathBuf;

/// The kind of quit requested by the user.
///
/// `SaveAndQuit` is shared groundwork for the non-interactive save-and-quit
/// command.  It is intentionally not wired to that command yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuitKind {
    Ask,
    SaveAndQuit,
}

/// The session-local action selected while preparing a quit.
///
/// The optional boolean is the original confirmation answer.  Keeping it on
/// the action makes the Yes/No/Escape mapping explicit and lossless.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuitAction {
    Keep,
    Save(Option<bool>),
    Discard(Option<bool>),
    Cancel(Option<bool>),
}

/// A read-only description of what committing a session quit may do.
///
/// Planning does not save or otherwise change the session.  The destination
/// fields are populated only for a Save action; `is_repl` is retained so the
/// commit can use the same output mode as the original session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionQuitPlan {
    pub action: QuitAction,
    pub session_name: Option<String>,
    pub session_path: Option<PathBuf>,
    pub is_repl: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Session {
    #[serde(rename(serialize = "model", deserialize = "model"))]
    model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    use_tools: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    save_session: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compress_threshold: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compress_keep_last: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compress_merge: Option<bool>,

    /// The agent it talks with, brought back when the session is opened again.
    #[serde(
        rename = "agent",
        alias = "role_name",
        skip_serializing_if = "Option::is_none"
    )]
    role_name: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    compressed_messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compressed_up_to: usize,
    messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    data_urls: HashMap<String, String>,
    #[serde(default)]
    total_input_tokens: u64,
    #[serde(default)]
    total_cached_tokens: u64,
    #[serde(default)]
    total_output_tokens: u64,
    /// Without that of the agents that were called. Each request at the price of its model.
    #[serde(skip_serializing_if = "Option::is_none")]
    total_cost_usd: Option<f64>,
    #[serde(default)]
    subagent_input_tokens: u64,
    #[serde(default)]
    subagent_cached_tokens: u64,
    #[serde(default)]
    subagent_output_tokens: u64,
    #[serde(default)]
    subagent_cost_usd: f64,
    /// Some requests went to a model without a price.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cost_is_incomplete: bool,
    /// The costs were not kept: that of the model of the session was used.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cost_is_estimated: bool,
    /// What the last reply read and wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context_tokens: Option<u64>,

    #[serde(skip)]
    model: Model,
    #[serde(skip)]
    role_prompt: String,
    #[serde(skip)]
    name: Option<String>,
    #[serde(skip)]
    path: Option<String>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    compressing: bool,
    #[serde(skip)]
    tokens: usize,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

impl Session {
    pub fn new(config: &Conversation, name: Option<&str>) -> Self {
        let role = config.extract_role();
        let mut session = Self {
            name: name.map(str::to_string),
            save_session: config.settings.sessions.read().save_session,
            ..Default::default()
        };
        session.set_role(role);
        session.dirty = false;
        session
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

    pub fn tokens(&self) -> usize {
        self.tokens
    }

    pub fn update_tokens(&mut self) {
        self.tokens = self.model().total_tokens(&self.messages);
    }
}

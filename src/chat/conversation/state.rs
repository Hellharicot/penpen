use crate::chat::conversation::ContextSize;
use crate::chat::session::Session;
use crate::chat::{
    Agent, AgentVariables, Attachments, DevMode, LastMessage, Role, StateFlags, TokenUsage,
};
use crate::client::Model;
use crate::config::WorkingMode;
use crate::config::settings::{Settings, Shared};
use crate::function::ToolRegistry;

use anyhow::Result;

#[derive(Debug)]
pub struct Conversation {
    pub settings: Settings,
    pub tool_registry: Shared<ToolRegistry>,

    pub chat_model: String,
    pub code_model: Option<String>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub use_tools: Option<String>,

    pub info_flag: bool,
    pub agent_variables: Option<AgentVariables>,
    pub working_mode: WorkingMode,
    pub model: Model,
    pub last_message: Option<LastMessage>,
    /// Goes with the next message.
    pub attachments: Option<Attachments>,
    pub role: Option<Role>,
    pub session: Option<Session>,
    pub agent: Option<Agent>,
    /// Whether another agent called this one.
    pub is_delegate: bool,
    /// Plugged in by whatever runs DEV mode, for as long as it needs to.
    pub dev: Option<Box<dyn DevMode>>,
    /// What the last turn added, with all its requests, for the `:stats` delta.
    /// Not persisted: it belongs to the current process.
    pub last_turn_usage: Option<TokenUsage>,
    /// The next request starts another turn.
    pub(in crate::chat) is_turn_over: bool,
    /// For CODE mode, as a session keeps its own.
    pub(in crate::chat) last_context: Option<ContextSize>,
    pub(in crate::chat) default_session: Option<String>,
    /// Lazily resolved base model for the current mode when no role, session or
    /// agent overrides `model`.
    pub(in crate::chat) base_model_cache: std::sync::RwLock<Option<Model>>,
}

impl Default for Conversation {
    fn default() -> Self {
        Self {
            settings: Default::default(),
            tool_registry: Default::default(),
            chat_model: Default::default(),
            code_model: None,
            temperature: None,
            top_p: None,
            use_tools: None,
            info_flag: false,
            agent_variables: None,
            working_mode: WorkingMode::Repl,
            model: Default::default(),
            last_message: None,
            attachments: None,
            role: None,
            session: None,
            agent: None,
            is_delegate: false,
            dev: Default::default(),
            last_turn_usage: None,
            is_turn_over: false,
            last_context: None,
            default_session: None,
            base_model_cache: Default::default(),
        }
    }
}

impl Clone for Conversation {
    /// Shares the settings and registry handles; the model cache starts empty.
    fn clone(&self) -> Self {
        Self {
            settings: self.settings.clone(),
            tool_registry: self.tool_registry.clone(),
            chat_model: self.chat_model.clone(),
            code_model: self.code_model.clone(),
            temperature: self.temperature,
            top_p: self.top_p,
            use_tools: self.use_tools.clone(),
            info_flag: self.info_flag,
            agent_variables: self.agent_variables.clone(),
            working_mode: self.working_mode,
            model: self.model.clone(),
            last_message: self.last_message.clone(),
            attachments: self.attachments.clone(),
            role: self.role.clone(),
            session: self.session.clone(),
            agent: self.agent.clone(),
            is_delegate: self.is_delegate,
            dev: self.dev.as_ref().map(|v| v.clone_box()),
            last_turn_usage: self.last_turn_usage.clone(),
            is_turn_over: self.is_turn_over,
            last_context: self.last_context,
            default_session: self.default_session.clone(),
            base_model_cache: Default::default(),
        }
    }
}

impl Conversation {
    pub fn state(&self) -> StateFlags {
        let mut flags = StateFlags::empty();
        if let Some(session) = &self.session {
            if session.is_empty() {
                flags |= StateFlags::SESSION_EMPTY;
            } else {
                flags |= StateFlags::SESSION;
            }
            if session.role_name().is_some() {
                flags |= StateFlags::ROLE;
            }
        } else if self.role.is_some() {
            flags |= StateFlags::ROLE;
        }
        if self.agent.is_some() {
            flags |= StateFlags::AGENT;
        }
        if self.working_mode.is_dev() {
            flags |= StateFlags::DEV;
        }
        flags
    }

    /// Switch the working mode of the current process only (never persisted on disk).
    /// Leaving DEV mode also exits any active session cleanly.
    pub fn set_working_mode(&mut self, mode: WorkingMode) -> Result<()> {
        if self.working_mode == mode {
            return Ok(());
        }
        if self.working_mode.is_dev() && !mode.is_dev() {
            if let Some(dev) = self.dev.as_mut() {
                dev.leave();
            }
            // Before leaving the session: `exit_session` only offers to save in REPL mode.
            self.working_mode = mode;
            self.exit_session()?;
        }
        self.working_mode = mode;
        self.forget_turn();
        // Re-resolve the base model for the new mode when no role/session/agent
        // overrides it, so `:info` reflects the mode's model immediately.
        if self.role_like_mut().is_none() {
            let model_id = self.base_model_id().to_string();
            if !model_id.is_empty() && self.model.id() != model_id {
                self.set_model(&model_id)?;
            } else {
                *self.base_model_cache.write().unwrap() = None;
            }
        }
        Ok(())
    }
}

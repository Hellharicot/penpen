use crate::domain::client::{ClientRuntime, Model};
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::{Settings, Shared};
use crate::domain::config::store::ConfigStore;
use crate::domain::conversation::agents::AgentStore;
use crate::domain::conversation::attachments::Attachments;
use crate::domain::conversation::dev_mode::DevMode;
use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::conversation::state_flags::StateFlags;
use crate::domain::conversation::system_prompt::SystemEnv;
use crate::domain::conversation::usage::TokenUsage;
use crate::domain::session::state::Session;
use crate::domain::session::store::SessionStore;
use crate::domain::tools::ToolRegistry;
use crate::domain::tools::store::{ToolRuntime, ToolStore};
use crate::infra::chat::LastMessage;
use crate::infra::chat::conversation::ContextSize;

use anyhow::Result;

use std::path::PathBuf;
use std::sync::Arc;

/// Handles needed to resolve the base model outside any conversation lock.
pub(in crate::infra::chat) struct BaseModelPlan {
    pub runtime: Arc<dyn ClientRuntime>,
    pub id: String,
    pub fallback: Model,
}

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
    pub working_mode: WorkingMode,
    pub model: Model,
    pub last_message: Option<LastMessage>,
    /// Goes with the next message.
    pub attachments: Option<Attachments>,
    pub session: Option<Session>,
    /// Where its tools work, when that is not the folder of the process.
    pub workdir: Option<PathBuf>,
    /// Whether another agent called this one.
    pub is_delegate: bool,
    /// Caller's session name inherited by a delegated sub-agent for activity logging.
    pub(in crate::infra::chat) delegate_subject: Option<String>,
    /// Plugged in by whatever runs DEV mode, for as long as it needs to.
    pub dev: Option<Box<dyn DevMode>>,
    /// Plugged in by the entry point for model lookup, client construction, and debug state.
    pub client_runtime: Arc<dyn ClientRuntime>,
    /// Plugged in by the entry point for listing, reading, and locating agent files.
    pub agent_store: Arc<dyn AgentStore>,
    /// Plugged in by the entry point for loading, saving, exiting, and planning session quits.
    pub session_store: Arc<dyn SessionStore>,
    /// Plugged in by the entry point for loading config, applying UI state, and locating files.
    pub config_store: Arc<dyn ConfigStore>,
    /// Plugged in by the entry point for loading tool declarations and toolkits.
    pub tool_store: Arc<dyn ToolStore>,
    /// Plugged in by the entry point for built-in web tools and external tool execution.
    pub tool_runtime: Arc<dyn ToolRuntime>,
    /// Plugged in by the entry point for host environment, git branch, editor, and interrupts.
    pub system_env: Arc<dyn SystemEnv>,
    /// What the last turn added, with all its requests, for the `:stats` delta.
    /// Not persisted: it belongs to the current process.
    pub last_turn_usage: Option<TokenUsage>,
    /// The next request starts another turn.
    pub(in crate::infra::chat) is_turn_over: bool,
    /// For CODE mode, as a session keeps its own.
    pub(in crate::infra::chat) last_context: Option<ContextSize>,
    /// Lazily resolved base model for the current mode when no role, session or
    /// agent overrides `model`.
    pub(in crate::infra::chat) base_model_cache: std::sync::RwLock<Option<Model>>,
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
            working_mode: self.working_mode,
            model: self.model.clone(),
            last_message: self.last_message.clone(),
            attachments: self.attachments.clone(),
            session: self.session.clone(),
            workdir: self.workdir.clone(),
            is_delegate: self.is_delegate,
            delegate_subject: self.delegate_subject.clone(),
            dev: self.dev.as_ref().map(|v| v.clone_box()),
            client_runtime: self.client_runtime.clone(),
            agent_store: self.agent_store.clone(),
            session_store: self.session_store.clone(),
            config_store: self.config_store.clone(),
            tool_store: self.tool_store.clone(),
            tool_runtime: self.tool_runtime.clone(),
            system_env: self.system_env.clone(),
            last_turn_usage: self.last_turn_usage.clone(),
            is_turn_over: self.is_turn_over,
            last_context: self.last_context,
            base_model_cache: Default::default(),
        }
    }
}

impl Conversation {
    #[cfg(test)]
    pub fn with_client_runtime(mut self, runtime: Arc<dyn ClientRuntime>) -> Self {
        self.client_runtime = runtime;
        self
    }

    #[cfg(test)]
    pub fn with_agent_store(mut self, agent_store: Arc<dyn AgentStore>) -> Self {
        self.agent_store = agent_store;
        self
    }

    #[cfg(test)]
    pub fn with_session_store(mut self, session_store: Arc<dyn SessionStore>) -> Self {
        self.session_store = session_store;
        self
    }

    #[cfg(test)]
    pub fn with_config_store(mut self, config_store: Arc<dyn ConfigStore>) -> Self {
        self.config_store = config_store;
        self
    }

    #[cfg(test)]
    pub fn with_tool_store(mut self, tool_store: Arc<dyn ToolStore>) -> Self {
        self.tool_store = tool_store;
        self
    }

    pub(in crate::infra::chat) fn list_models(&self) -> Vec<Model> {
        self.client_runtime
            .list_models(&self.settings.providers.read())
    }

    pub(in crate::infra::chat) fn retrieve_model(&self, id: &str) -> Result<Model> {
        self.client_runtime
            .retrieve_model(&self.settings.providers.read(), id)
    }

    pub(in crate::infra::chat) fn is_debug(&self) -> bool {
        self.client_runtime.is_debug()
    }

    pub fn state(&self) -> StateFlags {
        let mut flags = StateFlags::empty();
        if let Some(session) = &self.session {
            if session.is_empty() {
                flags |= StateFlags::SESSION_EMPTY;
            } else {
                flags |= StateFlags::SESSION;
            }
            if session.role_name().is_some() {
                flags |= StateFlags::AGENT;
            }
        }
        if self.working_mode.is_dev() {
            flags |= StateFlags::DEV;
        }
        flags
    }

    /// Ensures an active unnamed session exists in CHAT/REPL mode.
    pub fn ensure_session(&mut self) {
        if self.session.is_none() && !self.working_mode.is_dev() {
            self.session = Some(self.new_session(None));
        }
    }

    pub(crate) fn new_session(&self, name: Option<&str>) -> Session {
        let role = self.extract_role();
        let save_session = self.settings.sessions.read().save_session;
        Session::new(role, save_session, name)
    }

    pub(in crate::infra::chat) fn new_session_with_model(
        &self,
        name: Option<&str>,
        base_model: &Model,
    ) -> Session {
        let role = if let Some(session) = self.session.as_ref() {
            session.to_role()
        } else {
            let mut role = Role::default();
            role.batch_set(
                base_model,
                self.temperature,
                self.top_p,
                self.use_tools.clone(),
            );
            role
        };
        let save_session = self.settings.sessions.read().save_session;
        Session::new(role, save_session, name)
    }

    #[cfg(test)]
    pub(crate) fn load_session(&self, name: &str, path: &std::path::Path) -> Result<Session> {
        let mut resolve_model = |model_id: &str| self.retrieve_model(model_id);
        let mut load_role = |role_name: &str| self.retrieve_agent(role_name).ok();
        self.session_store
            .load_session(name, path, &mut resolve_model, &mut load_role)
    }

    /// Short display title for this conversation's chat tab:
    /// session name if named, else `@<agent>` when an agent is active, else `"Chat"`.
    pub fn tab_title(&self) -> String {
        if let Some(session) = &self.session {
            if let Some(name) = session.name() {
                return name.to_string();
            }
            if let Some(agent) = session.role_name() {
                return format!("@{agent}");
            }
        }
        "Chat".to_string()
    }

    /// Transitions working mode and returns the base-model refresh to perform outside
    /// any conversation lock, when one is needed.
    pub(in crate::infra::chat) fn begin_working_mode(
        &mut self,
        mode: WorkingMode,
    ) -> Result<Option<Box<BaseModelPlan>>> {
        if self.working_mode == mode {
            return Ok(None);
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
        self.settings.apply_default_auto_mode(mode);
        self.forget_turn();
        // Re-resolve the base model for the new mode when no role/session/agent
        // overrides it, so `:info` reflects the mode's model immediately. Entering CODE
        // also refreshes an unchanged model id, to restore its provider reasoning default.
        if self.role_like_mut().is_none() {
            let model_id = self.base_model_id().to_string();
            if !model_id.is_empty() && (mode.is_dev() || self.model.id() != model_id) {
                return Ok(Some(Box::new(BaseModelPlan {
                    runtime: self.client_runtime.clone(),
                    id: model_id,
                    fallback: self.model.clone(),
                })));
            }
            *self.base_model_cache.write().unwrap() = None;
        }
        Ok(None)
    }

    /// Switch the working mode of the current process only (never persisted on disk).
    /// Leaving DEV mode also exits any active session cleanly.
    #[cfg(test)]
    pub fn set_working_mode(&mut self, mode: WorkingMode) -> Result<()> {
        if let Some(plan) = self.begin_working_mode(mode)? {
            self.set_model(&plan.id)?;
        }
        Ok(())
    }

    pub fn attachment_sources(&self) -> &[String] {
        self.attachments.as_ref().map_or(&[], |att| att.sources())
    }
}

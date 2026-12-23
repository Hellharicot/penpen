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

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredClientRuntime;

#[cfg(test)]
impl ClientRuntime for UnconfiguredClientRuntime {
    fn list_models(
        &self,
        _config: &crate::domain::config::settings::ProviderSettings,
    ) -> Vec<Model> {
        Vec::new()
    }

    fn retrieve_model(
        &self,
        _config: &crate::domain::config::settings::ProviderSettings,
        _id: &str,
    ) -> Result<Model> {
        Err(anyhow::anyhow!("No client runtime configured"))
    }

    fn check_clients(
        &self,
        _config: &crate::domain::config::settings::ProviderSettings,
    ) -> Result<()> {
        Err(anyhow::anyhow!("No client runtime configured"))
    }

    fn init_client(
        &self,
        _settings: &Shared<crate::domain::config::settings::ProviderSettings>,
        _model: Model,
    ) -> Result<Box<dyn crate::domain::client::Client>> {
        Err(anyhow::anyhow!("No client runtime configured"))
    }

    fn is_debug(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredAgentStore;

#[cfg(test)]
impl AgentStore for UnconfiguredAgentStore {
    fn list_agents(&self) -> Vec<String> {
        Vec::new()
    }

    fn list_user_agents(&self) -> Vec<String> {
        Vec::new()
    }

    fn agent_text(&self, _name: &str) -> Option<String> {
        None
    }

    fn agent_file(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("{name}.md"))
    }

    fn seed_user_agent_if_built_in(&self, _name: &str) -> Result<PathBuf> {
        Err(anyhow::anyhow!("No agent store configured"))
    }
}

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredSessionStore;

#[cfg(test)]
impl SessionStore for UnconfiguredSessionStore {
    fn sessions_dir(&self) -> PathBuf {
        PathBuf::new()
    }

    fn list_sessions(&self) -> Vec<String> {
        Vec::new()
    }

    fn list_saved_temp_sessions(&self) -> Vec<String> {
        Vec::new()
    }

    fn load_session(
        &self,
        _name: &str,
        _path: &std::path::Path,
        _resolve_model: &mut dyn FnMut(&str) -> Result<Model>,
        _load_role: &mut dyn FnMut(&str) -> Option<crate::domain::conversation::role::Role>,
    ) -> Result<Session> {
        Err(anyhow::anyhow!("No session store configured"))
    }

    fn plan_quit(
        &self,
        _session: &Session,
        _is_repl: bool,
        _kind: crate::domain::session::state::QuitKind,
    ) -> Result<crate::domain::session::store::SessionQuitPlan> {
        Err(anyhow::anyhow!("No session store configured"))
    }

    fn commit_quit(
        &self,
        _session: &mut Session,
        _plan: crate::domain::session::store::SessionQuitPlan,
    ) -> Result<()> {
        Err(anyhow::anyhow!("No session store configured"))
    }

    fn exit_session(&self, _session: &mut Session, _is_repl: bool) -> Result<()> {
        Err(anyhow::anyhow!("No session store configured"))
    }

    fn save_session(
        &self,
        _session: &mut Session,
        _session_name: &str,
        _session_path: &std::path::Path,
        _is_repl: bool,
    ) -> Result<()> {
        Err(anyhow::anyhow!("No session store configured"))
    }

    fn new_dated_temp_name(&self) -> Result<String> {
        Err(anyhow::anyhow!("No session store configured"))
    }
}

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredConfigStore;

#[cfg(test)]
impl ConfigStore for UnconfiguredConfigStore {
    fn load_settings(&self) -> Result<(Settings, crate::domain::config::settings::ModelDefaults)> {
        Err(anyhow::anyhow!("No config store configured"))
    }

    fn apply_ui_state(&self, _settings: &Settings) {}

    fn set_default_auto_mode(
        &self,
        _scope: crate::domain::config::store::AutoDefaultScope,
        _mode: Option<crate::domain::config::settings::AutoMode>,
    ) -> Result<()> {
        Ok(())
    }

    fn paths(&self) -> crate::domain::config::store::StoragePaths {
        crate::domain::config::store::StoragePaths::default()
    }
}

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredToolStore;

#[cfg(test)]
impl ToolStore for UnconfiguredToolStore {
    fn load_functions(&self) -> Result<crate::domain::tools::registry::Functions> {
        Ok(crate::domain::tools::registry::Functions::default())
    }

    fn load_toolkits(&self) -> Result<crate::domain::tools::registry::Toolkits> {
        Ok(crate::domain::tools::registry::Toolkits::default())
    }
}

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredToolRuntime;

#[cfg(test)]
#[async_trait::async_trait]
impl ToolRuntime for UnconfiguredToolRuntime {
    fn register_builtin_tools(
        &self,
        _functions: &mut crate::domain::tools::registry::Functions,
        _toolkits: &mut crate::domain::tools::registry::Toolkits,
        _search: &crate::domain::config::settings::SearchSettings,
    ) {
    }

    fn describe_builtin_tools(
        &self,
        _functions: &mut [crate::domain::client::FunctionDeclaration],
        _has_own: &dyn Fn(&str) -> bool,
        _search: &crate::domain::config::settings::SearchSettings,
    ) {
    }

    fn search_provider_name(
        &self,
        _search: &crate::domain::config::settings::SearchSettings,
    ) -> Option<String> {
        None
    }

    fn builtin_call_title(
        &self,
        _name: &str,
        _search: &crate::domain::config::settings::SearchSettings,
    ) -> Option<String> {
        None
    }

    fn is_builtin(&self, _name: &str) -> bool {
        false
    }

    async fn try_eval_builtin(
        &self,
        _name: &str,
        _arguments: &serde_json::Value,
        _settings: &Settings,
    ) -> Option<Result<serde_json::Value>> {
        None
    }

    fn run_external(
        &self,
        _command: crate::domain::tools::store::ToolCommand,
    ) -> Result<crate::domain::tools::store::ToolRun> {
        Err(anyhow::anyhow!("No tool runtime configured"))
    }
}

#[cfg(test)]
#[derive(Debug)]
struct UnconfiguredSystemEnv;

#[cfg(test)]
#[async_trait::async_trait]
impl SystemEnv for UnconfiguredSystemEnv {
    fn interpolate_variables(&self, _text: &mut String) {}

    fn current_branch(&self) -> Option<String> {
        None
    }

    fn current_dir(&self) -> Result<PathBuf> {
        std::env::current_dir().map_err(Into::into)
    }

    fn remove_file(&self, _path: &std::path::Path) -> Result<()> {
        Err(anyhow::anyhow!("No system env configured"))
    }

    fn edit_file(
        &self,
        _tui: &crate::domain::config::settings::TuiSettings,
        _path: &std::path::Path,
    ) -> Result<()> {
        Err(anyhow::anyhow!("No system env configured"))
    }

    async fn wait_for_interrupt(&self, abort_signal: &crate::base::AbortSignal) -> &'static str {
        crate::base::wait_abort_signal(abort_signal).await;
        "Aborted."
    }
}

#[cfg(test)]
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
            working_mode: WorkingMode::Repl,
            model: Default::default(),
            last_message: None,
            attachments: None,
            session: None,
            workdir: None,
            is_delegate: false,
            delegate_subject: None,
            dev: Default::default(),
            client_runtime: Arc::new(UnconfiguredClientRuntime),
            agent_store: Arc::new(UnconfiguredAgentStore),
            session_store: Arc::new(UnconfiguredSessionStore),
            config_store: Arc::new(UnconfiguredConfigStore),
            tool_store: Arc::new(UnconfiguredToolStore),
            tool_runtime: Arc::new(UnconfiguredToolRuntime),
            system_env: Arc::new(UnconfiguredSystemEnv),
            last_turn_usage: None,
            is_turn_over: false,
            last_context: None,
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

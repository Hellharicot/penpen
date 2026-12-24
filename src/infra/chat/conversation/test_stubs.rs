use super::state::Conversation;
use crate::domain::client::{ClientRuntime, Model};
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::{Settings, Shared};
use crate::domain::config::store::ConfigStore;
use crate::domain::conversation::agents::AgentStore;
use crate::domain::conversation::system_prompt::SystemEnv;
use crate::domain::session::state::Session;
use crate::domain::session::store::SessionStore;
use crate::domain::tools::store::{ToolRuntime, ToolStore};

use anyhow::Result;

use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug)]
struct UnconfiguredClientRuntime;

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

#[derive(Debug)]
struct UnconfiguredAgentStore;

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

#[derive(Debug)]
struct UnconfiguredSessionStore;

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

#[derive(Debug)]
struct UnconfiguredConfigStore;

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

#[derive(Debug)]
struct UnconfiguredToolStore;

impl ToolStore for UnconfiguredToolStore {
    fn load_functions(&self) -> Result<crate::domain::tools::registry::Functions> {
        Ok(crate::domain::tools::registry::Functions::default())
    }

    fn load_toolkits(&self) -> Result<crate::domain::tools::registry::Toolkits> {
        Ok(crate::domain::tools::registry::Toolkits::default())
    }
}

#[derive(Debug)]
struct UnconfiguredToolRuntime;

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

#[derive(Debug)]
struct UnconfiguredSystemEnv;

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

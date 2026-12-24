use crate::domain::client::ClientRuntime;
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::{ModelDefaults, Settings};
use crate::domain::config::store::ConfigStore;
use crate::domain::conversation::agents::AgentStore;
use crate::domain::conversation::system_prompt::SystemEnv;
use crate::domain::session::store::SessionStore;
use crate::domain::tools::store::{ToolRuntime, ToolStore};
use crate::infra::chat::Conversation;

use anyhow::{Result, bail};

use std::sync::Arc;

/// Domain ports wired into a [`Conversation`] at construction time.
pub struct ConversationPorts {
    pub client_runtime: Arc<dyn ClientRuntime>,
    pub agent_store: Arc<dyn AgentStore>,
    pub session_store: Arc<dyn SessionStore>,
    pub config_store: Arc<dyn ConfigStore>,
    pub tool_store: Arc<dyn ToolStore>,
    pub tool_runtime: Arc<dyn ToolRuntime>,
    pub system_env: Arc<dyn SystemEnv>,
}

impl Conversation {
    pub(in crate::infra::chat) fn from_parts(
        (settings, defaults): (Settings, ModelDefaults),
        ports: ConversationPorts,
    ) -> Self {
        let use_tools = settings.tools.read().use_tools.clone();
        Self {
            settings,
            tool_registry: Default::default(),
            chat_model: defaults.chat,
            code_model: defaults.code,
            temperature: None,
            top_p: None,
            use_tools,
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
            client_runtime: ports.client_runtime,
            agent_store: ports.agent_store,
            session_store: ports.session_store,
            config_store: ports.config_store,
            tool_store: ports.tool_store,
            tool_runtime: ports.tool_runtime,
            system_env: ports.system_env,
            last_turn_usage: None,
            is_turn_over: false,
            last_context: None,
            base_model_cache: Default::default(),
        }
    }

    pub fn init(
        working_mode: WorkingMode,
        info_flag: bool,
        ports: ConversationPorts,
    ) -> Result<Self> {
        let loaded = ports.config_store.load_settings()?;
        let mut config = Self::from_parts(loaded, ports);
        config.config_store.apply_ui_state(&config.settings);
        config
            .client_runtime
            .check_clients(&config.settings.providers.read())?;
        config.working_mode = working_mode;
        config.info_flag = info_flag;
        config.settings.apply_default_auto_mode(working_mode);
        crate::domain::ui_port::set_mascot(config.settings.display.read().mascot);
        crate::base::style::set_palette(config.settings.display.read().palette.clone());

        let setup = |config: &mut Self| -> Result<()> {
            let wrap = config.settings.display.read().wrap.clone();
            if let Some(wrap) = wrap {
                config.set_wrap(&wrap)?;
            }
            config.load_functions()?;
            config.setup_model()?;
            Ok(())
        };
        let ret = setup(&mut config);
        if !info_flag {
            ret?;
        }
        if !config.working_mode.is_dev() {
            config.ensure_session();
        }
        Ok(config)
    }

    pub(in crate::infra::chat) fn load_functions(&mut self) -> Result<()> {
        let mut functions = self.tool_store.load_functions()?;
        let mut toolkits = self.tool_store.load_toolkits()?;
        self.tool_runtime.register_builtin_tools(
            &mut functions,
            &mut toolkits,
            &self.settings.search.read(),
        );
        let mut tools = self.tool_registry.write();
        tools.functions = functions;
        tools.toolkits = toolkits;
        Ok(())
    }

    pub(in crate::infra::chat) fn setup_model(&mut self) -> Result<()> {
        let mut model_id = if self.working_mode.is_dev() {
            self.code_model
                .clone()
                .unwrap_or_else(|| self.chat_model.clone())
        } else {
            self.chat_model.clone()
        };
        if model_id.is_empty() {
            model_id = self.default_or_first_model_id()?;
        };
        self.set_model(&model_id)?;
        if self.working_mode.is_dev() {
            self.code_model = Some(model_id.clone());
        } else {
            self.chat_model = model_id.clone();
        }
        Ok(())
    }

    fn default_or_first_model_id(&self) -> Result<String> {
        // First run with no user config: pin the default chat model, and only fall back
        // to the first available model as a last resort.
        let model_id = ModelDefaults::default().chat;
        if !model_id.is_empty() {
            return Ok(model_id);
        }
        let models = self.list_models();
        if models.is_empty() {
            bail!("No available model");
        }
        Ok(models[0].id())
    }
}

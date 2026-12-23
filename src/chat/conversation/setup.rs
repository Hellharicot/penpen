use crate::chat::Conversation;
use crate::domain::client::ClientRuntime;
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::{ModelDefaults, Settings};
use crate::domain::conversation::agents::AgentStore;
use crate::domain::session::store::SessionStore;
use crate::domain::tools::Toolkit;
use crate::infra::storage::file::load_settings;
use crate::infra::storage::paths;
use crate::infra::storage::tools::{load_functions, load_toolkits};
use crate::infra::storage::ui_state::UiState;
use crate::infra::tools::web_fetch::{WEB_FETCH, web_fetch_declaration};
use crate::infra::tools::web_search::{WEB_SEARCH, search_provider, web_search_declaration};

use anyhow::{Result, bail};

use std::sync::Arc;

impl Conversation {
    pub(in crate::chat) fn from_parts(
        (settings, defaults): (Settings, ModelDefaults),
        client_runtime: Arc<dyn ClientRuntime>,
        agent_store: Arc<dyn AgentStore>,
        session_store: Arc<dyn SessionStore>,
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
            client_runtime,
            agent_store,
            session_store,
            last_turn_usage: None,
            is_turn_over: false,
            last_context: None,
            base_model_cache: Default::default(),
        }
    }

    pub fn init(
        working_mode: WorkingMode,
        info_flag: bool,
        client_runtime: Arc<dyn ClientRuntime>,
        agent_store: Arc<dyn AgentStore>,
        session_store: Arc<dyn SessionStore>,
    ) -> Result<Self> {
        let mut config =
            Self::from_parts(load_settings()?, client_runtime, agent_store, session_store);
        UiState::load(&paths::ui_state_file()).apply_to_settings(&config.settings);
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

    pub(in crate::chat) fn load_functions(&mut self) -> Result<()> {
        let mut functions = load_functions(&paths::tools_dir())?;
        let mut toolkits = load_toolkits(&paths::toolkits_file())?;
        functions.add_built_in(web_fetch_declaration());
        let mut web = vec![WEB_FETCH.to_string()];
        // Without a key, it would only give errors to the model.
        if search_provider(&self.settings.search.read()).is_some() {
            functions.add_built_in(web_search_declaration());
            web.push(WEB_SEARCH.to_string());
        }
        let web = Toolkit {
            description: "Search the web and read its pages.".into(),
            tools: web,
        };
        toolkits.add_built_in("web", web);
        let mut tools = self.tool_registry.write();
        tools.functions = functions;
        tools.toolkits = toolkits;
        Ok(())
    }

    pub(in crate::chat) fn setup_model(&mut self) -> Result<()> {
        let mut model_id = if self.working_mode.is_dev() {
            self.code_model
                .clone()
                .unwrap_or_else(|| self.chat_model.clone())
        } else {
            self.chat_model.clone()
        };
        if model_id.is_empty() {
            // First run with no user config: pin the default chat model, and only fall back
            // to the first available model as a last resort.
            model_id = ModelDefaults::default().chat;
            if model_id.is_empty() {
                let models = self.list_models();
                if models.is_empty() {
                    bail!("No available model");
                }
                model_id = models[0].id()
            }
        };
        self.set_model(&model_id)?;
        if self.working_mode.is_dev() {
            self.code_model = Some(model_id.clone());
        } else {
            self.chat_model = model_id.clone();
        }
        Ok(())
    }
}

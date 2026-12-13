use crate::chat::Conversation;
use crate::client::{ModelType, list_models};
use crate::config::env::dynamic_model_from_env;
use crate::config::file::ConfigFile;
use crate::config::settings::{ModelDefaults, Settings};
use crate::config::{WorkingMode, paths};
use crate::function::{Functions, Toolkits};

use anyhow::{Result, bail};

impl Conversation {
    pub(in crate::chat) fn from_parts((settings, defaults): (Settings, ModelDefaults)) -> Self {
        Self {
            settings,
            chat_model: defaults.chat_model,
            code_model: defaults.code_model,
            temperature: defaults.temperature,
            top_p: defaults.top_p,
            use_tools: defaults.use_tools,
            ..Default::default()
        }
    }

    pub fn init(working_mode: WorkingMode, info_flag: bool) -> Result<Self> {
        let config_path = paths::config_file();
        let dynamic_model = match config_path.exists() {
            true => None,
            false => dynamic_model_from_env(),
        };
        let mut file = match dynamic_model {
            Some(model_id) => ConfigFile::load_dynamic(&model_id)?,
            None => ConfigFile::load_from_file(&config_path)?,
        };
        file.load_envs();
        file.detect_terminal_theme();
        file.setup_document_loaders();
        file.setup_user_agent();

        let mut config = Self::from_parts(file.into_parts());
        config.working_mode = working_mode;
        config.info_flag = info_flag;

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
        Ok(config)
    }

    pub(in crate::chat) fn load_functions(&mut self) -> Result<()> {
        let functions = Functions::init(&paths::tools_dir())?;
        let toolkits = Toolkits::init(&paths::toolkits_file())?;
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
            let models = list_models(&self.settings.providers.read(), ModelType::Chat);
            if models.is_empty() {
                bail!("No available model");
            }
            model_id = models[0].id()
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

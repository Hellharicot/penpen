//! `config.yaml`: how PenPen behaves. Each group is a part of `Settings`, or goes to
//! several.
use super::clients::{ClientsFile, nullable, parse_yaml};
use super::logging::log_config;
use super::paths;
use super::ui_state::UiState;
use crate::base::style::{ColorsConfig, Palette};
use crate::base::{NO_COLOR, get_env_name};
use crate::domain::config::settings::{
    AutoMode, ChatSettings, DEFAULT_SYSTEM_PROMPT_DATE, DefaultAutoMode, DisplaySettings,
    FileSettings, HarnessSettings, ModelDefaults, ProviderSettings, RunFlags, SessionSettings,
    Settings, StartSettings, StatusSegment, ToolSettings, TuiSettings,
};
use crate::domain::config::store::{ConfigStore, StoragePaths};

use anyhow::{Context, Result, bail};
use parking_lot::RwLock;
use serde::Deserialize;
use serde_yaml_ng::{Mapping, Value};

use std::env;
use std::fs::read_to_string;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ConfigFile {
    #[serde(deserialize_with = "nullable")]
    models: ModelDefaults,
    #[serde(deserialize_with = "nullable")]
    start: StartSettings,
    #[serde(deserialize_with = "nullable")]
    tui: TuiGroup,
    #[serde(deserialize_with = "nullable")]
    tools: ToolSettings,
    #[serde(deserialize_with = "nullable")]
    history: SessionSettings,
    #[serde(deserialize_with = "nullable")]
    files: FileSettings,
    #[serde(deserialize_with = "nullable")]
    chat: ChatSettings,
    #[serde(deserialize_with = "nullable")]
    code: HarnessSettings,
    #[serde(deserialize_with = "nullable")]
    requests: RequestsGroup,
    /// A role, and its color. The others are those of the terminal.
    #[serde(deserialize_with = "nullable")]
    colors: ColorsConfig,
}

/// The groups of the file: their settings can be set by `PENPEN_{GROUP}_{SETTING}`.
const GROUPS: [&str; 9] = [
    "models", "start", "tui", "tools", "history", "files", "chat", "code", "requests",
];

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent YAML/serde TUI config switches"
)]
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct TuiGroup {
    keybindings: String,
    editor: Option<String>,
    status: Vec<StatusSegment>,
    status_style: String,
    status_separator: String,
    auto_modes: Vec<AutoMode>,
    default_auto_mode: DefaultAutoMode,
    highlight: bool,
    show_thinking: bool,
    show_tools: bool,
    wrap: Option<String>,
    wrap_code: bool,
    mascot: bool,
    mascot_speech_chance: u8,
}

impl Default for TuiGroup {
    fn default() -> Self {
        let tui = TuiSettings::default();
        let display = DisplaySettings::default();
        Self {
            keybindings: tui.keybindings,
            editor: tui.editor,
            status: tui.status,
            status_style: tui.status_style,
            status_separator: tui.status_separator,
            auto_modes: tui.auto_modes,
            default_auto_mode: tui.default_auto_mode,
            highlight: display.highlight,
            show_thinking: display.show_thinking,
            show_tools: display.show_tools,
            wrap: display.wrap,
            wrap_code: display.wrap_code,
            mascot: display.mascot,
            mascot_speech_chance: display.mascot_speech_chance,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RequestsGroup {
    stream: bool,
    /// Gives the current date to the model.
    date: bool,
    user_agent: Option<String>,
}

impl Default for RequestsGroup {
    fn default() -> Self {
        Self {
            stream: true,
            date: DEFAULT_SYSTEM_PROMPT_DATE,
            user_agent: None,
        }
    }
}

fn shared<T>(part: T) -> Arc<RwLock<T>> {
    Arc::new(RwLock::new(part))
}

/// Default [`ConfigStore`] backed by `config.yaml`, `clients.yaml`, `ui_state.yaml`, and log paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct InfraConfigStore;

impl ConfigStore for InfraConfigStore {
    fn load_settings(&self) -> Result<(Settings, ModelDefaults)> {
        load_settings()
    }

    fn apply_ui_state(&self, settings: &Settings) {
        UiState::load(&paths::ui_state_file()).apply_to_settings(settings);
    }

    fn set_default_auto_mode(
        &self,
        scope: crate::domain::config::store::AutoDefaultScope,
        mode: Option<crate::domain::config::settings::AutoMode>,
    ) -> Result<()> {
        use crate::domain::config::store::AutoDefaultScope;
        UiState::update_file(&paths::ui_state_file(), |state| match scope {
            AutoDefaultScope::Chat => state.default_auto_mode.chat = mode,
            AutoDefaultScope::Code => state.default_auto_mode.code = mode,
            AutoDefaultScope::All => {
                state.default_auto_mode.chat = mode;
                state.default_auto_mode.code = mode;
            }
        })?;
        Ok(())
    }

    fn paths(&self) -> StoragePaths {
        StoragePaths {
            config_file: paths::config_file(),
            clients_file: paths::clients_file(),
            available_models_file: paths::available_models_file(),
            env_file: paths::env_file(),
            tools_dir: paths::tools_dir(),
            agents_dir: paths::agents_dir(),
            log_path: log_config().map(|(_, path)| path),
        }
    }
}

/// The settings of `config.yaml` and `clients.yaml`. Both can be missing.
pub(crate) fn load_settings() -> Result<(Settings, ModelDefaults)> {
    let file = ConfigFile::load(&paths::config_file())?;
    let clients = ClientsFile::load(&paths::clients_file())?;
    Ok(file.into_parts(clients))
}

impl ConfigFile {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let content = match path.exists() {
            true => read_to_string(path)
                .with_context(|| format!("Failed to read '{}'", path.display()))?,
            false => String::new(),
        };
        Self::parse(&content).with_context(|| {
            format!(
                "Failed to load '{}'. `config.example.yaml` and `clients.example.yaml` show all \
                 the settings, if this one was made for an older PenPen",
                path.display()
            )
        })
    }

    pub(crate) fn parse(content: &str) -> Result<Self> {
        let is_comment = |v: &str| v.trim().is_empty() || v.trim_start().starts_with('#');
        let mut file = match content.lines().all(is_comment) {
            true => Self::default(),
            false => parse_yaml(content)?,
        };
        // Read above first, as only errors of the text itself say on which line.
        let variables: Vec<_> = env::vars()
            .filter_map(|(k, v)| read_variable(&k, &v))
            .collect();
        if !variables.is_empty() {
            let config = serde_yaml_ng::from_str(content).unwrap_or(Value::Null);
            let config = with_variables(config, variables);
            file = serde_yaml_ng::from_value(config).context("Invalid environment variable")?;
        }
        if *NO_COLOR {
            file.tui.highlight = false;
        }
        Palette::from_config(&file.colors).context("Invalid `colors` in config.yaml")?;
        TuiSettings::check_status(&file.tui.status, &file.tui.status_style)?;
        TuiSettings::check_auto_modes(&file.tui.auto_modes)?;
        if file.tui.mascot_speech_chance > 100 {
            bail!("`tui.mascot_speech_chance` must be between 0 and 100");
        }
        let mut unique_modes = Vec::with_capacity(file.tui.auto_modes.len());
        for mode in file.tui.auto_modes {
            if !unique_modes.contains(&mode) {
                unique_modes.push(mode);
            }
        }
        file.tui.auto_modes = unique_modes;
        file.code.limits.check()?;
        file.code.tests.check()?;
        file.code.check_agents()?;
        file.code.check_split()?;
        for (extension, command) in [("pdf", "pdftotext $1 -"), ("docx", "pandoc --to plain $1")] {
            let loaders = file.files.loaders.entry(extension.to_string());
            loaders.or_insert_with(|| command.to_string());
        }
        if file.requests.user_agent.as_deref() == Some("auto") {
            let name = env!("CARGO_CRATE_NAME");
            file.requests.user_agent = Some(format!("{name}/{}", env!("CARGO_PKG_VERSION")));
        }
        Ok(file)
    }

    /// Distributes the groups into the parts of the settings.
    pub(crate) fn into_parts(self, clients: ClientsFile) -> (Settings, ModelDefaults) {
        let (clients, search) = clients.entries();
        let models = self.models;
        let settings = Settings {
            providers: shared(ProviderSettings {
                clients,
                user_agent: self.requests.user_agent,
            }),
            display: shared(DisplaySettings {
                highlight: self.tui.highlight,
                show_thinking: self.tui.show_thinking,
                show_tools: self.tui.show_tools,
                palette: Palette::from_config(&self.colors).unwrap_or_default(),
                wrap: self.tui.wrap,
                wrap_code: self.tui.wrap_code,
                mascot: self.tui.mascot,
                mascot_speech_chance: self.tui.mascot_speech_chance,
            }),
            tui: shared(TuiSettings {
                keybindings: self.tui.keybindings,
                editor: self.tui.editor,
                status: self.tui.status,
                status_style: self.tui.status_style,
                status_separator: self.tui.status_separator,
                auto_modes: self.tui.auto_modes,
                default_auto_mode: self.tui.default_auto_mode,
                config_default_auto_mode: self.tui.default_auto_mode,
            }),
            sessions: shared(SessionSettings {
                compress_model: models.compress.clone(),
                ..self.history
            }),
            files: shared(self.files),
            tools: shared(self.tools),
            chat: shared(self.chat),
            harness: shared(self.code),
            run: shared(RunFlags {
                #[cfg(test)]
                echo: false,
                stream: self.requests.stream,
                system_prompt_date: self.requests.date,
                auto_mode: AutoMode::Normal,
                sync_on_startup: models.sync_on_startup,
            }),
            start: shared(self.start),
            search: shared(search),
        };
        (settings, models)
    }
}

/// The group, the setting and the value of a `PENPEN_{GROUP}_{SETTING}`.
fn read_variable(name: &str, value: &str) -> Option<(&'static str, String, Value)> {
    GROUPS.iter().find_map(|group| {
        let setting = name.strip_prefix(&get_env_name(&format!("{group}_")))?;
        // `PENPEN_TOOLS_DIR` is where the tools are.
        if setting == "DIR" {
            return None;
        }
        let parsed = serde_yaml_ng::from_str(value);
        let value = parsed.unwrap_or_else(|_| Value::String(value.to_string()));
        Some((*group, setting.to_ascii_lowercase(), value))
    })
}

fn with_variables(config: Value, variables: Vec<(&str, String, Value)>) -> Value {
    let mut config = match config {
        Value::Mapping(config) => config,
        _ => Mapping::new(),
    };
    for (group, setting, value) in variables {
        let group = config.entry(group.into()).or_insert(Value::Null);
        if !group.is_mapping() {
            *group = Mapping::new().into();
        }
        group[setting.as_str()] = value;
    }
    Value::Mapping(config)
}

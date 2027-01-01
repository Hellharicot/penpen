//! The files of the configuration: how PenPen behaves. Each one is read alone, then applied to
//! the parts of `Settings` that it decides, at startup as when it changes.
use super::clients::ClientsFile;
use super::logging::log_config;
use super::paths;
use super::ui_state::UiState;
use crate::base::style::{ColorsConfig, Palette};
use crate::base::toml::parse_toml;
use crate::base::{NO_COLOR, get_env_name};
use crate::domain::config::settings::{
    AutoMode, ChatSettings, DEFAULT_SYSTEM_PROMPT_DATE, DefaultAutoMode, DisplaySettings,
    HarnessSettings, LanguageServerConfig, ModelDefaults, SearchSettings, SessionSettings,
    Settings, StartSettings, StatusSegment, ToolSettings, TuiSettings, filled,
};
use crate::domain::config::store::{ConfigPart, ConfigStore, StoragePaths};

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use toml_edit::{DocumentMut, Item, Table, Value};

use std::collections::HashMap;
use std::env;
use std::fs::read_to_string;
use std::path::Path;

/// Default [`ConfigStore`] backed by the files of the configuration, `ui_state.toml`, and log
/// paths.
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
            config_file: paths::part_file(ConfigPart::Config),
            clients_file: paths::part_file(ConfigPart::Clients),
            tools_file: paths::part_file(ConfigPart::Tools),
            tui_file: paths::part_file(ConfigPart::Tui),
            code_file: paths::part_file(ConfigPart::Code),
            available_models_file: paths::available_models_file(),
            env_file: paths::env_file(),
            tools_dir: paths::tools_dir(),
            agents_dir: paths::agents_dir(),
            log_path: log_config().map(|(_, path)| path),
        }
    }
}

/// The settings of all the files. Each one can be missing.
pub(crate) fn load_settings() -> Result<(Settings, ModelDefaults)> {
    let settings = Settings::default();
    let mut models = ModelDefaults::default();
    for part in ConfigPart::ALL {
        let file = PartFile::load(part, &paths::part_file(part))?;
        if let PartFile::Config(config) = &file {
            models = config.models.clone();
        }
        file.apply(&settings);
    }
    Ok((settings, models))
}

/// One of the files, read and checked.
#[derive(Debug)]
pub(crate) enum PartFile {
    Config(Box<ConfigFile>),
    Clients(ClientsFile),
    Tools(Box<ToolsFile>),
    Tui(Box<TuiFile>),
    Code(Box<HarnessSettings>),
}

impl PartFile {
    /// With its default settings when there is no file.
    pub(crate) fn load(part: ConfigPart, path: &Path) -> Result<Self> {
        let content = match path.exists() {
            true => read_to_string(path)
                .with_context(|| format!("Failed to read '{}'", path.display()))?,
            false => String::new(),
        };
        Self::parse(part, &content).with_context(|| format!("Failed to load '{}'", path.display()))
    }

    /// With the environment variables over it.
    pub(crate) fn parse(part: ConfigPart, content: &str) -> Result<Self> {
        Self::parse_with(part, content, &env::vars().collect::<Vec<_>>())
    }

    pub(super) fn parse_with(
        part: ConfigPart,
        content: &str,
        variables: &[(String, String)],
    ) -> Result<Self> {
        Ok(match part {
            ConfigPart::Config => Self::Config(Box::new(parse_part(part, content, variables)?)),
            ConfigPart::Clients => Self::Clients(ClientsFile::parse(content)?),
            ConfigPart::Tools => Self::Tools(Box::new(parse_part(part, content, variables)?)),
            ConfigPart::Tui => {
                let mut file: TuiFile = parse_part(part, content, variables)?;
                file.check()?;
                Self::Tui(Box::new(file))
            }
            ConfigPart::Code => {
                let mut file: HarnessSettings = parse_part(part, content, variables)?;
                file.limits.check()?;
                file.tests.check()?;
                file.check_agents()?;
                file.check_split()?;
                Self::Code(Box::new(file))
            }
        })
    }

    /// Replaces what this file decides, and nothing else: what the user changed while PenPen
    /// runs, and what the other files say, stay as they are.
    pub(crate) fn apply(self, settings: &Settings) {
        match self {
            Self::Config(file) => file.apply(settings),
            Self::Clients(file) => settings.providers.write().clients = file.entries(),
            Self::Tools(file) => file.apply(settings),
            Self::Tui(file) => file.apply(settings),
            Self::Code(file) => {
                let mut harness = settings.harness.write();
                // Those of `tools.toml`.
                let tools = std::mem::take(&mut *harness);
                *harness = HarnessSettings {
                    read_commands: tools.read_commands,
                    test_commands: tools.test_commands,
                    check_commands: tools.check_commands,
                    command_env: tools.command_env,
                    read_dotfiles: tools.read_dotfiles,
                    oracle_timeout_secs: tools.oracle_timeout_secs,
                    max_command_length: tools.max_command_length,
                    language_servers: tools.language_servers,
                    language_server_timeout_secs: tools.language_server_timeout_secs,
                    ..*file
                };
            }
        }
    }
}

// ---- config.toml --------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ConfigFile {
    pub(super) models: ModelDefaults,
    start: StartSettings,
    history: SessionSettings,
    requests: RequestsGroup,
    chat: ChatSettings,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RequestsGroup {
    stream: bool,
    /// Gives the current date to the model.
    date: bool,
    #[serde(deserialize_with = "filled")]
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

impl ConfigFile {
    fn apply(self, settings: &Settings) {
        *settings.sessions.write() = SessionSettings {
            compress_model: self.models.compress,
            ..self.history
        };
        *settings.start.write() = self.start;
        *settings.chat.write() = self.chat;
        settings.providers.write().user_agent = match self.requests.user_agent.as_deref() {
            Some("auto") => {
                let name = env!("CARGO_CRATE_NAME");
                Some(format!("{name}/{}", env!("CARGO_PKG_VERSION")))
            }
            _ => self.requests.user_agent,
        };
        let mut run = settings.run.write();
        run.stream = self.requests.stream;
        run.system_prompt_date = self.requests.date;
        run.sync_on_startup = self.models.sync_on_startup;
    }
}

// ---- tools.toml ---------------------------------------------------------------------

/// `ToolSettings`, and what tools may run and read.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ToolsFile {
    enabled: bool,
    #[serde(rename = "use", deserialize_with = "names")]
    use_tools: Option<String>,
    max_output_chars: usize,
    keep_last_turns: usize,
    read_commands: Vec<String>,
    test_commands: Vec<String>,
    check_commands: IndexMap<String, String>,
    command_env: IndexMap<String, String>,
    read_dotfiles: bool,
    oracle_timeout_secs: u64,
    max_command_length: usize,
    language_server_timeout_secs: u64,
    language_servers: Vec<LanguageServerConfig>,
    search: SearchSettings,
    loaders: HashMap<String, String>,
}

impl Default for ToolsFile {
    fn default() -> Self {
        let tools = ToolSettings::default();
        let harness = HarnessSettings::default();
        Self {
            enabled: tools.function_calling,
            use_tools: tools.use_tools,
            max_output_chars: tools.max_tool_output_chars,
            keep_last_turns: tools.tool_output_mask_keep_last,
            read_commands: harness.read_commands,
            test_commands: harness.test_commands,
            check_commands: harness.check_commands,
            command_env: harness.command_env,
            read_dotfiles: harness.read_dotfiles,
            oracle_timeout_secs: harness.oracle_timeout_secs,
            max_command_length: harness.max_command_length,
            language_server_timeout_secs: harness.language_server_timeout_secs,
            language_servers: harness.language_servers,
            search: SearchSettings::default(),
            loaders: HashMap::new(),
        }
    }
}

impl ToolsFile {
    fn apply(mut self, settings: &Settings) {
        for (extension, command) in [("pdf", "pdftotext $1 -"), ("docx", "pandoc --to plain $1")] {
            let loaders = self.loaders.entry(extension.to_string());
            loaders.or_insert_with(|| command.to_string());
        }
        settings.files.write().loaders = self.loaders;
        *settings.search.write() = self.search;
        *settings.tools.write() = ToolSettings {
            function_calling: self.enabled,
            use_tools: self.use_tools,
            max_tool_output_chars: self.max_output_chars,
            tool_output_mask_keep_last: self.keep_last_turns,
        };
        let mut harness = settings.harness.write();
        harness.read_commands = self.read_commands;
        harness.test_commands = self.test_commands;
        harness.check_commands = self.check_commands;
        harness.command_env = self.command_env;
        harness.read_dotfiles = self.read_dotfiles;
        harness.oracle_timeout_secs = self.oracle_timeout_secs;
        harness.max_command_length = self.max_command_length;
        harness.language_servers = self.language_servers;
        harness.language_server_timeout_secs = self.language_server_timeout_secs;
    }
}

/// `["read", "web_search"]`, or `"read,web_search"` as in `:set tools`.
fn names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, expecting = "expected a list of names")]
    enum Names {
        One(String),
        Many(Vec<String>),
    }
    let names = match Names::deserialize(deserializer)? {
        Names::One(names) => names,
        Names::Many(names) => names.join(","),
    };
    Ok(Some(names).filter(|v| !v.trim().is_empty()))
}

// ---- tui.toml -----------------------------------------------------------------------

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent TOML/serde TUI config switches"
)]
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct TuiFile {
    keybindings: String,
    #[serde(deserialize_with = "filled")]
    editor: Option<String>,
    status: Vec<StatusSegment>,
    status_style: String,
    status_separator: String,
    auto_modes: Vec<AutoMode>,
    default_auto_mode: DefaultAutoMode,
    highlight: bool,
    show_thinking: bool,
    show_tools: bool,
    #[serde(deserialize_with = "wrap")]
    wrap: Option<String>,
    wrap_code: bool,
    mascot: bool,
    mascot_speech_chance: u8,
    /// A role, and its color. The others are those of the terminal.
    colors: ColorsConfig,
}

impl Default for TuiFile {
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
            colors: ColorsConfig::default(),
        }
    }
}

/// `auto` when empty: `no` is how not to wrap.
fn wrap<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(filled(deserializer)?.or_else(|| DisplaySettings::default().wrap))
}

impl TuiFile {
    fn check(&mut self) -> Result<()> {
        if *NO_COLOR {
            self.highlight = false;
        }
        Palette::from_config(&self.colors).context("Invalid `colors`")?;
        TuiSettings::check_status(&self.status, &self.status_style)?;
        TuiSettings::check_auto_modes(&self.auto_modes)?;
        if self.mascot_speech_chance > 100 {
            bail!("`mascot_speech_chance` must be between 0 and 100");
        }
        let mut unique_modes = Vec::with_capacity(self.auto_modes.len());
        for mode in self.auto_modes.drain(..) {
            if !unique_modes.contains(&mode) {
                unique_modes.push(mode);
            }
        }
        self.auto_modes = unique_modes;
        Ok(())
    }

    fn apply(self, settings: &Settings) {
        *settings.display.write() = DisplaySettings {
            highlight: self.highlight,
            show_thinking: self.show_thinking,
            show_tools: self.show_tools,
            palette: Palette::from_config(&self.colors).unwrap_or_default(),
            wrap: self.wrap,
            wrap_code: self.wrap_code,
            mascot: self.mascot,
            mascot_speech_chance: self.mascot_speech_chance,
        };
        let mut tui = settings.tui.write();
        // One set with `:auto default` stays until the file says another.
        let default_auto_mode = match self.default_auto_mode == tui.config_default_auto_mode {
            true => tui.default_auto_mode,
            false => self.default_auto_mode,
        };
        *tui = TuiSettings {
            keybindings: self.keybindings,
            editor: self.editor,
            status: self.status,
            status_style: self.status_style,
            status_separator: self.status_separator,
            auto_modes: self.auto_modes,
            default_auto_mode,
            config_default_auto_mode: self.default_auto_mode,
        };
    }
}

// ---- Environment variables ----------------------------------------------------------

/// The groups of `config.toml`: `PENPEN_{GROUP}_{SETTING}` sets one of their settings.
const CONFIG_GROUPS: [&str; 5] = ["models", "start", "history", "requests", "chat"];

/// A file, then the environment variables over it.
fn parse_part<T: DeserializeOwned>(
    part: ConfigPart,
    content: &str,
    variables: &[(String, String)],
) -> Result<T> {
    // Read alone first, as only errors of the text itself say on which line.
    let file = parse_toml(content)?;
    let variables: Vec<_> = variables
        .iter()
        .filter_map(|(name, value)| Some((read_variable(part, name)?, value)))
        .collect();
    if variables.is_empty() {
        return Ok(file);
    }
    let mut document: DocumentMut = content.parse()?;
    for ((group, setting), value) in variables {
        set_variable(document.as_table_mut(), group, &setting, value)?;
    }
    toml_edit::de::from_document(document).context("Invalid environment variable")
}

/// The group, for `config.toml`, and the setting of a variable about this file. The others are
/// named after their file: `PENPEN_TUI_KEYBINDINGS`.
fn read_variable(part: ConfigPart, name: &str) -> Option<(Option<&'static str>, String)> {
    let setting_of = |prefix: &str| {
        let setting = name.strip_prefix(&get_env_name(&format!("{prefix}_")))?;
        // `PENPEN_TOOLS_DIR` is where the tools are.
        (setting != "DIR").then(|| setting.to_ascii_lowercase())
    };
    match part {
        ConfigPart::Config => CONFIG_GROUPS
            .iter()
            .find_map(|group| Some((Some(*group), setting_of(group)?))),
        ConfigPart::Clients => None,
        _ => Some((None, setting_of(part.name())?)),
    }
}

/// As in the file, but for the quotes of a text, which are optional. Empty or `null`, it is as
/// if the file did not have the setting.
fn set_variable(table: &mut Table, group: Option<&str>, setting: &str, value: &str) -> Result<()> {
    let table: &mut dyn toml_edit::TableLike = match group {
        None => table,
        Some(group) => {
            let group_table = table.entry(group).or_insert(Item::Table(Table::new()));
            let group_table = group_table.as_table_like_mut();
            group_table.with_context(|| format!("`{group}` is not a table"))?
        }
    };
    if ["", "null"].contains(&value.trim()) {
        table.remove(setting);
        return Ok(());
    }
    let value = match value.parse::<Value>() {
        Ok(Value::Datetime(_)) | Err(_) => Value::from(value),
        Ok(value) => value,
    };
    table.insert(setting, Item::Value(value));
    Ok(())
}

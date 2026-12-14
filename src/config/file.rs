//! `config.yaml`: how PenPen behaves. Each group is a part of `Settings`, or goes to
//! several.
use crate::config::clients::{ClientsFile, nullable, parse_yaml};
use crate::config::paths;
use crate::config::settings::{
    DEFAULT_SYSTEM_PROMPT_DATE, DisplaySettings, HarnessSettings, ModelDefaults, ProviderSettings,
    RagSettings, ReplSettings, RunFlags, SessionSettings, Settings, StartSettings, ToolSettings,
};
use crate::utils::{IS_STDOUT_TERMINAL, NO_COLOR, get_env_name};

use anyhow::{Context, Result};
use parking_lot::RwLock;
use serde::Deserialize;
use serde_yaml_ng::{Mapping, Value};
use terminal_colorsaurus::{ColorScheme, QueryOptions, color_scheme};

use std::collections::HashMap;
use std::env;
use std::fs::read_to_string;
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Terminal dark/light theme detected once at startup via OSC color queries.
/// Reused by hot reloads so the background watcher never talks to the terminal
/// while `reedline` owns stdin/stdout.
static DETECTED_TERMINAL_THEME: OnceLock<Option<&'static str>> = OnceLock::new();

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ConfigFile {
    #[serde(deserialize_with = "nullable")]
    models: ModelDefaults,
    #[serde(deserialize_with = "nullable")]
    start: StartSettings,
    #[serde(deserialize_with = "nullable")]
    repl: ReplGroup,
    #[serde(deserialize_with = "nullable")]
    tools: ToolSettings,
    #[serde(deserialize_with = "nullable")]
    history: SessionSettings,
    #[serde(deserialize_with = "nullable")]
    rag: RagSettings,
    #[serde(deserialize_with = "nullable")]
    files: FilesGroup,
    #[serde(deserialize_with = "nullable")]
    code: HarnessSettings,
    #[serde(deserialize_with = "nullable")]
    requests: RequestsGroup,
}

/// The groups of the file: their settings can be set by `PENPEN_{GROUP}_{SETTING}`.
const GROUPS: [&str; 9] = [
    "models", "start", "repl", "tools", "history", "rag", "files", "code", "requests",
];

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ReplGroup {
    keybindings: String,
    editor: Option<String>,
    left_prompt: Option<String>,
    right_prompt: Option<String>,
    highlight: bool,
    show_thinking: bool,
    theme: Option<String>,
    tool_color: Option<String>,
    wrap: Option<String>,
    wrap_code: bool,
}

impl Default for ReplGroup {
    fn default() -> Self {
        let repl = ReplSettings::default();
        let display = DisplaySettings::default();
        Self {
            keybindings: repl.keybindings,
            editor: repl.editor,
            left_prompt: repl.left_prompt,
            right_prompt: repl.right_prompt,
            highlight: display.highlight,
            show_thinking: display.show_thinking,
            theme: display.theme,
            tool_color: display.tool_color,
            wrap: display.wrap,
            wrap_code: display.wrap_code,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FilesGroup {
    /// The command that reads the files of an extension.
    loaders: HashMap<String, String>,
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

/// The settings of `config.yaml` and `clients.yaml`. Both can be missing.
pub(crate) fn load_settings(asks_terminal: bool) -> Result<(Settings, ModelDefaults)> {
    let mut file = ConfigFile::load(&paths::config_file())?;
    if asks_terminal {
        file.detect_terminal_theme();
    }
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
            file.repl.highlight = false;
        }
        if file.repl.highlight
            && file.repl.theme.is_none()
            && let Some(Some(theme)) = DETECTED_TERMINAL_THEME.get()
        {
            file.repl.theme = Some((*theme).into());
        }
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

    /// Probes the terminal once to infer a dark/light theme when none is set.
    ///
    /// Must only be called before an interactive line editor (`reedline`) takes
    /// over stdin/stdout: sending OSC color queries from a background reload
    /// races with `reedline` reading the terminal and leaks the response into
    /// the input buffer.
    pub(crate) fn detect_terminal_theme(&mut self) {
        if self.repl.highlight && self.repl.theme.is_none() && *IS_STDOUT_TERMINAL {
            let detected = *DETECTED_TERMINAL_THEME.get_or_init(|| {
                color_scheme(QueryOptions::default())
                    .ok()
                    .map(|scheme| match scheme {
                        ColorScheme::Dark => "dark",
                        ColorScheme::Light => "light",
                    })
            });
            self.repl.theme = detected.map(Into::into);
        }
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
                highlight: self.repl.highlight,
                show_thinking: self.repl.show_thinking,
                theme: self.repl.theme,
                tool_color: self.repl.tool_color,
                wrap: self.repl.wrap,
                wrap_code: self.repl.wrap_code,
            }),
            repl: shared(ReplSettings {
                keybindings: self.repl.keybindings,
                editor: self.repl.editor,
                left_prompt: self.repl.left_prompt,
                right_prompt: self.repl.right_prompt,
            }),
            sessions: shared(SessionSettings {
                compress_model: models.compress.clone(),
                ..self.history
            }),
            rag: shared(RagSettings {
                embedding_model: models.embedding.clone(),
                reranker_model: models.reranker.clone(),
                document_loaders: self.files.loaders,
                ..self.rag
            }),
            tools: shared(self.tools),
            harness: shared(self.code),
            run: shared(RunFlags {
                #[cfg(test)]
                echo: false,
                stream: self.requests.stream,
                system_prompt_date: self.requests.date,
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

//! Pure storage path snapshot and port for loading configuration and UI preferences.
use crate::domain::config::settings::{AutoMode, ModelDefaults, Settings};

use anyhow::Result;

use std::fmt::Debug;
use std::path::PathBuf;

/// Target mode(s) for persisting interactive `:auto default` overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoDefaultScope {
    Chat,
    Code,
    All,
}

/// One of the files of the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigPart {
    Config,
    Clients,
    Tools,
    Tui,
    Code,
}

impl ConfigPart {
    pub const ALL: [Self; 5] = [
        Self::Config,
        Self::Clients,
        Self::Tools,
        Self::Tui,
        Self::Code,
    ];

    /// Its file, without `.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Clients => "clients",
            Self::Tools => "tools",
            Self::Tui => "tui",
            Self::Code => "code",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Config => "default models, history, requests",
            Self::Clients => "providers and their models",
            Self::Tools => "tools, commands, web search, language servers",
            Self::Tui => "keys, approvals, status line, colors",
            Self::Code => "CODE mode",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let name = name.strip_suffix(".toml").unwrap_or(name);
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// Filesystem paths reported by `:info` and `:sysinfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoragePaths {
    pub config_file: PathBuf,
    pub clients_file: PathBuf,
    pub tools_file: PathBuf,
    pub tui_file: PathBuf,
    pub code_file: PathBuf,
    pub available_models_file: PathBuf,
    pub env_file: PathBuf,
    pub tools_dir: PathBuf,
    pub agents_dir: PathBuf,
    pub log_path: Option<PathBuf>,
}

/// Port for reading configuration files, persisted UI preferences, and storage locations.
pub trait ConfigStore: Debug + Send + Sync {
    /// Loads the files of the configuration into runtime settings and model defaults.
    fn load_settings(&self) -> Result<(Settings, ModelDefaults)>;

    /// Applies persisted interactive UI preferences (`ui_state.toml`) onto `settings`.
    fn apply_ui_state(&self, settings: &Settings);

    /// Persists an interactive `:auto default` override (`None` resets to `tui.toml`).
    fn set_default_auto_mode(&self, scope: AutoDefaultScope, mode: Option<AutoMode>) -> Result<()>;

    /// Returns the filesystem paths exposed by `:info` and `:sysinfo`.
    fn paths(&self) -> StoragePaths;
}

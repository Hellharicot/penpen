//! Pure storage path snapshot and port for loading configuration and UI preferences.
use crate::domain::config::settings::{ModelDefaults, Settings};

use anyhow::Result;

use std::fmt::Debug;
use std::path::PathBuf;

/// Filesystem paths reported by `:info` and `:sysinfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoragePaths {
    pub config_file: PathBuf,
    pub clients_file: PathBuf,
    pub available_models_file: PathBuf,
    pub env_file: PathBuf,
    pub tools_dir: PathBuf,
    pub agents_dir: PathBuf,
    pub log_path: Option<PathBuf>,
}

/// Port for reading configuration files, persisted UI preferences, and storage locations.
pub trait ConfigStore: Debug + Send + Sync {
    /// Loads `config.yaml` and `clients.yaml` into runtime settings and model defaults.
    fn load_settings(&self) -> Result<(Settings, ModelDefaults)>;

    /// Applies persisted interactive UI preferences (`ui_state.yaml`) onto `settings`.
    fn apply_ui_state(&self, settings: &Settings);

    /// Returns the filesystem paths exposed by `:info` and `:sysinfo`.
    fn paths(&self) -> StoragePaths;
}

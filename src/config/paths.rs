use crate::utils::get_env_name;

use anyhow::{Context, Result, anyhow};

use std::env;
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};

pub(crate) const CONFIG_FILE_NAME: &str = "config.yaml";

pub(crate) const CLIENTS_FILE_NAME: &str = "clients.yaml";

pub(crate) const ENV_FILE_NAME: &str = ".env";

pub(crate) const HISTORY_FILE_NAME: &str = "history.txt";

pub(crate) const UI_STATE_FILE_NAME: &str = "ui_state.yaml";

pub(crate) const SESSIONS_DIR_NAME: &str = "sessions";

pub(crate) const TOOLS_DIR_NAME: &str = "tools";

pub(crate) const TOOLKITS_FILE_NAME: &str = "toolkits.yaml";

pub(crate) const AGENTS_DIR_NAME: &str = "agents";

pub(crate) const LOGS_DIR_NAME: &str = "logs";

#[cfg(not(test))]
pub(crate) fn default_config_dir() -> PathBuf {
    if let Ok(v) = env::var("XDG_CONFIG_HOME") {
        PathBuf::from(v).join(env!("CARGO_CRATE_NAME"))
    } else {
        let dir = dirs::config_dir().expect("No user's config directory");
        dir.join(env!("CARGO_CRATE_NAME"))
    }
}

/// Test builds never resolve to the user's real configuration: harness tests
/// write state files, and reading real roles makes tests machine-dependent.
#[cfg(test)]
pub(crate) fn default_config_dir() -> PathBuf {
    env::temp_dir().join(format!("penpen-test-sandbox-{}", std::process::id()))
}

/// Makes the folder if needed, then lets only its owner in: what is inside is then private,
/// whatever the mode of each file. On Windows, the profile folders already are.
pub fn make_private(dir: &Path) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create '{}'", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir)?.permissions().mode() & 0o777;
        if mode != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("Unable to make '{}' private", dir.display()))?;
        }
    }
    Ok(())
}

/// Where PenPen keeps what it writes for the user: sessions, keys, logs, caches.
pub fn make_own_folders_private() -> Result<()> {
    make_private(&config_dir())?;
    make_private(&cache_dir())
}

pub fn ensure_parent_exists(path: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Failed to write to '{}', No parent path", path.display()))?;
    if !parent.exists() {
        create_dir_all(parent).with_context(|| {
            format!(
                "Failed to write to '{}', Cannot create parent directory",
                path.display()
            )
        })?;
    }
    Ok(())
}

pub fn config_dir() -> PathBuf {
    if let Ok(v) = env::var(get_env_name("config_dir")) {
        PathBuf::from(v)
    } else {
        default_config_dir()
    }
}

pub fn local_path(name: &str) -> PathBuf {
    config_dir().join(name)
}

pub fn config_file() -> PathBuf {
    match env::var(get_env_name("config_file")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(CONFIG_FILE_NAME),
    }
}

pub fn clients_file() -> PathBuf {
    local_path(CLIENTS_FILE_NAME)
}

/// Persistent input history for the interactive TUI.
pub fn history_file() -> PathBuf {
    local_path(HISTORY_FILE_NAME)
}

/// Persistent UI display toggles and interactive `:auto default` preferences.
pub fn ui_state_file() -> PathBuf {
    local_path(UI_STATE_FILE_NAME)
}

/// Directory containing CHAT mode activity logs (one subfolder per run).
pub fn logs_dir() -> PathBuf {
    local_path(LOGS_DIR_NAME)
}

pub fn env_file() -> PathBuf {
    match env::var(get_env_name("env_file")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(ENV_FILE_NAME),
    }
}

pub fn tools_dir() -> PathBuf {
    match env::var(get_env_name("tools_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(TOOLS_DIR_NAME),
    }
}

pub fn toolkits_file() -> PathBuf {
    tools_dir().join(TOOLKITS_FILE_NAME)
}

/// The CHAT agents of the user, one Markdown file each.
pub fn agents_dir() -> PathBuf {
    match env::var(get_env_name("agents_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(AGENTS_DIR_NAME),
    }
}

pub fn agent_file(name: &str) -> PathBuf {
    agents_dir().join(format!("{name}.md"))
}

/// The models that can be used, as the APIs last listed them. Can be deleted.
pub fn available_models_file() -> PathBuf {
    cache_dir().join("models.yaml")
}

/// The copies in which `_tester` works, and what it builds. Can be deleted.
pub fn tester_dir() -> PathBuf {
    cache_dir().join("tester")
}

fn cache_dir() -> PathBuf {
    match env::var(get_env_name("cache_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => default_cache_dir(),
    }
}

#[cfg(not(test))]
fn default_cache_dir() -> PathBuf {
    let dir = dirs::cache_dir().expect("No user's cache directory");
    dir.join(env!("CARGO_CRATE_NAME"))
}

#[cfg(test)]
fn default_cache_dir() -> PathBuf {
    default_config_dir().join("cache")
}

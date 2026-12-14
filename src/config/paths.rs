use crate::utils::{get_env_name, normalize_env_name};

use anyhow::{Context, Result, anyhow};

use std::env;
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};

pub(crate) const CONFIG_FILE_NAME: &str = "config.yaml";

pub(crate) const CLIENTS_FILE_NAME: &str = "clients.yaml";

pub(crate) const ROLES_DIR_NAME: &str = "roles";

pub(crate) const ENV_FILE_NAME: &str = ".env";

pub(crate) const MESSAGES_FILE_NAME: &str = "messages.md";

pub(crate) const SESSIONS_DIR_NAME: &str = "sessions";

pub(crate) const RAGS_DIR_NAME: &str = "rags";

pub(crate) const TOOLS_DIR_NAME: &str = "tools";

pub(crate) const TOOLKITS_FILE_NAME: &str = "toolkits.yaml";

pub(crate) const AGENTS_DIR_NAME: &str = "agents";

pub(crate) const HARNESS_DIR_NAME: &str = "harness";

pub(crate) const AGENT_CARD_FILE_NAME: &str = "agent_card.yaml";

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

pub fn roles_dir() -> PathBuf {
    match env::var(get_env_name("roles_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(ROLES_DIR_NAME),
    }
}

pub fn role_file(name: &str) -> PathBuf {
    roles_dir().join(format!("{name}.md"))
}

pub fn env_file() -> PathBuf {
    match env::var(get_env_name("env_file")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(ENV_FILE_NAME),
    }
}

pub fn rags_dir() -> PathBuf {
    match env::var(get_env_name("rags_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(RAGS_DIR_NAME),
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

pub fn agents_dir() -> PathBuf {
    match env::var(get_env_name("agents_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(AGENTS_DIR_NAME),
    }
}

/// Harness (DEV orchestration) root dir: `~/.config/penpen/harness/`,
/// overridable via the `PENPEN_HARNESS_DIR` env var like the other dirs.
pub fn harness_dir() -> PathBuf {
    match env::var(get_env_name("harness_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => local_path(HARNESS_DIR_NAME),
    }
}

/// Harness dir for a given project: `<harness_dir>/<project_name>/`.
pub fn harness_project_dir(project_name: &str) -> PathBuf {
    harness_dir().join(project_name)
}

pub fn agent_dir(name: &str) -> PathBuf {
    match env::var(format!("{}_AGENT_DIR", normalize_env_name(name))) {
        Ok(value) => PathBuf::from(value),
        Err(_) => agents_dir().join(name),
    }
}

pub fn agent_card_file(name: &str) -> PathBuf {
    agent_dir(name).join(AGENT_CARD_FILE_NAME)
}

pub fn agent_config_file(name: &str) -> PathBuf {
    match env::var(format!("{}_CONFIG_FILE", normalize_env_name(name))) {
        Ok(value) => PathBuf::from(value),
        Err(_) => agent_dir(name).join(CONFIG_FILE_NAME),
    }
}

pub fn agent_tools_dir(name: &str) -> PathBuf {
    agent_dir(name).join(TOOLS_DIR_NAME)
}

pub fn agent_rag_file(agent_name: &str, rag_name: &str) -> PathBuf {
    agent_dir(agent_name).join(format!("{rag_name}.yaml"))
}

/// The models that can be used, as the APIs last listed them. Can be deleted.
pub fn available_models_file() -> PathBuf {
    cache_dir().join("models.yaml")
}

/// Copies of settings of the home folder, without their secrets, for the sandbox.
pub fn sandbox_dir() -> PathBuf {
    cache_dir().join("sandbox")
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

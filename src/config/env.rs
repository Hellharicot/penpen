use crate::config::paths;
use crate::utils::{get_env_name, parse_bool};

use anyhow::{Result, bail};
use log::debug;

use std::env;
use std::fs::read_to_string;

/// Charge le fichier `.env` utilisateur au démarrage (appelé depuis `main.rs:37`).
///
/// AUDIT (BACKLOG étape 13) : c'est le SEUL point de `std::env::set_var` global
/// hors tests de tout le binaire — comportement voulu (chargement du .env utilisateur).
/// Le chargement/exécution des tools personnalisés de ~/.config/penpen/tools
/// (src/function.rs: `Functions::init` ~500, `run_llm_function_with_config` ~826-893)
/// ne modifie JAMAIS l'env globale du process : les variables (PATH, LLM_OUTPUT,
/// PENPEN_USAGE_FILE) sont injectées via une HashMap `envs` locale passée à
/// `run_command` (src/utils/command.rs:81), qui les transmet au sous-processus via
/// `Command::envs(...)` uniquement. Tous les autres set_var/remove_var du code
/// (src/config/agent.rs, src/harness/*, src/function.rs:1220) sont dans des
/// `#[cfg(test)] mod tests`.
pub fn load_env_file() -> Result<()> {
    let env_file_path = paths::env_file();
    let contents = match read_to_string(&env_file_path) {
        Ok(v) => v,
        Err(_) => return Ok(()),
    };
    debug!("Use env file '{}'", env_file_path.display());
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            // SAFETY: called once at startup, before any threads are spawned,
            // and only mutates the process environment from the main thread.
            unsafe { env::set_var(key.trim(), value.trim()) };
        }
    }
    Ok(())
}

pub(crate) fn read_env_value<T>(key: &str) -> Option<Option<T>>
where
    T: std::str::FromStr,
{
    let value = env::var(key).ok()?;
    let value = parse_value(&value).ok()?;
    Some(value)
}

pub(crate) fn parse_value<T>(value: &str) -> Result<Option<T>>
where
    T: std::str::FromStr,
{
    let value = if value == "null" {
        None
    } else {
        let value = match value.parse() {
            Ok(value) => value,
            Err(_) => bail!("Invalid value '{}'", value),
        };
        Some(value)
    };
    Ok(value)
}

pub(crate) fn read_env_bool(key: &str) -> Option<Option<bool>> {
    let value = env::var(key).ok()?;
    Some(parse_bool(&value))
}

/// Model id to run with when there is no config file, from `PENPEN_PROVIDER`
/// or `PENPEN_PLATFORM`.
pub fn dynamic_model_from_env() -> Option<String> {
    env::var(get_env_name("provider"))
        .ok()
        .or_else(|| env::var(get_env_name("platform")).ok())
}

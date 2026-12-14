use crate::config::{ensure_parent_exists, paths};
use crate::utils::parse_bool;

use anyhow::{Result, bail};
use log::debug;
use parking_lot::Mutex;

use std::collections::BTreeSet;
use std::env;
use std::fs::{OpenOptions, read_to_string};
use std::io::Write;

/// The variables that come from the `.env` file of the user.
static FROM_ENV_FILE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// What the programs that run the code of agents must not get: the keys of the providers, and
/// all that only PenPen was given.
pub fn private_variables() -> Vec<String> {
    let from_file = FROM_ENV_FILE.lock();
    let names = env::vars_os().filter_map(|(name, _)| name.into_string().ok());
    names
        .filter(|v| from_file.contains(v) || v.ends_with("_API_KEY"))
        .collect()
}

/// Loads the user's `.env` file at startup. Outside tests, this is the only place
/// that changes the environment of the whole process: external tools get their
/// variables through `ToolCommand::envs` instead.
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
            FROM_ENV_FILE.lock().insert(key.trim().to_string());
        }
    }
    Ok(())
}

/// Adds a variable to the `.env` file of the user, only readable by them, and to this
/// process.
pub fn save_env_variable(name: &str, value: &str) -> Result<()> {
    let path = paths::env_file();
    ensure_parent_exists(&path)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    // The last line of a file written by hand may not be ended.
    let content = read_to_string(&path)?;
    let start = match content.is_empty() || content.ends_with('\n') {
        true => "",
        false => "\n",
    };
    writeln!(file, "{start}{name}={value}")?;
    // SAFETY: like `load_env_file`, at startup, before anything reads the environment from
    // another thread.
    unsafe { env::set_var(name, value) };
    FROM_ENV_FILE.lock().insert(name.to_string());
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

use crate::config::paths;
use crate::utils::get_env_name;

use simplelog::LevelFilter;

use std::env;
use std::path::PathBuf;

/// The log level and file, or `None` when logging is off: the default in release builds.
pub fn log_config() -> Option<(LevelFilter, PathBuf)> {
    let log_level = env::var(get_env_name("log_level"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(match cfg!(debug_assertions) {
            true => LevelFilter::Debug,
            false => LevelFilter::Off,
        });
    if log_level == LevelFilter::Off {
        return None;
    }
    let log_path = match env::var(get_env_name("log_path")) {
        Ok(v) => PathBuf::from(v),
        Err(_) => paths::local_path(&format!("{}.log", env!("CARGO_CRATE_NAME"))),
    };
    Some((log_level, log_path))
}

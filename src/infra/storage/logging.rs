use super::paths;
use crate::base::{ensure_parent_exists, get_env_name};

use anyhow::Result;
use simplelog::{ConfigBuilder, LevelFilter, WriteLogger, format_description};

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

/// Initializes the file logger according to [`log_config`].
pub fn setup_logger() -> Result<()> {
    let Some((log_level, log_path)) = log_config() else {
        return Ok(());
    };
    let crate_name = env!("CARGO_CRATE_NAME");
    let log_filter = env::var(get_env_name("log_filter")).unwrap_or_else(|_| crate_name.into());
    let config = ConfigBuilder::new()
        .add_filter_allow(log_filter)
        .set_time_format_custom(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .set_thread_level(LevelFilter::Off)
        .build();
    ensure_parent_exists(&log_path)?;
    let log_file = std::fs::File::create(log_path)?;
    WriteLogger::init(log_level, config, log_file)?;
    Ok(())
}

use crate::config::paths;
use crate::utils::get_env_name;

use anyhow::Result;
use simplelog::LevelFilter;

use std::env;
use std::path::PathBuf;

pub fn log_config(is_serve: bool) -> Result<(LevelFilter, Option<PathBuf>)> {
    let log_level = env::var(get_env_name("log_level"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(match cfg!(debug_assertions) {
            true => LevelFilter::Debug,
            false => {
                if is_serve {
                    LevelFilter::Info
                } else {
                    LevelFilter::Off
                }
            }
        });
    if log_level == LevelFilter::Off {
        return Ok((log_level, None));
    }
    let log_path = match env::var(get_env_name("log_path")) {
        Ok(v) => Some(PathBuf::from(v)),
        Err(_) => match is_serve {
            true => None,
            false => Some(paths::local_path(&format!(
                "{}.log",
                env!("CARGO_CRATE_NAME")
            ))),
        },
    };
    Ok((log_level, log_path))
}

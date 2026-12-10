//! Interactive creation of `config.yaml` when none exists.
use crate::client::{create_client_config, list_client_types};
use crate::config::env::dynamic_model_from_env;
use crate::config::file::CLIENTS_FIELD;
use crate::config::{ensure_parent_exists, paths};
use crate::utils::IS_STDOUT_TERMINAL;

use anyhow::{Context, Result};
use inquire::{Confirm, Select};

use std::path::Path;
use std::process;

pub async fn ensure_config_file() -> Result<()> {
    let config_path = paths::config_file();
    if config_path.exists() || dynamic_model_from_env().is_some() || !*IS_STDOUT_TERMINAL {
        return Ok(());
    }
    create_config_file(&config_path).await
}

async fn create_config_file(config_path: &Path) -> Result<()> {
    let ans = Confirm::new("No config file, create a new one?")
        .with_default(true)
        .prompt()?;
    if !ans {
        process::exit(0);
    }

    let client = Select::new("API Provider (required):", list_client_types()).prompt()?;

    let mut config = serde_json::json!({});
    let (model, clients_config) = create_client_config(client).await?;
    config["chat_model"] = model.into();
    config[CLIENTS_FIELD] = clients_config;

    let config_data =
        serde_yaml_ng::to_string(&config).with_context(|| "Failed to create config")?;
    let config_data = format!(
        "# see https://github.com/hellharicot/penpen/blob/main/config.example.yaml\n\n{config_data}"
    );

    ensure_parent_exists(config_path)?;
    std::fs::write(config_path, config_data)
        .with_context(|| format!("Failed to write to '{}'", config_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::prelude::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(config_path, perms)?;
    }

    println!("✓ Saved the config file to '{}'.\n", config_path.display());

    Ok(())
}

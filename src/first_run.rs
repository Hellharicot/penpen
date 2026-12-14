//! Interactive creation of `config.yaml` when none exists: which provider, its
//! settings, and the default model.
use crate::client::{
    OPENAI_COMPATIBLE, SetupPrompt, compatible_api_base, fetch_models, guess_model,
    known_chat_models, list_client_types, save_synced_models, setup_prompts,
};
use crate::config::env::dynamic_model_from_env;
use crate::config::file::CLIENTS_FIELD;
use crate::config::providers::ProviderEntry;
use crate::config::{ensure_parent_exists, paths};
use crate::utils::{IS_STDOUT_TERMINAL, abortable_run_with_spinner, create_abort_signal};

use anyhow::{Context, Result, bail};
use inquire::{Confirm, Select, Text, required};
use serde_json::{Value, json};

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

/// Asks for the settings of a provider. Returns the chosen model and the `clients:`
/// section to save.
async fn create_client_config(client: &str) -> Result<(String, Value)> {
    let (name, mut config) = match setup_prompts(client) {
        Some(prompts) if client != OPENAI_COMPATIBLE => {
            (client.to_string(), ask_settings(client, prompts)?)
        }
        _ => ask_compatible_settings(client)?,
    };
    let model = set_client_models_config(&mut config, &name).await?;
    Ok((model, json!([config])))
}

fn ask_settings(kind: &str, prompts: &[SetupPrompt]) -> Result<Value> {
    let mut config = json!({ "type": kind });
    for prompt in prompts {
        let env_name = format!("{kind}_{}", prompt.key).to_ascii_uppercase();
        let required = std::env::var(&env_name).is_err();
        let value = prompt_input_string(prompt.label, required, prompt.help)?;
        if !value.is_empty() {
            config[prompt.key] = value.into();
        }
    }
    Ok(config)
}

fn ask_compatible_settings(client: &str) -> Result<(String, Value)> {
    let name = if client == OPENAI_COMPATIBLE {
        prompt_input_string("Provider Name", true, None)?.replace(' ', "-")
    } else {
        client.to_string()
    };
    let api_base = compatible_api_base(client).unwrap_or("http(s)://{API_ADDR}/v1");
    let api_base = if api_base.contains('{') {
        prompt_input_string("API Base", true, Some(&format!("e.g. {api_base}")))?
    } else {
        api_base.to_string()
    };
    let mut config = json!({
        "type": OPENAI_COMPATIBLE,
        "name": name,
        "api_base": api_base,
    });
    let api_key = prompt_input_string("API Key", false, None)?;
    if !api_key.is_empty() {
        config["api_key"] = api_key.into();
    }
    Ok((name, config))
}

/// Asks the provider for its models, and the user for the default one. The models are
/// only written in the config when neither the provider nor PenPen knows them.
async fn set_client_models_config(client_config: &mut Value, client: &str) -> Result<String> {
    let entry: ProviderEntry = serde_json::from_value(client_config.clone())?;
    let fetch = fetch_models(&entry, None);
    let fetched = abortable_run_with_spinner(fetch, "Listing models", create_abort_signal()).await;
    let model_names = match fetched {
        Ok(models) => {
            let chat_models = models.iter().filter(|v| v.model_type == "chat");
            let names = chat_models.map(|v| v.name.clone()).collect();
            save_synced_models(&[(client.to_string(), models)].into_iter().collect())?;
            names
        }
        Err(err) => {
            eprintln!("✗ {err:#}");
            match known_chat_models(client) {
                Some(names) => names,
                None => {
                    let names = ask_model_names()?;
                    let models = names.iter().filter_map(|v| guess_model(v));
                    client_config["models"] = json!(models.collect::<Vec<_>>());
                    names
                }
            }
        }
    };
    let model_name = select_model(model_names)?;
    Ok(format!("{client}:{model_name}"))
}

fn ask_model_names() -> Result<Vec<String>> {
    let help = "Separated by commas, e.g. llama3.3,qwen2.5";
    let names = prompt_input_string("LLMs to add", true, Some(help))?;
    let names = names.split(',').map(|v| v.trim());
    Ok(names
        .filter(|v| !v.is_empty())
        .map(|v| v.to_string())
        .collect())
}

fn select_model(model_names: Vec<String>) -> Result<String> {
    if model_names.is_empty() {
        bail!("No models");
    }
    let model = if model_names.len() == 1 {
        model_names[0].clone()
    } else {
        Select::new("Default Model (required):", model_names).prompt()?
    };
    Ok(model)
}

fn prompt_input_string(
    desc: &str,
    required: bool,
    help_message: Option<&str>,
) -> anyhow::Result<String> {
    let desc = if required {
        format!("{desc} (required):")
    } else {
        format!("{desc} (optional):")
    };
    let mut text = Text::new(&desc);
    if required {
        text = text.with_validator(required!("This field is required"))
    }
    if let Some(help_message) = help_message {
        text = text.with_help_message(help_message);
    }
    let text = text.prompt()?;
    Ok(text)
}

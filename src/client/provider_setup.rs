//! Interactive prompts that build a `clients:` entry.
use super::providers::{OPENAI_COMPATIBLE, Provider, compatible_host, find_provider};
use crate::client::ALL_PROVIDER_MODELS;
use crate::utils::{abortable_run_with_spinner, create_abort_signal, fetch_models};

use anyhow::{Result, bail};
use fancy_regex::Regex;
use inquire::list_option::ListOption;
use inquire::validator::Validation;
use inquire::{MultiSelect, Select, Text, required};
use serde_json::{Value, json};

use std::sync::LazyLock;

static EMBEDDING_MODEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((^|/)(bge-|e5-|uae-|gte-|text-)|embed|multilingual|minilm)").unwrap()
});

/// Asks for the settings of a provider. Returns the chosen model and the `clients:`
/// section to save.
pub async fn create_client_config(client: &str) -> Result<(String, Value)> {
    let (name, mut config) = match find_provider(client) {
        Some(provider) if provider.kind() != OPENAI_COMPATIBLE => {
            (client.to_string(), ask_settings(provider)?)
        }
        _ => ask_compatible_settings(client)?,
    };
    let model = set_client_models_config(&mut config, &name).await?;
    Ok((model, json!([config])))
}

fn ask_settings(provider: &dyn Provider) -> Result<Value> {
    let kind = provider.kind();
    let mut config = json!({ "type": kind });
    for prompt in provider.setup_prompts() {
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
    let api_base = compatible_host(client).unwrap_or("http(s)://{API_ADDR}/v1");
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

async fn set_client_models_config(client_config: &mut Value, client: &str) -> Result<String> {
    if let Some(provider) = ALL_PROVIDER_MODELS.iter().find(|v| v.provider == client) {
        let models: Vec<String> = provider
            .models
            .iter()
            .filter(|v| v.model_type == "chat")
            .map(|v| v.name.clone())
            .collect();
        let model_name = select_model(models)?;
        return Ok(format!("{client}:{model_name}"));
    }
    let mut model_names = vec![];
    if let (Some(true), Some(api_base), api_key) = (
        client_config["type"]
            .as_str()
            .map(|v| v == OPENAI_COMPATIBLE),
        client_config["api_base"].as_str(),
        client_config["api_key"]
            .as_str()
            .map(|v| v.to_string())
            .or_else(|| {
                let env_name = format!("{client}_api_key").to_ascii_uppercase();
                std::env::var(&env_name).ok()
            }),
    ) {
        match abortable_run_with_spinner(
            fetch_models(api_base, api_key.as_deref()),
            "Fetching models",
            create_abort_signal(),
        )
        .await
        {
            Ok(fetched_models) => {
                model_names = MultiSelect::new("LLMs to include (required):", fetched_models)
                    .with_validator(|list: &[ListOption<&String>]| {
                        if list.is_empty() {
                            Ok(Validation::Invalid(
                                "At least one item must be selected".into(),
                            ))
                        } else {
                            Ok(Validation::Valid)
                        }
                    })
                    .prompt()?;
            }
            Err(err) => {
                eprintln!("✗ Fetch models failed: {err}");
            }
        }
    }
    if model_names.is_empty() {
        model_names = prompt_input_string(
            "LLMs to add",
            true,
            Some("Separated by commas, e.g. llama3.3,qwen2.5"),
        )?
        .split(',')
        .filter_map(|v| {
            let v = v.trim();
            if v.is_empty() {
                None
            } else {
                Some(v.to_string())
            }
        })
        .collect::<Vec<_>>();
    }
    if model_names.is_empty() {
        bail!("No models");
    }
    let models: Vec<Value> = model_names
        .iter()
        .map(|v| {
            let l = v.to_lowercase();
            if l.contains("rank") {
                json!({
                    "name": v,
                    "type": "reranker",
                })
            } else if let Ok(true) = EMBEDDING_MODEL_RE.is_match(&l) {
                json!({
                    "name": v,
                    "type": "embedding",
                    "default_chunk_size": 1000,
                    "max_batch_size": 100
                })
            } else if v.contains("vision") {
                json!({
                    "name": v,
                    "supports_vision": true
                })
            } else {
                json!({
                    "name": v,
                })
            }
        })
        .collect();
    client_config["models"] = models.into();
    let model_name = select_model(model_names)?;
    Ok(format!("{client}:{model_name}"))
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

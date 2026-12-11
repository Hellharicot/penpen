//! Interactive creation of `config.yaml` when none exists: which provider, its
//! settings, and the default model.
use crate::client::{
    OPENAI_COMPATIBLE, SetupPrompt, compatible_api_base, known_chat_models, list_client_types,
    setup_prompts,
};
use crate::config::env::dynamic_model_from_env;
use crate::config::file::CLIENTS_FIELD;
use crate::config::{ensure_parent_exists, paths};
use crate::utils::{
    IS_STDOUT_TERMINAL, abortable_run_with_spinner, create_abort_signal, fetch_models,
};

use anyhow::{Context, Result, bail};
use fancy_regex::Regex;
use inquire::list_option::ListOption;
use inquire::validator::Validation;
use inquire::{Confirm, CustomUserError, MultiSelect, Select, Text, required};
use serde_json::{Value, json};

use std::path::Path;
use std::process;
use std::sync::LazyLock;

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

static EMBEDDING_MODEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((^|/)(bge-|e5-|uae-|gte-|text-)|embed|multilingual|minilm)").unwrap()
});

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

/// Adds the models to the config unless PenPen already knows them, and returns the
/// default one.
async fn set_client_models_config(client_config: &mut Value, client: &str) -> Result<String> {
    if let Some(model_names) = known_chat_models(client) {
        let model_name = select_model(model_names)?;
        return Ok(format!("{client}:{model_name}"));
    }
    let mut model_names = fetch_model_names(client_config, client).await?;
    if model_names.is_empty() {
        model_names = ask_model_names()?;
    }
    if model_names.is_empty() {
        bail!("No models");
    }
    client_config["models"] = model_names.iter().map(|v| guess_model(v)).collect();
    let model_name = select_model(model_names)?;
    Ok(format!("{client}:{model_name}"))
}

/// Lets the user pick among the models the server lists. Empty when it cannot tell.
async fn fetch_model_names(client_config: &Value, client: &str) -> Result<Vec<String>> {
    let Some(api_base) = client_config["api_base"].as_str() else {
        return Ok(vec![]);
    };
    if client_config["type"] != OPENAI_COMPATIBLE {
        return Ok(vec![]);
    }
    let api_key = client_config["api_key"]
        .as_str()
        .map(|v| v.to_string())
        .or_else(|| std::env::var(format!("{client}_api_key").to_ascii_uppercase()).ok());

    let fetched = abortable_run_with_spinner(
        fetch_models(api_base, api_key.as_deref()),
        "Fetching models",
        create_abort_signal(),
    )
    .await;
    match fetched {
        Ok(models) => Ok(MultiSelect::new("LLMs to include (required):", models)
            .with_validator(require_selection)
            .prompt()?),
        Err(err) => {
            eprintln!("✗ Fetch models failed: {err}");
            Ok(vec![])
        }
    }
}

fn require_selection(list: &[ListOption<&String>]) -> Result<Validation, CustomUserError> {
    Ok(match list.is_empty() {
        true => Validation::Invalid("At least one item must be selected".into()),
        false => Validation::Valid,
    })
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

/// What the name of a model tells about it.
fn guess_model(name: &str) -> Value {
    let lowercase = name.to_lowercase();
    if lowercase.contains("rank") {
        return json!({ "name": name, "type": "reranker" });
    }
    if EMBEDDING_MODEL_RE.is_match(&lowercase).unwrap_or_default() {
        return json!({
            "name": name,
            "type": "embedding",
            "default_chunk_size": 1000,
            "max_batch_size": 100
        });
    }
    if name.contains("vision") {
        return json!({ "name": name, "supports_vision": true });
    }
    json!({ "name": name })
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

#[cfg(test)]
mod tests {
    use super::guess_model;

    #[test]
    fn model_properties_are_guessed_from_the_name() {
        assert_eq!(guess_model("BGE-Reranker")["type"], "reranker");
        assert_eq!(guess_model("nomic-embed-text")["type"], "embedding");
        assert_eq!(guess_model("llama3.2-vision")["supports_vision"], true);
        assert_eq!(
            guess_model("llama3.3"),
            serde_json::json!({"name": "llama3.3"})
        );
    }
}

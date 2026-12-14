//! The first start, without any client: finds or asks for a provider, then its models.
use crate::client::API_KEY;
use crate::client::{list_client_types, list_models, providers_with_key, setup_prompts};
use crate::config::env::save_env_variable;
use crate::config::file::load_settings;
use crate::config::providers::ProviderEntry;
use crate::config::{ensure_parent_exists, paths};
use crate::model_picker::{Candidate, activate_models, choose_models};
use crate::utils::IS_STDOUT_TERMINAL;
use crate::utils::icons::OK;

use anyhow::{Context, Result, bail};
use inquire::{Password, PasswordDisplayMode, Select, Text, required};

pub async fn ensure_clients() -> Result<()> {
    if !*IS_STDOUT_TERMINAL {
        return Ok(());
    }
    // Also refuses a config made for an older PenPen, before asking anything.
    let (settings, _) = load_settings(false)?;
    if !settings.providers.read().clients.is_empty() {
        return Ok(());
    }
    println!("Welcome to PenPen. First, choose your models.\n");
    if providers_with_key().is_empty() {
        let candidate = Candidate {
            entry: ask_client()?,
            is_listed: false,
        };
        activate_models(vec![candidate]).await?;
    } else {
        choose_models().await?;
    }
    choose_chat_model()
}

fn ask_client() -> Result<ProviderEntry> {
    let kind = Select::new("API provider:", list_client_types())
        .with_help_message("For another server with OpenAI's API, see clients.example.yaml")
        .prompt()?;
    let mut entry = ProviderEntry::named(kind);
    let prompts = setup_prompts(kind).iter();
    for prompt in prompts.filter(|v| v.key != API_KEY) {
        let value = ask(prompt.label, prompt.help)?;
        entry.settings.insert(prompt.key.into(), value.into());
    }
    let variable = entry.env_name(API_KEY);
    let key = Password::new("API key:")
        .with_display_mode(PasswordDisplayMode::Masked)
        .without_confirmation()
        .with_help_message(&format!(
            "Saved as {variable} in '{}'. Leave empty if there is none",
            paths::env_file().display()
        ))
        .prompt()?;
    if !key.trim().is_empty() {
        save_env_variable(&variable, key.trim())?;
    }
    Ok(entry)
}

fn ask(label: &str, help: Option<&str>) -> Result<String> {
    let label = format!("{label}:");
    let mut text = Text::new(&label).with_validator(required!("This field is required"));
    if let Some(help) = help {
        text = text.with_help_message(help);
    }
    Ok(text.prompt()?)
}

/// Writes it in a new `config.yaml`. One that exists already is for the user to change.
fn choose_chat_model() -> Result<()> {
    let (settings, _) = load_settings(false)?;
    let models = list_models(&settings.providers.read());
    let active: Vec<_> = models
        .iter()
        .filter(|v| v.is_active())
        .map(|v| v.id())
        .collect();
    if active.is_empty() {
        bail!("No active model to chat with: run `penpen --sync-models`");
    }
    let path = paths::config_file();
    if path.exists() {
        return Ok(());
    }
    let model = Select::new("Which one to chat with, by default?", active).prompt()?;
    ensure_parent_exists(&path)?;
    let config = format!(
        "# All the settings: https://github.com/hellharicot/penpen/blob/main/config.example.yaml\n\
         models:\n  chat: {}",
        serde_yaml_ng::to_string(&model)?
    );
    std::fs::write(&path, config)
        .with_context(|| format!("Failed to write '{}'", path.display()))?;
    println!("{OK} Saved '{}'.\n", path.display());
    Ok(())
}

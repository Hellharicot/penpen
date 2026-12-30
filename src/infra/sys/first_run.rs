//! The first start, without any client: finds or asks for a provider, then its models.
use super::model_picker::{Candidate, activate_models, choose_models};
use crate::base::{IS_STDOUT_TERMINAL, ensure_parent_exists};
use crate::domain::config::providers::ProviderEntry;
use crate::domain::config::store::ConfigPart;
use crate::domain::ui_port::{self as ui, say, show};
use crate::infra::client::{
    API_KEY, list_client_types, list_models, providers_with_key, setup_prompts,
};
use crate::infra::storage::env::save_env_variable;
use crate::infra::storage::file::load_settings;
use crate::infra::storage::paths;

use anyhow::{Context, Result, bail};

pub async fn ensure_clients() -> Result<()> {
    if !*IS_STDOUT_TERMINAL {
        return Ok(());
    }
    // Also refuses a config made for an older PenPen, before asking anything.
    let (settings, _) = load_settings()?;
    if !settings.providers.read().clients.is_empty() {
        return Ok(());
    }
    show!("Welcome to PenPen. First, choose your models.\n");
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
    say!(
        Dim,
        "For another server with OpenAI's API, see config/clients.toml in PenPen's repository"
    );
    let kinds = list_client_types();
    let options: Vec<String> = kinds.iter().map(|v| v.to_string()).collect();
    let Some(index) = ui::choose("API provider:", &options) else {
        bail!("No provider chosen");
    };
    let kind = kinds[index];
    let mut entry = ProviderEntry::named(kind);
    let prompts = setup_prompts(kind).iter();
    for prompt in prompts.filter(|v| v.key != API_KEY) {
        let value = ask(prompt.label, prompt.help)?;
        entry.settings.insert(prompt.key.into(), value.into());
    }
    let variable = entry.env_name(API_KEY);
    let help = format!(
        "Saved as {variable} in '{}'. Leave empty if there is none",
        paths::env_file().display()
    );
    let key = ui::secret("API key:", &help).unwrap_or_default();
    if !key.trim().is_empty() {
        save_env_variable(&variable, key.trim())?;
    }
    Ok(entry)
}

/// Required: cancelling stops the setup.
fn ask(label: &str, help: Option<&str>) -> Result<String> {
    if let Some(help) = help {
        say!(Dim, "{help}");
    }
    let answer = ui::edit_text(&format!("{label}:"), "");
    answer.with_context(|| format!("`{label}` is required"))
}

/// Writes it in a new `config.toml`. One that exists already is for the user to change.
fn choose_chat_model() -> Result<()> {
    let (settings, _) = load_settings()?;
    let models = list_models(&settings.providers.read());
    let active: Vec<_> = models
        .iter()
        .filter(|v| v.is_active())
        .map(|v| v.id())
        .collect();
    if active.is_empty() {
        bail!("No active model to chat with: run `penpen --sync-models`");
    }
    let path = paths::part_file(ConfigPart::Config);
    if path.exists() {
        return Ok(());
    }
    let Some(index) = ui::choose("Which one to chat with, by default?", &active) else {
        bail!("No model chosen");
    };
    let model = active[index].clone();
    ensure_parent_exists(&path)?;
    let config = format!(
        "# All the settings: https://github.com/hellharicot/penpen/tree/main/config\n\n\
         [models]\nchat = {}\n",
        toml_edit::Value::from(model)
    );
    std::fs::write(&path, config)
        .with_context(|| format!("Failed to write '{}'", path.display()))?;
    say!(Done, "Saved '{}'.\n", path.display());
    Ok(())
}

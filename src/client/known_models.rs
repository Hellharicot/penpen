//! The models PenPen knows, per provider: the bundled `models.yaml`, or its synced
//! override.
use super::providers::{OPENAI_COMPATIBLE, find_provider};
use crate::client::{Model, ModelType};
use crate::config::providers::{ModelData, ProviderEntry};
use crate::config::settings::ProviderSettings;
use crate::config::{ensure_parent_exists, paths};
use crate::utils::{AbortSignal, abortable_run_with_spinner, fetch};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use std::env;
use std::fs::read_to_string;
use std::sync::{LazyLock, OnceLock};

const MODELS_YAML: &str = include_str!("../../models.yaml");

pub static ALL_PROVIDER_MODELS: LazyLock<Vec<ProviderModels>> = LazyLock::new(|| {
    load_models_override()
        .ok()
        .unwrap_or_else(|| serde_yaml_ng::from_str(MODELS_YAML).unwrap())
});

static CLIENT_NAMES: OnceLock<Vec<String>> = OnceLock::new();
static MODELS: OnceLock<Vec<Model>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderModels {
    pub provider: String,
    pub models: Vec<ModelData>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsOverride {
    pub version: String,
    pub list: Vec<ProviderModels>,
}

pub async fn sync_models(url: &str, abort_signal: AbortSignal) -> Result<()> {
    let content = abortable_run_with_spinner(fetch(url), "Fetching models.yaml", abort_signal)
        .await
        .with_context(|| format!("Failed to fetch '{url}'"))?;
    println!("✓ Fetched '{url}'");
    let list = serde_yaml_ng::from_str::<Vec<ProviderModels>>(&content)
        .with_context(|| "Failed to parse models.yaml")?;
    reject_patches(&list)?;
    let models_override = ModelsOverride {
        version: env!("CARGO_PKG_VERSION").to_string(),
        list,
    };
    let models_override_data =
        serde_yaml_ng::to_string(&models_override).with_context(|| "Failed to serde {}")?;

    let model_override_path = paths::models_override_file();
    ensure_parent_exists(&model_override_path)?;
    std::fs::write(&model_override_path, models_override_data)
        .with_context(|| format!("Failed to write to '{}'", model_override_path.display()))?;
    println!("✓ Updated '{}'", model_override_path.display());
    Ok(())
}

pub fn load_models_override() -> Result<Vec<ProviderModels>> {
    let model_override_path = paths::models_override_file();
    let err = || {
        format!(
            "Failed to load models at '{}'",
            model_override_path.display()
        )
    };
    let content = read_to_string(&model_override_path).with_context(err)?;
    let models_override: ModelsOverride = serde_yaml_ng::from_str(&content).with_context(err)?;
    if models_override.version != env!("CARGO_PKG_VERSION") {
        bail!("Incompatible version")
    }
    reject_patches(&models_override.list)?;
    Ok(models_override.list)
}

fn reject_patches(list: &[ProviderModels]) -> Result<()> {
    if list.iter().flat_map(|v| &v.models).any(|v| v.has_patch()) {
        bail!("These models use `patch`, which this version no longer supports")
    }
    Ok(())
}

/// The names of a provider's chat models, when PenPen knows them.
pub fn known_chat_models(provider: &str) -> Option<Vec<String>> {
    let known = ALL_PROVIDER_MODELS
        .iter()
        .find(|v| v.provider == provider)?;
    let chat_models = known.models.iter().filter(|v| v.model_type == "chat");
    Some(chat_models.map(|v| v.name.clone()).collect())
}

/// The names of the configured clients. Computed once per process.
pub fn list_client_names(config: &ProviderSettings) -> &'static [String] {
    CLIENT_NAMES.get_or_init(|| known_clients(config).map(|v| v.name().into()).collect())
}

/// The models of the configured clients. Computed once per process.
pub fn list_all_models(config: &ProviderSettings) -> Vec<&'static Model> {
    let models = MODELS.get_or_init(|| known_clients(config).flat_map(client_models).collect());
    models.iter().collect()
}

pub fn list_models(config: &ProviderSettings, model_type: ModelType) -> Vec<&'static Model> {
    let mut models = list_all_models(config);
    models.retain(|v| v.model_type() == model_type);
    models
}

fn known_clients(config: &ProviderSettings) -> impl Iterator<Item = &ProviderEntry> {
    let clients = config.clients.iter();
    clients.filter(|v| find_provider(&v.kind).is_some())
}

/// The models the user listed for a client, or else the known ones of its provider.
fn client_models(entry: &ProviderEntry) -> Vec<Model> {
    if !entry.models.is_empty() {
        return Model::from_config(entry.name(), &entry.models);
    }
    let known = ALL_PROVIDER_MODELS.iter().find(|v| {
        v.provider == entry.kind
            || (entry.kind == OPENAI_COMPATIBLE && entry.name().starts_with(&v.provider))
    });
    known.map_or_else(Vec::new, |v| Model::from_config(entry.name(), &v.models))
}

#[cfg(test)]
mod tests {
    use super::{MODELS_YAML, ProviderModels, reject_patches};

    #[test]
    fn bundled_models_are_valid() {
        let list: Vec<ProviderModels> = serde_yaml_ng::from_str(MODELS_YAML).unwrap();
        reject_patches(&list).unwrap();
    }
}

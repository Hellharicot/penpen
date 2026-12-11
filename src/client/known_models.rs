//! The models PenPen knows, per provider: the bundled `models.yaml`, or its synced
//! override.
use super::providers::find_provider;
use crate::client::{Model, ModelType};
use crate::config::providers::{ModelData, ProviderEntry};
use crate::config::settings::ProviderSettings;
use crate::config::{ensure_parent_exists, paths};
use crate::utils::fetch;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use std::env;
use std::fs::read_to_string;
use std::path::PathBuf;
use std::sync::LazyLock;

const MODELS_YAML: &str = include_str!("../../models.yaml");

pub static ALL_PROVIDER_MODELS: LazyLock<Vec<ProviderModels>> = LazyLock::new(|| {
    load_models_override()
        .ok()
        .unwrap_or_else(|| serde_yaml_ng::from_str(MODELS_YAML).unwrap())
});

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

/// Replaces the bundled model list by the one at `url`. Returns the file written.
pub async fn sync_models(url: &str) -> Result<PathBuf> {
    let content = fetch(url)
        .await
        .with_context(|| format!("Failed to fetch '{url}'"))?;
    let list = serde_yaml_ng::from_str::<Vec<ProviderModels>>(&content)
        .with_context(|| "Failed to parse models.yaml")?;
    reject_patches(&list).with_context(|| {
        format!(
            "The model list at '{url}' is made for an older PenPen, nothing was changed. \
             Keep the bundled list, or set `sync_models_url` to a list made for this version"
        )
    })?;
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
    Ok(model_override_path)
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

/// The models of the configured clients.
pub fn list_all_models(config: &ProviderSettings) -> Vec<Model> {
    known_clients(config).flat_map(client_models).collect()
}

pub fn list_models(config: &ProviderSettings, model_type: ModelType) -> Vec<Model> {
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
    // A client of a provider with aliases, such as `openai-compatible`, gets the
    // models of the alias its name starts with: `deepseek` or `groq-fast`.
    let aliases = find_provider(&entry.kind).map_or_else(Vec::new, |v| v.aliases());
    let known = ALL_PROVIDER_MODELS.iter().find(|v| {
        let is_alias = aliases.contains(&v.provider.as_str());
        v.provider == entry.kind || (is_alias && entry.name().starts_with(&v.provider))
    });
    known.map_or_else(Vec::new, |v| Model::from_config(entry.name(), &v.models))
}

impl Model {
    /// The model with this id, `client:name`, or the first of its type for `client`.
    /// A configured client accepts unknown names for the types that allow it.
    pub fn retrieve_model(
        config: &ProviderSettings,
        model_id: &str,
        model_type: ModelType,
    ) -> Result<Self> {
        let models = list_all_models(config);
        let (client_name, model_name) = model_id.split_once(':').unwrap_or((model_id, ""));

        if model_name.is_empty() {
            let first = models
                .into_iter()
                .find(|v| v.client_name() == client_name && v.model_type() == model_type);
            return first.ok_or_else(|| anyhow!("Unknown {model_type} model '{model_id}'"));
        }

        if let Some(model) = models.into_iter().find(|v| v.id() == model_id) {
            if model.model_type() != model_type {
                bail!("Model '{model_id}' is not a {model_type} model")
            }
            return Ok(model);
        }

        let is_known_client = known_clients(config).any(|v| v.name() == client_name);
        if !is_known_client || !model_type.can_create_from_name() {
            bail!("Unknown {model_type} model '{model_id}'")
        }
        let mut model = Self::new(client_name, model_name);
        model.data_mut().model_type = model_type.to_string();
        Ok(model)
    }
}

#[cfg(test)]
mod tests {
    use super::{MODELS_YAML, ProviderModels, client_models, reject_patches};
    use crate::config::providers::ProviderEntry;

    use serde_json::json;

    #[test]
    fn bundled_models_are_valid() {
        let list: Vec<ProviderModels> = serde_yaml_ng::from_str(MODELS_YAML).unwrap();
        reject_patches(&list).unwrap();
    }

    #[test]
    fn clients_get_the_known_models_of_their_provider_or_alias() {
        let names = |entry: serde_json::Value| {
            let entry: ProviderEntry = serde_json::from_value(entry).unwrap();
            let models = client_models(&entry);
            models
                .iter()
                .map(|v| v.name().to_string())
                .collect::<Vec<_>>()
        };
        let claude = names(json!({"type": "claude"}));
        let deepseek = names(json!({"type": "deepseek"}));
        assert!(!claude.is_empty() && !deepseek.is_empty());
        let compatible = |name: &str| names(json!({"type": "openai-compatible", "name": name}));
        assert_eq!(compatible("deepseek-mine"), deepseek);
        assert!(compatible("my-server").is_empty());
        // Aliases belong to `openai-compatible`: the type decides for the others.
        assert_eq!(names(json!({"type": "claude", "name": "deepseek"})), claude);
    }
}

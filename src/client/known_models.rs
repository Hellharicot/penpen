//! The models each client can use: those of its API once synced, those the user lists,
//! and the bundled `models.yaml`, which knows what APIs do not tell, such as prices.
use super::providers::find_provider;
use super::synced_models::synced_models;
use crate::client::{Model, ModelType};
use crate::config::providers::{ModelData, ProviderEntry};
use crate::config::settings::ProviderSettings;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;

use std::sync::LazyLock;

const MODELS_YAML: &str = include_str!("../../models.yaml");

pub static ALL_PROVIDER_MODELS: LazyLock<Vec<ProviderModels>> =
    LazyLock::new(|| serde_yaml_ng::from_str(MODELS_YAML).unwrap());

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderModels {
    pub provider: String,
    pub models: Vec<ModelData>,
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

fn client_models(entry: &ProviderEntry) -> Vec<Model> {
    let synced = synced_models(entry.name());
    let models = combine(&entry.models, synced, known_models(entry));
    Model::from_config(entry.name(), &models)
}

/// The bundled models of a client's provider.
fn known_models(entry: &ProviderEntry) -> &'static [ModelData] {
    // A client of a provider with aliases, such as `openai-compatible`, gets the
    // models of the alias its name starts with: `deepseek` or `groq-fast`.
    let aliases = find_provider(&entry.kind).map_or_else(Vec::new, |v| v.aliases());
    let known = ALL_PROVIDER_MODELS.iter().find(|v| {
        let is_alias = aliases.contains(&v.provider.as_str());
        v.provider == entry.kind || (is_alias && entry.name().starts_with(&v.provider))
    });
    known.map_or(&[], |v| &v.models)
}

/// Until the models are synced: those of the user, or else the bundled ones. Then, those
/// of the user, followed by all the others of the API.
fn combine(
    configured: &[ModelData],
    synced: Option<&[ModelData]>,
    known: &[ModelData],
) -> Vec<ModelData> {
    let Some(synced) = synced else {
        let models = if configured.is_empty() {
            known
        } else {
            configured
        };
        return models.to_vec();
    };
    let find = |list: &[ModelData], name: &str| list.iter().find(|v| v.name == name).cloned();
    let mut models = configured.to_vec();
    for model in &mut models {
        let name = model.real_name.as_ref().unwrap_or(&model.name).clone();
        for list in [synced, known] {
            if let Some(other) = find(list, &name) {
                model.fill_facts(&other);
            }
        }
    }
    let is_new = |models: &[ModelData], name: &str| !models.iter().any(|v| v.name == name);
    for model in synced {
        if !is_new(&models, &model.name) {
            continue;
        }
        let mut model = model.clone();
        if let Some(mut known) = find(known, &model.name) {
            // How to talk to the model is only bundled, its facts are fresher here.
            model.fill_facts(&known);
            known.copy_facts(&model);
            model = known;
        }
        models.push(model);
    }
    // Bundled variants, such as `:thinking`, of models that still exist.
    for variant in known {
        let exists = |name: &String| synced.iter().any(|v| v.name == *name);
        if variant.real_name.as_ref().is_some_and(exists) && is_new(&models, &variant.name) {
            models.push(variant.clone());
        }
    }
    models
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
    use super::{ALL_PROVIDER_MODELS, client_models, combine};
    use crate::config::providers::{ModelData, ProviderEntry};

    use serde_json::json;

    #[test]
    fn bundled_models_are_valid() {
        let mut models = ALL_PROVIDER_MODELS.iter().flat_map(|v| &v.models);
        assert!(models.all(|v| !v.has_patch()));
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

    #[test]
    fn synced_models_complete_those_of_the_user() {
        let models =
            |list: serde_json::Value| -> Vec<ModelData> { serde_json::from_value(list).unwrap() };
        let configured = models(json!([{"name": "mine", "max_input_tokens": 5}]));
        let synced = models(json!([
            {"name": "mine", "max_input_tokens": 100, "supports_vision": true},
            {"name": "new", "max_input_tokens": 200},
            {"name": "priced", "max_input_tokens": 300},
        ]));
        let known = models(json!([
            {"name": "mine", "input_price": 1.0},
            {"name": "priced", "max_input_tokens": 1, "input_price": 2.0, "no_stream": true},
            {"name": "priced:thinking", "real_name": "priced"},
            {"name": "retired"},
            {"name": "retired:thinking", "real_name": "retired"},
        ]));
        let combined = combine(&configured, Some(&synced), &known);
        assert_eq!(
            json!(combined),
            json!([
                {
                    "name": "mine", "type": "chat", "max_input_tokens": 5, "input_price": 1.0,
                    "supports_vision": true,
                },
                {"name": "new", "type": "chat", "max_input_tokens": 200},
                {
                    "name": "priced", "type": "chat", "max_input_tokens": 300, "input_price": 2.0,
                    "no_stream": true,
                },
                {"name": "priced:thinking", "type": "chat", "real_name": "priced"},
            ])
        );
        assert_eq!(json!(combine(&configured, None, &known)), json!(configured));
        assert_eq!(json!(combine(&[], None, &known)), json!(known));
    }
}

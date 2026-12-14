//! The models of the clients: the active ones, which the user lists, then the others that
//! are available. What the user leaves out about a model comes from its API, then from the
//! bundled `models.yaml`, which knows what APIs do not tell, such as prices.
use super::available_models::available_models;
use super::providers::{find_provider, guess_model};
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

/// Of all the clients, the active ones first.
pub fn list_all_models(config: &ProviderSettings) -> Vec<Model> {
    let mut models: Vec<_> = config.clients.iter().flat_map(client_models).collect();
    models.sort_by_key(|v| !v.is_active());
    models
}

pub fn list_models(config: &ProviderSettings, model_type: ModelType) -> Vec<Model> {
    let mut models = list_all_models(config);
    models.retain(|v| v.model_type() == model_type);
    models
}

/// A client of an unknown provider could never answer.
pub fn check_clients(config: &ProviderSettings) -> Result<()> {
    for entry in &config.clients {
        if find_provider(&entry.kind).is_none() {
            bail!(
                "Unknown provider '{}' in clients.yaml. For a server with the API of OpenAI, add \
                 `type: openai-compatible` and its `api_base` to '{}'",
                entry.kind,
                entry.name()
            );
        }
    }
    Ok(())
}

/// The models an API just listed, with the bundled variants of the provider.
pub fn list_available_models(entry: &ProviderEntry, listed: &[ModelData]) -> Vec<ModelData> {
    combine(&[], Some(listed), known_models(entry))
}

fn client_models(entry: &ProviderEntry) -> Vec<Model> {
    let available = available_models(entry.name());
    let models = combine(&entry.models, available, known_models(entry));
    let mut models = Model::from_config(entry.name(), &models);
    for model in models.iter_mut().take(entry.models.len()) {
        model.activate();
    }
    models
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

/// The models of the user, then the others: those of the API, or the bundled ones until
/// it is asked.
fn combine(
    configured: &[ModelData],
    available: Option<&[ModelData]>,
    known: &[ModelData],
) -> Vec<ModelData> {
    let find = |list: &[ModelData], name: &str| list.iter().find(|v| v.name == name).cloned();
    let mut models = configured.to_vec();
    for model in &mut models {
        let name = model.real_name.as_ref().unwrap_or(&model.name).clone();
        for list in [available.unwrap_or_default(), known] {
            if let Some(other) = find(list, &name) {
                model.fill_facts(&other);
            }
        }
        if model.model_type.is_empty() {
            let guessed = guess_model(&name).unwrap_or_else(|| ModelData::new(&name));
            model.fill_facts(&guessed);
        }
    }
    let is_new = |models: &[ModelData], name: &str| !models.iter().any(|v| v.name == name);
    let Some(available) = available else {
        for model in known {
            if is_new(&models, &model.name) {
                models.push(model.clone());
            }
        }
        return models;
    };
    for model in available {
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
        let exists = |name: &String| available.iter().any(|v| v.name == *name);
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

        let is_known_client = config.clients.iter().any(|v| v.name() == client_name);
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
    use super::{ALL_PROVIDER_MODELS, check_clients, client_models, combine, list_all_models};
    use crate::client::ModelType;
    use crate::config::providers::{ModelData, ProviderEntry};
    use crate::config::settings::ProviderSettings;

    use serde_json::json;

    #[test]
    fn bundled_models_are_valid() {
        assert!(!ALL_PROVIDER_MODELS.is_empty());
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
    fn available_models_complete_those_of_the_user() {
        let models =
            |list: serde_json::Value| -> Vec<ModelData> { serde_json::from_value(list).unwrap() };
        let configured = models(json!([{"name": "mine", "max_input_tokens": 5}]));
        let available = models(json!([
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
        let combined = combine(&configured, Some(&available), &known);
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
        let names = |models: Vec<ModelData>| -> Vec<String> {
            models.into_iter().map(|v| v.name).collect()
        };
        assert_eq!(
            names(combine(&configured, None, &known)),
            [
                "mine",
                "priced",
                "priced:thinking",
                "retired",
                "retired:thinking"
            ]
        );
        assert_eq!(json!(combine(&[], None, &known)), json!(known));
    }

    #[test]
    fn listed_models_are_active_and_come_first() {
        let settings: Vec<ProviderEntry> = serde_json::from_value(json!([
            {"type": "claude"},
            {"type": "mistral", "models": [
                {"name": "mistral-small-latest", "type": ""},
                {"name": "some-embed", "type": ""},
            ]},
        ]))
        .unwrap();
        let settings = ProviderSettings {
            clients: settings,
            user_agent: None,
        };
        let models = list_all_models(&settings);
        let active: Vec<_> = models.iter().filter(|v| v.is_active()).collect();
        assert_eq!(active.len(), 2);
        assert!(models[0].is_active() && models[1].is_active() && models.len() > 2);
        assert_eq!(active[0].id(), "mistral:mistral-small-latest");
        assert!(active[0].data().input_price.is_some(), "completed");
        assert_eq!(active[1].model_type(), ModelType::Embedding);
        check_clients(&settings).unwrap();

        let settings = ProviderSettings {
            clients: vec![ProviderEntry::named("my-server")],
            user_agent: None,
        };
        let error = check_clients(&settings).unwrap_err().to_string();
        assert!(error.contains("my-server"), "{error}");
    }

    #[test]
    fn an_output_limit_is_not_added_to_a_shared_context() {
        let models =
            |list: serde_json::Value| -> Vec<ModelData> { serde_json::from_value(list).unwrap() };
        let available = models(json!([
            {"name": "shared", "max_input_tokens": 100, "shares_context": true},
            {"name": "both", "max_input_tokens": 100, "shares_context": true, "max_output_tokens": 9},
            {"name": "apart", "max_input_tokens": 100},
        ]));
        let known = models(json!([
            {"name": "shared", "max_output_tokens": 5},
            {"name": "both", "max_output_tokens": 5},
            {"name": "apart", "max_output_tokens": 5},
        ]));
        let configured = models(json!([{"name": "shared"}, {"name": "both"}, {"name": "apart"}]));
        for configured in [&configured[..], &[]] {
            let combined = combine(configured, Some(&available), &known);
            let limits = combined
                .iter()
                .map(|v| (v.shares_context, v.max_output_tokens));
            let expected = [(true, None), (true, Some(9)), (false, Some(5))];
            assert!(limits.eq(expected), "{combined:?}");
        }
    }
}

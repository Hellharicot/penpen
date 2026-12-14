//! Mistral's list of models. An alias, such as `mistral-large-latest`, is a model too.
use crate::client::providers::models_api::{ModelsApi, embedding_model, read_items};
use crate::config::providers::ModelData;

use serde::Deserialize;
use serde_json::Value;

pub const MODELS: ModelsApi = ModelsApi {
    path: "/models",
    read: read_models,
};

#[derive(Deserialize)]
struct Item {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    max_context_length: Option<usize>,
    capabilities: Capabilities,
    #[serde(default)]
    archived: bool,
}

#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Capabilities {
    completion_chat: bool,
    embedding: bool,
    function_calling: bool,
    vision: bool,
}

fn read_models(reply: &Value) -> Vec<ModelData> {
    let mut models = vec![];
    for item in read_items::<Item>(&reply["data"]) {
        let Capabilities {
            completion_chat,
            embedding,
            function_calling,
            vision,
        } = item.capabilities;
        if item.archived || !(completion_chat || embedding) {
            continue;
        }
        for name in [&item.id].into_iter().chain(&item.aliases) {
            let mut model = match completion_chat {
                true => ModelData::new(name),
                false => embedding_model(name, item.max_context_length),
            };
            // Its only limit: there is none for the output.
            model.max_input_tokens = item.max_context_length;
            model.shares_context = completion_chat && item.max_context_length.is_some();
            model.supports_function_calling = function_calling;
            model.supports_vision = vision;
            models.push(model);
        }
    }
    models
}

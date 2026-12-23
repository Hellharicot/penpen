//! Mistral's list of models. An alias, such as `mistral-large-latest`, is a model too.
use crate::domain::config::providers::ModelData;
use crate::infra::client::providers::models_api::{ModelsApi, read_items};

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
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent Mistral API model capability flags"
)]
#[derive(Default)]
struct Capabilities {
    completion_chat: bool,
    function_calling: bool,
    vision: bool,
    reasoning: bool,
}

fn read_models(reply: &Value) -> Vec<ModelData> {
    let mut models = vec![];
    for item in read_items::<Item>(&reply["data"]) {
        let Capabilities {
            completion_chat,
            function_calling,
            vision,
            reasoning,
        } = item.capabilities;
        if item.archived || !completion_chat {
            continue;
        }
        for name in [&item.id].into_iter().chain(&item.aliases) {
            let mut model = ModelData::new(name);
            // Its only limit: there is none for the output.
            model.max_input_tokens = item.max_context_length;
            model.shares_context = item.max_context_length.is_some();
            model.supports_function_calling = function_calling;
            model.supports_vision = vision;
            model.supports_reasoning = reasoning;
            models.push(model);
        }
    }
    models
}

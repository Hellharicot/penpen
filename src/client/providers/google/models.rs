//! Gemini's list of models.
use crate::client::providers::models_api::{ModelsApi, embedding_model, read_items};
use crate::config::providers::ModelData;

use serde::Deserialize;
use serde_json::Value;

pub const MODELS: ModelsApi = ModelsApi {
    path: "/models?pageSize=1000",
    read: read_models,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    name: String,
    input_token_limit: Option<usize>,
    output_token_limit: Option<isize>,
    #[serde(default)]
    supported_generation_methods: Vec<String>,
}

fn read_models(reply: &Value) -> Vec<ModelData> {
    let items = read_items::<Item>(&reply["models"]).into_iter();
    items.filter_map(read_model).collect()
}

fn read_model(item: Item) -> Option<ModelData> {
    let name = item.name.strip_prefix("models/").unwrap_or(&item.name);
    let can = |method: &str| {
        item.supported_generation_methods
            .iter()
            .any(|v| v == method)
    };
    if can("embedContent") {
        return Some(embedding_model(name, item.input_token_limit));
    }
    if !can("generateContent") {
        return None;
    }
    let mut model = ModelData::new(name);
    model.max_input_tokens = item.input_token_limit;
    model.max_output_tokens = item.output_token_limit;
    // The API does not tell: the models that answer with text all can.
    let is_text = name.starts_with("gemini-") && !name.contains("-tts") && !name.contains("-image");
    model.supports_vision = is_text;
    model.supports_function_calling = is_text;
    Some(model)
}

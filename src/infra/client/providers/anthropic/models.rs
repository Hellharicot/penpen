//! Anthropic's list of models.
use crate::domain::config::providers::ModelData;
use crate::infra::client::providers::models_api::{ModelsApi, read_items};

use serde::Deserialize;
use serde_json::Value;

pub const MODELS: ModelsApi = ModelsApi {
    path: "/models?limit=1000",
    read: read_models,
};

#[derive(Deserialize)]
struct Item {
    id: String,
    max_input_tokens: Option<usize>,
    max_tokens: Option<isize>,
    #[serde(default)]
    capabilities: Value,
}

fn read_models(reply: &Value) -> Vec<ModelData> {
    let items = read_items::<Item>(&reply["data"]).into_iter();
    let models = items.map(|item| {
        let mut model = ModelData::new(&item.id);
        model.max_input_tokens = item.max_input_tokens.filter(|v| *v > 0);
        model.max_output_tokens = item.max_tokens.filter(|v| *v > 0);
        model.supports_function_calling = true;
        let vision = &item.capabilities["image_input"]["supported"];
        model.supports_vision = vision.as_bool().unwrap_or(true);
        // By itself, not up to a number of tokens that it is given.
        let adaptive = &item.capabilities["thinking"]["types"]["adaptive"]["supported"];
        model.supports_reasoning = adaptive.as_bool().unwrap_or(false);
        model
    });
    models.collect()
}

//! Anthropic's list of models.
use crate::client::providers::models_api::{ModelsApi, read_items};
use crate::config::providers::ModelData;

use serde::Deserialize;
use serde_json::Value;

/// The API requires a limit on each request, so there must be one.
const DEFAULT_MAX_OUTPUT_TOKENS: isize = 8192;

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
        let max_tokens = item.max_tokens.filter(|v| *v > 0);
        model.max_output_tokens = Some(max_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS));
        model.require_max_tokens = true;
        model.supports_function_calling = true;
        let vision = &item.capabilities["image_input"]["supported"];
        model.supports_vision = vision.as_bool().unwrap_or(true);
        model
    });
    models.collect()
}

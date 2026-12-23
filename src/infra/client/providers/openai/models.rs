//! OpenAI's list of models. It only gives names: the rest is bundled, or given by the user.
use crate::domain::config::providers::ModelData;
use crate::infra::client::providers::models_api::{ModelsApi, guess_model, read_items};

use serde::Deserialize;
use serde_json::Value;

pub const MODELS: ModelsApi = ModelsApi {
    path: "/models",
    read: read_models,
};

#[derive(Deserialize)]
struct Item {
    id: String,
}

fn read_models(reply: &Value) -> Vec<ModelData> {
    let items = read_items::<Item>(&reply["data"]).into_iter();
    items.filter_map(|v| guess_model(&v.id)).collect()
}

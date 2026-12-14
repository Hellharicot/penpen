//! Mistral AI.

mod chat;
mod models;

pub use self::chat::MistralFormat;

use crate::client::providers::openai_dialect::OpenAiEmbeddings;
use crate::client::providers::provider::ApiKeyProvider;

pub const MISTRAL: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.mistral.ai/v1"),
    endpoints: &[("eu", "https://api.eu.mistral.ai/v1")],
    models: Some(&models::MODELS),
    embeddings: Some((&OpenAiEmbeddings, "/embeddings")),
    ..ApiKeyProvider::new("mistral", &MistralFormat)
};

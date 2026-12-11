//! Mistral AI.

mod chat;

pub use self::chat::MistralFormat;

use crate::client::providers::openai_dialect::OpenAiEmbeddings;
use crate::client::providers::provider::ApiKeyProvider;

pub const MISTRAL: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.mistral.ai/v1"),
    embeddings: Some((&OpenAiEmbeddings, "/embeddings")),
    ..ApiKeyProvider::new("mistral", &MistralFormat)
};

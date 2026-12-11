//! Cohere.

mod chat;
mod embeddings;

pub use self::chat::CohereFormat;
pub use self::embeddings::CohereEmbeddings;

use crate::client::providers::openai::CommonRerank;
use crate::client::providers::provider::ApiKeyProvider;

pub const COHERE: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.cohere.ai/v2"),
    chat_path: "/chat",
    embeddings: Some((&CohereEmbeddings, "/embed")),
    rerank: Some((&CommonRerank, "/rerank")),
    ..ApiKeyProvider::new("cohere", &CohereFormat)
};

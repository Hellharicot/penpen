//! Google: the Gemini API, and Vertex AI with the models of several vendors.

mod auth;
mod gemini;
mod vertexai;

pub use self::gemini::{GeminiEmbeddings, GeminiFormat};
pub use self::vertexai::VertexAi;

use crate::client::providers::provider::{ApiKeyProvider, Auth};

pub const GEMINI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
    auth: Auth::Header("x-goog-api-key"),
    chat_path: "/models/{model}:generateContent",
    stream_path: Some("/models/{model}:streamGenerateContent"),
    embeddings: Some((&GeminiEmbeddings, "/models/{model}:batchEmbedContents")),
    ..ApiKeyProvider::new("gemini", &GeminiFormat)
};

#[cfg(test)]
pub use self::auth::cache_token;

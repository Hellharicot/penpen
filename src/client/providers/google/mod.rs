//! Google's Gemini API.

mod gemini;
mod models;

pub use self::gemini::{GeminiEmbeddings, GeminiFormat};

use crate::client::providers::provider::{ApiKeyProvider, Auth};

pub const GEMINI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
    auth: Auth::Header("x-goog-api-key"),
    chat_path: "/models/{model}:generateContent",
    stream_path: Some("/models/{model}:streamGenerateContent"),
    models: Some(&models::MODELS),
    embeddings: Some((&GeminiEmbeddings, "/models/{model}:batchEmbedContents")),
    ..ApiKeyProvider::new("gemini", &GeminiFormat)
};

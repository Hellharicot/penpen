//! Google's Gemini API. Vertex AI, which also serves Gemini, is an aggregator.

mod gemini;

pub use self::gemini::{GeminiEmbeddings, GeminiFormat};

use crate::client::providers::provider::{ApiKeyProvider, Auth};

pub const GEMINI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
    auth: Auth::Header("x-goog-api-key"),
    chat_path: "/models/{model}:generateContent",
    stream_path: Some("/models/{model}:streamGenerateContent"),
    embeddings: Some((&GeminiEmbeddings, "/models/{model}:batchEmbedContents")),
    ..ApiKeyProvider::new("gemini", &GeminiFormat)
};

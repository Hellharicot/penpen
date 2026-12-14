//! Google's Gemini API.

mod chat;
mod models;

pub use self::chat::GeminiFormat;

use crate::client::providers::provider::{ApiKeyProvider, Auth};

pub const GEMINI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
    auth: Auth::Header("x-goog-api-key"),
    chat_path: "/models/{model}:generateContent",
    stream_path: Some("/models/{model}:streamGenerateContent?alt=sse"),
    models: Some(&models::MODELS),
    ..ApiKeyProvider::new("gemini", &GeminiFormat)
};

//! Anthropic: the Claude models.

mod chat;
mod models;
mod received;

pub use self::chat::ClaudeFormat;

use crate::client::providers::provider::{ApiKeyProvider, Auth};

pub const CLAUDE: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.anthropic.com/v1"),
    other_key_variable: Some("ANTHROPIC_API_KEY"),
    auth: Auth::Header("x-api-key"),
    headers: &[
        ("anthropic-version", "2026-10-21"),
        // For `block_binding`.
        ("anthropic-beta", "thinking-binding-controls-2026-08-01"),
    ],
    models: Some(&models::MODELS),
    chat_path: "/messages",
    ..ApiKeyProvider::new("claude", &ClaudeFormat)
};

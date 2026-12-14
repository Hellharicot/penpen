//! OpenAI, and Azure OpenAI which serves the same API. A server that speaks it too can be
//! used with `type: openai` and its `api_base`.

mod chat;
mod messages;
mod models;

pub use self::chat::OpenAiFormat;

use crate::client::providers::provider::{API_KEY_PROMPT, ApiKeyProvider, Auth, SetupPrompt};

pub const OPENAI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.openai.com/v1"),
    // For the projects created in Europe.
    endpoints: &[("eu", "https://eu.api.openai.com/v1")],
    models: Some(&models::MODELS),
    setting_headers: &[("OpenAI-Organization", "organization_id")],
    chat_path: "/chat/completions",
    ..ApiKeyProvider::new("openai", &OpenAiFormat)
};

pub const AZURE_OPENAI: ApiKeyProvider = ApiKeyProvider {
    auth: Auth::Header("api-key"),
    chat_path: "/openai/deployments/{model}/chat/completions?api-version=2024-12-01-preview",
    setup_prompts: &[
        SetupPrompt {
            key: "api_base",
            label: "API Base",
            help: Some("e.g. https://{RESOURCE}.openai.azure.com"),
        },
        API_KEY_PROMPT,
    ],
    ..ApiKeyProvider::new("azure-openai", &OpenAiFormat)
};

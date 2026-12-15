//! OpenAI, and Azure OpenAI which serves the same API. Other servers speak the one it had
//! before: they can be used with `type: openai` and their `api_base`.

mod chat;
mod messages;
mod models;
mod responses;

use self::chat::ChatFormat;
use self::responses::ResponsesFormat;

use crate::client::providers::provider::{API_KEY_PROMPT, ApiKeyProvider, Auth, SetupPrompt};

pub const OPENAI: ApiKeyProvider = ApiKeyProvider {
    // Global first: the EU one only takes the keys of a project created in Europe, which OpenAI
    // grants on request.
    endpoints: &[
        ("global", "https://api.openai.com/v1"),
        ("eu", "https://eu.api.openai.com/v1"),
    ],
    models: Some(&models::MODELS),
    setting_headers: &[("OpenAI-Organization", "organization_id")],
    chat_path: "/responses",
    elsewhere: Some((&ChatFormat, "/chat/completions")),
    ..ApiKeyProvider::new("openai", &ResponsesFormat)
};

pub const AZURE_OPENAI: ApiKeyProvider = ApiKeyProvider {
    auth: Auth::Header("api-key"),
    chat_path: "/openai/v1/responses",
    setup_prompts: &[
        SetupPrompt {
            key: "api_base",
            label: "API Base",
            help: Some("e.g. https://{RESOURCE}.openai.azure.com"),
        },
        API_KEY_PROMPT,
    ],
    ..ApiKeyProvider::new("azure-openai", &ResponsesFormat)
};

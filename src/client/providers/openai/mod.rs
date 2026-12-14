//! OpenAI, Azure OpenAI and the servers compatible with OpenAI's API. Their format
//! is in `openai_dialect`, as other providers speak it too.

mod compatible;

pub use self::compatible::{KIND as COMPATIBLE_KIND, OPENAI_COMPATIBLE, known_host};

use crate::client::providers::openai_dialect::{MODELS, OpenAiEmbeddings, OpenAiFormat};
use crate::client::providers::provider::{API_KEY_PROMPT, ApiKeyProvider, Auth, SetupPrompt};

pub const OPENAI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.openai.com/v1"),
    // For the projects created in Europe.
    endpoints: &[("eu", "https://eu.api.openai.com/v1")],
    models: Some(&MODELS),
    setting_headers: &[("OpenAI-Organization", "organization_id")],
    embeddings: Some((&OpenAiEmbeddings, "/embeddings")),
    ..ApiKeyProvider::new("openai", &OpenAiFormat { stream_usage: true })
};

pub const AZURE_OPENAI: ApiKeyProvider = ApiKeyProvider {
    auth: Auth::Header("api-key"),
    chat_path: "/openai/deployments/{model}/chat/completions?api-version=2024-12-01-preview",
    embeddings: Some((
        &OpenAiEmbeddings,
        "/openai/deployments/{model}/embeddings?api-version=2024-10-21",
    )),
    setup_prompts: &[
        SetupPrompt {
            key: "api_base",
            label: "API Base",
            help: Some("e.g. https://{RESOURCE}.openai.azure.com"),
        },
        API_KEY_PROMPT,
    ],
    ..ApiKeyProvider::new("azure-openai", &OpenAiFormat { stream_usage: true })
};

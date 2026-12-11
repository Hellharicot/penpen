//! The providers reached with an API key. Adding one that speaks an existing format
//! only takes an entry in this file.
use crate::client::Model;
use crate::client::providers::anthropic::ClaudeFormat;
use crate::client::providers::cohere::{CohereEmbeddings, CohereFormat};
use crate::client::providers::google::{GeminiEmbeddings, GeminiFormat};
use crate::client::providers::mistral::MistralFormat;
use crate::client::providers::openai::{CommonRerank, OpenAiEmbeddings, OpenAiFormat};
use crate::client::providers::provider::RequestData;
use crate::client::providers::provider::{Api, Provider, SetupPrompt};
use crate::client::providers::wire_format::{ChatFormat, EmbeddingsFormat, RerankFormat};
use crate::config::providers::ProviderEntry;

use anyhow::{Result, anyhow};
use reqwest::Client as ReqwestClient;
use serde_json::Value;

enum Auth {
    Bearer,
    /// The key alone, in this header.
    Header(&'static str),
}

/// A provider reached with an API key. Paths are relative to the API base, and
/// `{model}` stands for the model name.
pub struct ApiKeyProvider {
    kind: &'static str,
    default_api_base: Option<&'static str>,
    auth: Auth,
    key_required: bool,
    /// Fixed headers.
    headers: &'static [(&'static str, &'static str)],
    /// Headers whose value is a setting, when the user gives it.
    setting_headers: &'static [(&'static str, &'static str)],
    chat: &'static dyn ChatFormat,
    chat_path: &'static str,
    /// When streaming has a path of its own.
    stream_path: Option<&'static str>,
    embeddings: Option<(&'static dyn EmbeddingsFormat, &'static str)>,
    rerank: Option<(&'static dyn RerankFormat, &'static str)>,
    setup_prompts: &'static [SetupPrompt],
}

const API_KEY_PROMPT: SetupPrompt = SetupPrompt {
    key: "api_key",
    label: "API Key",
    help: None,
};

/// What most providers have in common; entries override the rest.
const COMMON: ApiKeyProvider = ApiKeyProvider {
    kind: "",
    default_api_base: None,
    auth: Auth::Bearer,
    key_required: true,
    headers: &[],
    setting_headers: &[],
    chat: &OpenAiFormat {
        stream_usage: false,
    },
    chat_path: "/chat/completions",
    stream_path: None,
    embeddings: Some((&OpenAiEmbeddings, "/embeddings")),
    rerank: None,
    setup_prompts: &[API_KEY_PROMPT],
};

pub const OPENAI_COMPATIBLE: &str = "openai-compatible";

pub static API_KEY_PROVIDERS: [ApiKeyProvider; 7] = [
    ApiKeyProvider {
        kind: "openai",
        default_api_base: Some("https://api.openai.com/v1"),
        setting_headers: &[("OpenAI-Organization", "organization_id")],
        chat: &OpenAiFormat { stream_usage: true },
        ..COMMON
    },
    ApiKeyProvider {
        kind: OPENAI_COMPATIBLE,
        key_required: false,
        rerank: Some((&CommonRerank, "/rerank")),
        setup_prompts: &[],
        ..COMMON
    },
    ApiKeyProvider {
        kind: "gemini",
        default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
        auth: Auth::Header("x-goog-api-key"),
        chat: &GeminiFormat,
        chat_path: "/models/{model}:generateContent",
        stream_path: Some("/models/{model}:streamGenerateContent"),
        embeddings: Some((&GeminiEmbeddings, "/models/{model}:batchEmbedContents")),
        ..COMMON
    },
    ApiKeyProvider {
        kind: "claude",
        default_api_base: Some("https://api.anthropic.com/v1"),
        auth: Auth::Header("x-api-key"),
        headers: &[("anthropic-version", "2023-06-01")],
        chat: &ClaudeFormat,
        chat_path: "/messages",
        embeddings: None,
        ..COMMON
    },
    ApiKeyProvider {
        kind: "cohere",
        default_api_base: Some("https://api.cohere.ai/v2"),
        chat: &CohereFormat,
        chat_path: "/chat",
        embeddings: Some((&CohereEmbeddings, "/embed")),
        rerank: Some((&CommonRerank, "/rerank")),
        ..COMMON
    },
    ApiKeyProvider {
        kind: "azure-openai",
        auth: Auth::Header("api-key"),
        chat: &OpenAiFormat { stream_usage: true },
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
        ..COMMON
    },
    ApiKeyProvider {
        kind: "mistral",
        default_api_base: Some("https://api.mistral.ai/v1"),
        chat: &MistralFormat,
        ..COMMON
    },
];

/// Known hosts for `openai-compatible`. Their names also work as a `type`.
pub const OPENAI_COMPATIBLE_HOSTS: [(&str, &str); 17] = [
    ("ai21", "https://api.ai21.com/studio/v1"),
    (
        "cloudflare",
        "https://api.cloudflare.com/client/v4/accounts/{ACCOUNT_ID}/ai/v1",
    ),
    ("deepinfra", "https://api.deepinfra.com/v1/openai"),
    ("deepseek", "https://api.deepseek.com"),
    ("ernie", "https://qianfan.baidubce.com/v2"),
    ("github", "https://models.inference.ai.azure.com"),
    ("groq", "https://api.groq.com/openai/v1"),
    ("hunyuan", "https://api.hunyuan.cloud.tencent.com/v1"),
    ("minimax", "https://api.minimax.chat/v1"),
    ("moonshot", "https://api.moonshot.cn/v1"),
    ("openrouter", "https://openrouter.ai/api/v1"),
    ("perplexity", "https://api.perplexity.ai"),
    (
        "qianwen",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
    ),
    ("xai", "https://api.x.ai/v1"),
    ("zhipuai", "https://open.bigmodel.cn/api/paas/v4"),
    // RAG-dedicated
    ("jina", "https://api.jina.ai/v1"),
    ("voyageai", "https://api.voyageai.com/v1"),
];

pub fn compatible_host(name: &str) -> Option<&'static str> {
    let host = OPENAI_COMPATIBLE_HOSTS.iter().find(|(v, _)| *v == name);
    host.map(|(_, api_base)| *api_base)
}

impl ApiKeyProvider {
    fn api_base(&self, entry: &ProviderEntry) -> Result<String> {
        let api_base = entry
            .setting("api_base")
            .or_else(|| self.default_api_base.map(|v| v.to_string()))
            .or_else(|| compatible_host(entry.name()).map(|v| v.to_string()))
            .or_else(|| compatible_host(&entry.kind).map(|v| v.to_string()))
            .ok_or_else(|| anyhow!("Miss 'api_base'"))?;
        Ok(api_base.trim_end_matches('/').to_string())
    }

    fn path(&self, entry: &ProviderEntry, api: Api) -> Result<&'static str> {
        let path = match api {
            Api::Chat { stream: true } => self.stream_path.or(Some(self.chat_path)),
            Api::Chat { stream: false } => Some(self.chat_path),
            Api::Embeddings => self.embeddings.map(|(_, path)| path),
            Api::Rerank if entry.name().starts_with("ernie") => Some("/rerankers"),
            Api::Rerank => self.rerank.map(|(_, path)| path),
        };
        path.ok_or_else(|| anyhow!("Unsupported api"))
    }
}

#[async_trait::async_trait]
impl Provider for ApiKeyProvider {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn setup_prompts(&self) -> &'static [SetupPrompt] {
        self.setup_prompts
    }

    fn chat_format(&self, _model: &Model) -> Result<&'static dyn ChatFormat> {
        Ok(self.chat)
    }

    fn embeddings_format(&self) -> Option<&'static dyn EmbeddingsFormat> {
        self.embeddings.map(|(format, _)| format)
    }

    fn rerank_format(&self) -> Option<&'static dyn RerankFormat> {
        self.rerank.map(|(format, _)| format)
    }

    async fn request(
        &self,
        _http: &ReqwestClient,
        entry: &ProviderEntry,
        model: &Model,
        api: Api,
        body: Value,
    ) -> Result<RequestData> {
        let api_key = match self.key_required {
            true => Some(entry.required_setting("api_key")?),
            false => entry.setting("api_key"),
        };
        let path = self.path(entry, api)?.replace("{model}", model.real_name());
        let mut request = RequestData::new(format!("{}{path}", self.api_base(entry)?), body);
        for (header, value) in self.headers {
            request.header(header, *value);
        }
        for (header, key) in self.setting_headers {
            if let Some(value) = entry.setting(key) {
                request.header(header, value);
            }
        }
        if let Some(api_key) = api_key {
            match self.auth {
                Auth::Bearer => request.bearer_auth(api_key),
                Auth::Header(header) => request.header(header, api_key),
            }
        }
        Ok(request)
    }
}

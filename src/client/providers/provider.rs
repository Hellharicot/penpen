//! What PenPen needs to know about a provider.
use super::models_api::ModelsApi;
use super::wire_format::{ChatFormat, EmbeddingsFormat, RerankFormat};
use crate::client::Model;
use crate::config::providers::ProviderEntry;

use anyhow::{Result, anyhow};
use indexmap::IndexMap;
use reqwest::Method;
use serde_json::Value;

/// The API a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Chat {
        stream: bool,
    },
    Embeddings,
    Rerank,
    /// The only one without a body nor a model.
    Models,
}

/// A setting the first-run setup asks for.
pub struct SetupPrompt {
    pub key: &'static str,
    pub label: &'static str,
    pub help: Option<&'static str>,
}

/// Where requests go and how they are authorized, plus the formats spoken there.
pub trait Provider: Send + Sync {
    /// The `type` in `config.yaml`.
    fn kind(&self) -> &'static str;

    fn setup_prompts(&self) -> &'static [SetupPrompt];

    /// Other `type`s that mean this provider, such as the name of a known server.
    fn aliases(&self) -> Vec<&'static str> {
        vec![]
    }

    fn chat_format(&self) -> &'static dyn ChatFormat;

    fn embeddings_format(&self) -> Option<&'static dyn EmbeddingsFormat> {
        None
    }

    fn rerank_format(&self) -> Option<&'static dyn RerankFormat> {
        None
    }

    /// `None` when it does not list what the user can use.
    fn models_api(&self) -> Option<&'static ModelsApi> {
        None
    }

    fn request(
        &self,
        entry: &ProviderEntry,
        model: &Model,
        api: Api,
        body: Value,
    ) -> Result<RequestData>;
}

/// An HTTP request, ready to be sent.
pub struct RequestData {
    pub url: String,
    pub headers: IndexMap<String, String>,
    /// `null` to read something instead of sending it.
    pub body: Value,
}

impl RequestData {
    pub fn new(url: String, body: Value) -> Self {
        let mut request = Self {
            url,
            headers: Default::default(),
            body,
        };
        if request.method() == Method::POST {
            request.header("content-type", "application/json");
        }
        request
    }

    pub fn method(&self) -> Method {
        match self.body {
            Value::Null => Method::GET,
            _ => Method::POST,
        }
    }

    pub fn bearer_auth(&mut self, token: String) {
        self.header("authorization", format!("Bearer {token}"));
    }

    pub fn header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.insert(name.to_string(), value.into());
    }
}

// ---- Providers reached with an API key ------------------------------------------

pub enum Auth {
    Bearer,
    /// The key alone, in this header.
    Header(&'static str),
}

/// A provider reached with an API key. Paths are relative to the API base, and
/// `{model}` stands for the model name.
pub struct ApiKeyProvider {
    pub kind: &'static str,
    pub default_api_base: Option<&'static str>,
    pub auth: Auth,
    pub key_required: bool,
    /// Fixed headers.
    pub headers: &'static [(&'static str, &'static str)],
    /// Headers whose value is a setting, when the user gives it.
    pub setting_headers: &'static [(&'static str, &'static str)],
    pub chat: &'static dyn ChatFormat,
    pub chat_path: &'static str,
    /// When streaming has a path of its own.
    pub stream_path: Option<&'static str>,
    pub embeddings: Option<(&'static dyn EmbeddingsFormat, &'static str)>,
    pub rerank: Option<(&'static dyn RerankFormat, &'static str)>,
    pub models: Option<&'static ModelsApi>,
    pub setup_prompts: &'static [SetupPrompt],
    /// Servers known by name: their names also work as a `type`, and give the
    /// `api_base` when an entry has none.
    pub known_hosts: &'static [KnownHost],
}

/// A server known by name, for a provider that many servers implement.
pub struct KnownHost {
    pub name: &'static str,
    pub api_base: &'static str,
    /// When its rerank API is not at the provider's usual path.
    pub rerank_path: Option<&'static str>,
}

impl KnownHost {
    pub const fn new(name: &'static str, api_base: &'static str) -> Self {
        Self {
            name,
            api_base,
            rerank_path: None,
        }
    }
}

pub const API_KEY_PROMPT: SetupPrompt = SetupPrompt {
    key: "api_key",
    label: "API Key",
    help: None,
};

impl ApiKeyProvider {
    /// A provider with its `type` and chat format, and what most providers do for the
    /// rest: a bearer key, OpenAI's paths, no embeddings or rerank. Change any of it
    /// with `ApiKeyProvider { field: value, ..ApiKeyProvider::new(kind, chat) }`.
    pub const fn new(kind: &'static str, chat: &'static dyn ChatFormat) -> Self {
        Self {
            kind,
            default_api_base: None,
            auth: Auth::Bearer,
            key_required: true,
            headers: &[],
            setting_headers: &[],
            chat,
            chat_path: "/chat/completions",
            stream_path: None,
            embeddings: None,
            rerank: None,
            models: None,
            setup_prompts: &[API_KEY_PROMPT],
            known_hosts: &[],
        }
    }

    fn api_base(&self, entry: &ProviderEntry) -> Result<String> {
        let api_base = entry
            .setting("api_base")
            .or_else(|| self.default_api_base.map(|v| v.to_string()))
            .or_else(|| self.known_host(entry.name()))
            .or_else(|| self.known_host(&entry.kind))
            .ok_or_else(|| anyhow!("Miss 'api_base'"))?;
        Ok(api_base.trim_end_matches('/').to_string())
    }

    fn known_host(&self, name: &str) -> Option<String> {
        let host = self.known_hosts.iter().find(|v| v.name == name);
        host.map(|v| v.api_base.to_string())
    }

    /// The known server an entry is for, by the start of its name.
    fn host_of(&self, entry: &ProviderEntry) -> Option<&KnownHost> {
        let hosts = self.known_hosts.iter();
        hosts.into_iter().find(|v| entry.name().starts_with(v.name))
    }

    fn path(&self, entry: &ProviderEntry, api: Api) -> Result<&'static str> {
        let path = match api {
            Api::Chat { stream: true } => self.stream_path.or(Some(self.chat_path)),
            Api::Chat { stream: false } => Some(self.chat_path),
            Api::Embeddings => self.embeddings.map(|(_, path)| path),
            Api::Rerank => {
                let host_path = self.host_of(entry).and_then(|v| v.rerank_path);
                host_path.or(self.rerank.map(|(_, path)| path))
            }
            Api::Models => self.models.map(|v| v.path),
        };
        path.ok_or_else(|| anyhow!("Unsupported api"))
    }
}

impl Provider for ApiKeyProvider {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn setup_prompts(&self) -> &'static [SetupPrompt] {
        self.setup_prompts
    }

    fn aliases(&self) -> Vec<&'static str> {
        self.known_hosts.iter().map(|v| v.name).collect()
    }

    fn chat_format(&self) -> &'static dyn ChatFormat {
        self.chat
    }

    fn embeddings_format(&self) -> Option<&'static dyn EmbeddingsFormat> {
        self.embeddings.map(|(format, _)| format)
    }

    fn rerank_format(&self) -> Option<&'static dyn RerankFormat> {
        self.rerank.map(|(format, _)| format)
    }

    fn models_api(&self) -> Option<&'static ModelsApi> {
        self.models
    }

    fn request(
        &self,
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

//! What PenPen needs to know about a provider.
use super::models_api::ModelsApi;
use super::wire_format::ChatFormat;
use crate::domain::client::Model;
use crate::domain::config::providers::ProviderEntry;
use crate::infra::storage::clients::provider_setting;

use anyhow::{Result, anyhow, bail};
use indexmap::IndexMap;
use reqwest::Method;
use serde_json::Value;

use std::env;

/// The name of the endpoint used when none is chosen.
pub const DEFAULT_ENDPOINT: &str = "global";

/// The API a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Chat {
        stream: bool,
    },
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
    /// The `type` in `clients.toml`.
    fn kind(&self) -> &'static str;

    fn setup_prompts(&self) -> &'static [SetupPrompt];

    /// The names and addresses of its endpoints, the default one first. Empty when the
    /// user must give an `api_base`.
    fn endpoints(&self) -> Vec<(&'static str, &'static str)> {
        vec![]
    }

    /// Whether the environment has a key for this client.
    fn has_key(&self, _entry: &ProviderEntry) -> bool {
        false
    }

    fn chat_format(&self, entry: &ProviderEntry) -> &'static dyn ChatFormat;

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
#[derive(Clone)]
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
    /// Other endpoints, by the name `endpoint` gives them. The default one is `global`.
    pub endpoints: &'static [(&'static str, &'static str)],
    /// Where the key also is, when the variable of the client is not set.
    pub other_key_variable: Option<&'static str>,
    pub auth: Auth,
    /// Fixed headers.
    pub headers: &'static [(&'static str, &'static str)],
    /// Headers whose value is a setting, when the user gives it.
    pub setting_headers: &'static [(&'static str, &'static str)],
    pub chat: &'static dyn ChatFormat,
    pub chat_path: &'static str,
    /// The format and the path for other servers with an older API of this provider.
    pub elsewhere: Option<(&'static dyn ChatFormat, &'static str)>,
    /// When streaming has a path of its own.
    pub stream_path: Option<&'static str>,
    pub models: Option<&'static ModelsApi>,
    pub setup_prompts: &'static [SetupPrompt],
}

/// The setting whose value is only in the environment.
pub const API_KEY: &str = "api_key";

pub const API_KEY_PROMPT: SetupPrompt = SetupPrompt {
    key: API_KEY,
    label: "API Key",
    help: None,
};

impl ApiKeyProvider {
    /// A provider with its `type` and chat format, and what most providers do for the
    /// rest: a bearer key. Give it its `chat_path`, and change the rest if needed, with
    /// `ApiKeyProvider { field: value, ..ApiKeyProvider::new(kind, chat) }`.
    pub const fn new(kind: &'static str, chat: &'static dyn ChatFormat) -> Self {
        Self {
            kind,
            default_api_base: None,
            endpoints: &[],
            other_key_variable: None,
            auth: Auth::Bearer,
            headers: &[],
            setting_headers: &[],
            chat,
            chat_path: "",
            elsewhere: None,
            stream_path: None,
            models: None,
            setup_prompts: &[API_KEY_PROMPT],
        }
    }

    fn api_base(&self, entry: &ProviderEntry) -> Result<String> {
        if let Some(api_base) = provider_setting(entry, "api_base") {
            return Ok(api_base.trim_end_matches('/').to_string());
        }
        let endpoints = self.endpoints();
        let Some(name) = provider_setting(entry, "endpoint") else {
            let default = endpoints
                .first()
                .ok_or_else(|| anyhow!("Miss 'api_base'"))?;
            return Ok(default.1.to_string());
        };
        let endpoint = endpoints.iter().find(|v| v.0 == name);
        let endpoint = endpoint.ok_or_else(|| {
            let names: Vec<_> = endpoints.iter().map(|v| v.0).collect();
            let names = names.join("`, `");
            anyhow!(
                "'{}' has no endpoint '{name}': use one of `{names}`, or set `api_base`",
                entry.name()
            )
        })?;
        Ok(endpoint.1.to_string())
    }

    /// Whether requests go to another server than the provider's, maybe a local one which
    /// asks for no key.
    fn is_elsewhere(&self, entry: &ProviderEntry) -> bool {
        let Some(api_base) = provider_setting(entry, "api_base") else {
            return false;
        };
        let endpoints = self.endpoints();
        let is_own = endpoints
            .iter()
            .any(|v| v.1 == api_base.trim_end_matches('/'));
        !endpoints.is_empty() && !is_own
    }

    fn api_key(&self, entry: &ProviderEntry) -> Result<Option<String>> {
        let other = || env::var(self.other_key_variable?).ok();
        let api_key = provider_setting(entry, API_KEY).or_else(other);
        match api_key.filter(|v| !v.is_empty()) {
            None if !self.is_elsewhere(entry) => {
                bail!("Set its key in the variable `{}`", entry.env_name(API_KEY))
            }
            api_key => Ok(api_key),
        }
    }

    fn path(&self, entry: &ProviderEntry, api: Api) -> Result<&'static str> {
        let path = match (api, self.elsewhere) {
            (Api::Chat { .. }, Some((_, path))) if self.is_elsewhere(entry) => Some(path),
            (api, _) => self.own_path(api),
        };
        path.ok_or_else(|| anyhow!("Unsupported api"))
    }

    fn own_path(&self, api: Api) -> Option<&'static str> {
        match api {
            Api::Chat { stream: true } => self.stream_path.or(Some(self.chat_path)),
            Api::Chat { stream: false } => Some(self.chat_path),
            Api::Models => self.models.map(|v| v.path),
        }
    }
}

impl Provider for ApiKeyProvider {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn setup_prompts(&self) -> &'static [SetupPrompt] {
        self.setup_prompts
    }

    fn endpoints(&self) -> Vec<(&'static str, &'static str)> {
        let default = self.default_api_base.map(|v| (DEFAULT_ENDPOINT, v));
        let others = self.endpoints.iter().copied();
        others.chain(default).collect()
    }

    fn has_key(&self, entry: &ProviderEntry) -> bool {
        matches!(self.api_key(entry), Ok(Some(_)))
    }

    fn chat_format(&self, entry: &ProviderEntry) -> &'static dyn ChatFormat {
        match self.elsewhere {
            Some((format, _)) if self.is_elsewhere(entry) => format,
            _ => self.chat,
        }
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
        let api_key = self.api_key(entry)?;
        let path = self.path(entry, api)?.replace("{model}", model.real_name());
        let mut request = RequestData::new(format!("{}{path}", self.api_base(entry)?), body);
        for (header, value) in self.headers {
            request.header(header, *value);
        }
        for (header, key) in self.setting_headers {
            if let Some(value) = provider_setting(entry, key) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::client::providers::mistral::MISTRAL;

    fn entry(settings: &[(&str, &str)]) -> ProviderEntry {
        let mut entry = ProviderEntry::named("mistral");
        for (key, value) in settings {
            entry.settings.insert(key.to_string(), (*value).into());
        }
        entry
    }

    #[test]
    fn named_endpoints_come_before_the_global_default() {
        let endpoints = MISTRAL.endpoints();
        assert_eq!(endpoints.first().map(|v| v.0), Some("eu"));
        assert!(
            endpoints
                .iter()
                .any(|v| v == &("global", "https://api.mistral.ai/v1"))
        );
    }

    #[test]
    fn without_an_endpoint_setting_the_first_endpoint_is_used() {
        let base = MISTRAL.api_base(&entry(&[])).unwrap();
        assert_eq!(base, "https://api.eu.mistral.ai/v1");
    }

    #[test]
    fn mistral_is_european_by_default_but_openai_only_when_asked() {
        let base = |provider: &ApiKeyProvider| provider.api_base(&entry(&[])).unwrap();
        assert_eq!(base(&MISTRAL), "https://api.eu.mistral.ai/v1");
        let openai = &crate::infra::client::providers::openai::OPENAI;
        assert_eq!(base(openai), "https://api.openai.com/v1");
        let names: Vec<_> = openai.endpoints().into_iter().map(|v| v.0).collect();
        assert_eq!(names, ["global", "eu"]);
    }

    #[test]
    fn an_explicit_global_endpoint_still_resolves() {
        let base = MISTRAL.api_base(&entry(&[("endpoint", "global")])).unwrap();
        assert_eq!(base, "https://api.mistral.ai/v1");
        let base = MISTRAL.api_base(&entry(&[("endpoint", "eu")])).unwrap();
        assert_eq!(base, "https://api.eu.mistral.ai/v1");
    }

    #[test]
    fn an_explicit_api_base_wins() {
        let base = MISTRAL
            .api_base(&entry(&[("api_base", "http://localhost:1234/v1")]))
            .unwrap();
        assert_eq!(base, "http://localhost:1234/v1");
    }

    #[test]
    fn missing_everything_is_an_error() {
        let provider = ApiKeyProvider::new(
            "empty",
            &crate::infra::client::providers::mistral::MistralFormat,
        );
        let error = provider.api_base(&entry(&[])).unwrap_err();
        assert!(error.to_string().contains("Miss 'api_base'"), "{error}");
    }

    #[test]
    fn api_base_wins_over_endpoint() {
        let base = MISTRAL
            .api_base(&entry(&[
                ("endpoint", "eu"),
                ("api_base", "http://override:1234/v1"),
            ]))
            .unwrap();
        assert_eq!(base, "http://override:1234/v1");
    }

    #[test]
    fn endpoint_not_declared_errors() {
        let provider = ApiKeyProvider::new(
            "custom",
            &crate::infra::client::providers::mistral::MistralFormat,
        );
        let error = provider
            .api_base(&entry(&[("endpoint", "nonexistent")]))
            .unwrap_err();
        let msg = error.to_string();
        assert!(
            msg.contains("nonexistent"),
            "error message should mention the unknown endpoint: {msg}"
        );
    }
}

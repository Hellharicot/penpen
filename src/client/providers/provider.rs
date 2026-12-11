//! What PenPen needs to know about a provider.
use super::wire_format::{ChatFormat, EmbeddingsFormat, RerankFormat};
use crate::client::Model;
use crate::config::providers::ProviderEntry;

use anyhow::Result;
use indexmap::IndexMap;
use reqwest::Client as ReqwestClient;
use serde_json::Value;

/// The API a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Chat { stream: bool },
    Embeddings,
    Rerank,
}

/// A setting the first-run setup asks for.
pub struct SetupPrompt {
    pub key: &'static str,
    pub label: &'static str,
    pub help: Option<&'static str>,
}

/// Where requests go and how they are authorized, plus the formats spoken there.
#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    /// The `type` in `config.yaml`.
    fn kind(&self) -> &'static str;

    fn setup_prompts(&self) -> &'static [SetupPrompt];

    fn chat_format(&self, model: &Model) -> Result<&'static dyn ChatFormat>;

    fn embeddings_format(&self) -> Option<&'static dyn EmbeddingsFormat> {
        None
    }

    fn rerank_format(&self) -> Option<&'static dyn RerankFormat> {
        None
    }

    async fn request(
        &self,
        http: &ReqwestClient,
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
    pub body: Value,
}

impl RequestData {
    pub fn new(url: String, body: Value) -> Self {
        let mut request = Self {
            url,
            headers: Default::default(),
            body,
        };
        request.header("content-type", "application/json");
        request
    }

    pub fn bearer_auth(&mut self, token: String) {
        self.header("authorization", format!("Bearer {token}"));
    }

    pub fn header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.insert(name.to_string(), value.into());
    }
}

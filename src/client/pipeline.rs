//! The client the rest of PenPen talks to: what it takes and returns, and the one
//! implementation that builds, sends and reads a request.
use super::providers::find_provider;
use super::providers::provider::{Api, Provider};
use super::providers::stream_writer::StreamWriter;
use super::providers::wire_format::{Framing, StreamParser};
use super::transport::extensions::{apply_extensions, merge};
use super::transport::framing::{json_stream, read_aws_events, sse_stream};
use super::transport::request::into_builder;
use super::transport::response::catch_error;
use super::{FunctionDeclaration, Message, Model, ModelType, SseHandler, ToolCall};
use crate::config::providers::ProviderEntry;
use crate::config::settings::{ProviderSettings, Shared};
use crate::utils::set_proxy;

use anyhow::{Context, Result, anyhow, bail};
use log::debug;
use reqwest::{Client as ReqwestClient, RequestBuilder};
use serde::Deserialize;
use serde_json::{Map, Value};

use std::time::Duration;

#[async_trait::async_trait]
pub trait Client: Sync + Send {
    fn model(&self) -> &Model;

    fn model_mut(&mut self) -> &mut Model;

    async fn chat_completions(&self, data: ChatCompletionsData) -> Result<ChatCompletionsOutput>;

    async fn chat_completions_streaming(
        &self,
        handler: &mut SseHandler,
        data: ChatCompletionsData,
    ) -> Result<()>;

    async fn embeddings(&self, _data: &EmbeddingsData) -> Result<EmbeddingsOutput> {
        bail!("The client doesn't support embeddings api")
    }

    async fn rerank(&self, _data: &RerankData) -> Result<RerankOutput> {
        bail!("The client doesn't support rerank api")
    }
}

pub fn init_client(settings: &Shared<ProviderSettings>, model: Model) -> Result<Box<dyn Client>> {
    let settings = settings.read();
    let found = settings.clients.iter().find_map(|entry| {
        let provider = find_provider(&entry.kind)?;
        (entry.name() == model.client_name()).then(|| (entry.clone(), provider))
    });
    let (entry, provider) = found.ok_or_else(|| anyhow!("Invalid model '{}'", model.id()))?;
    let params = chat_params(provider, &entry, &model)
        .with_context(|| format!("Invalid `params` for '{}'", model.id()))?;
    Ok(Box::new(ApiClient {
        entry,
        provider,
        user_agent: settings.user_agent.clone(),
        model,
        params,
    }))
}

/// The client's `params` with the model's on top, checked by the chat format.
/// Those of the client only reach its chat models.
fn chat_params(
    provider: &dyn Provider,
    entry: &ProviderEntry,
    model: &Model,
) -> Result<Map<String, Value>> {
    let own = &model.data().params;
    if model.model_type() != ModelType::Chat {
        if !own.is_empty() {
            bail!("only chat models take `params`");
        }
        return Ok(Map::new());
    }
    let params = merge(&entry.params, own);
    if !params.is_empty() {
        provider.chat_format(model)?.check_params(&params)?;
    }
    Ok(params)
}

struct ApiClient {
    entry: ProviderEntry,
    provider: &'static dyn Provider,
    user_agent: Option<String>,
    model: Model,
    /// Checked when the client is created.
    params: Map<String, Value>,
}

impl ApiClient {
    fn http_client(&self) -> Result<ReqwestClient> {
        let mut builder = ReqwestClient::builder();
        if let Some(proxy) = &self.entry.extra.proxy {
            builder = set_proxy(builder, proxy)?;
        }
        if let Some(user_agent) = &self.user_agent {
            builder = builder.user_agent(user_agent);
        }
        let timeout = self.entry.extra.connect_timeout.unwrap_or(10);
        builder
            .connect_timeout(Duration::from_secs(timeout))
            .build()
            .context("Failed to build client")
    }

    async fn request(&self, api: Api, mut body: Value) -> Result<RequestBuilder> {
        let no_extensions = Map::new();
        let provider_extensions = match api {
            Api::Chat { .. } => &self.entry.extensions,
            _ => &no_extensions,
        };
        let model_extensions = &self.model.data().extensions;
        apply_extensions(&mut body, provider_extensions, model_extensions)?;
        let http = self.http_client()?;
        let request = self
            .provider
            .request(&http, &self.entry, &self.model, api, body)
            .await?;
        Ok(into_builder(request, &http))
    }

    async fn send(&self, api: Api, body: Value) -> Result<Value> {
        let response = self.request(api, body).await?.send().await?;
        let status = response.status();
        let reply: Value = response.json().await?;
        catch_error(&reply, status.as_u16())?;
        debug!("non-stream-data: {reply}");
        Ok(reply)
    }
}

#[async_trait::async_trait]
impl Client for ApiClient {
    fn model(&self) -> &Model {
        &self.model
    }

    fn model_mut(&mut self) -> &mut Model {
        &mut self.model
    }

    async fn chat_completions(&self, data: ChatCompletionsData) -> Result<ChatCompletionsOutput> {
        let format = self.provider.chat_format(&self.model)?;
        let body = format.build_body(data, &self.params, &self.model)?;
        let reply = self.send(Api::Chat { stream: false }, body).await?;
        format.parse_reply(&reply)
    }

    async fn chat_completions_streaming(
        &self,
        handler: &mut SseHandler,
        data: ChatCompletionsData,
    ) -> Result<()> {
        let format = self.provider.chat_format(&self.model)?;
        let body = format.build_body(data, &self.params, &self.model)?;
        let request = self.request(Api::Chat { stream: true }, body).await?;
        let mut parser = format.stream_parser();
        let mut writer = StreamWriter::new(handler);
        read_stream(request, format.framing(), parser.as_mut(), &mut writer).await?;
        parser.on_end(&mut writer)?;
        writer.finish()
    }

    async fn embeddings(&self, data: &EmbeddingsData) -> Result<EmbeddingsOutput> {
        let call = async {
            let Some(format) = self.provider.embeddings_format() else {
                bail!("The client doesn't support embeddings api");
            };
            let body = format.build_body(data, &self.model);
            format.parse_reply(self.send(Api::Embeddings, body).await?)
        };
        call.await.context("Failed to call embeddings api")
    }

    async fn rerank(&self, data: &RerankData) -> Result<RerankOutput> {
        let call = async {
            let Some(format) = self.provider.rerank_format() else {
                bail!("The client doesn't support rerank api");
            };
            let body = format.build_body(data, &self.model);
            format.parse_reply(self.send(Api::Rerank, body).await?)
        };
        call.await.context("Failed to call rerank api")
    }
}

async fn read_stream(
    request: RequestBuilder,
    framing: Framing,
    parser: &mut dyn StreamParser,
    writer: &mut StreamWriter<'_>,
) -> Result<()> {
    let mut on_event = |event_type: &str, data: &str| -> Result<()> {
        let data: Value = serde_json::from_str(data)?;
        debug!("stream-data: {event_type} {data}");
        parser.on_event(event_type, &data, writer)
    };
    if framing == Framing::Sse {
        let handle = |data: &str| match data {
            "[DONE]" => Ok(true),
            data => on_event("", data).map(|_| false),
        };
        return sse_stream(request, handle).await;
    }
    let response = request.send().await?;
    let status = response.status();
    if !status.is_success() {
        let reply: Value = response.json().await?;
        return catch_error(&reply, status.as_u16());
    }
    match framing {
        Framing::Aws => read_aws_events(response, on_event).await,
        _ => json_stream(response.bytes_stream(), |data| on_event("", data)).await,
    }
}

// ---- What a client takes and returns ---------------------------------------------

#[derive(Debug, Clone)]
pub struct ChatCompletionsData {
    pub messages: Vec<Message>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub functions: Option<Vec<FunctionDeclaration>>,
    pub stream: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ChatCompletionsOutput {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub id: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
}

impl ChatCompletionsOutput {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            ..Default::default()
        }
    }
}

#[derive(Debug)]
pub struct EmbeddingsData {
    pub texts: Vec<String>,
    pub query: bool,
}

impl EmbeddingsData {
    pub fn new(texts: Vec<String>, query: bool) -> Self {
        Self { texts, query }
    }
}

pub type EmbeddingsOutput = Vec<Vec<f32>>;

#[derive(Debug)]
pub struct RerankData {
    pub query: String,
    pub documents: Vec<String>,
    pub top_n: usize,
}

impl RerankData {
    pub fn new(query: String, documents: Vec<String>, top_n: usize) -> Self {
        Self {
            query,
            documents,
            top_n,
        }
    }
}

pub type RerankOutput = Vec<RerankResult>;

#[derive(Debug, Deserialize)]
pub struct RerankResult {
    pub index: usize,
    pub relevance_score: f64,
}

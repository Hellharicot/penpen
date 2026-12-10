//! The client the rest of PenPen talks to, and its one implementation.
use super::bedrock::read_aws_events;
use super::extensions::apply_extensions;
use super::formats::{Framing, StreamParser};
use super::providers::{Api, Provider, find_provider};
use super::stream_writer::StreamWriter;
use super::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Model,
    RerankData, RerankOutput, SseHandler, catch_error, json_stream, sse_stream,
};
use crate::config::providers::ProviderEntry;
use crate::config::settings::{ProviderSettings, Shared};
use crate::utils::set_proxy;

use anyhow::{Context, Result, anyhow, bail};
use log::debug;
use reqwest::{Client as ReqwestClient, RequestBuilder};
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
    Ok(Box::new(ApiClient {
        entry,
        provider,
        user_agent: settings.user_agent.clone(),
        model,
    }))
}

struct ApiClient {
    entry: ProviderEntry,
    provider: &'static dyn Provider,
    user_agent: Option<String>,
    model: Model,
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
        Ok(request.into_builder(&http))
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
        let body = format.build_body(data, &self.model)?;
        let reply = self.send(Api::Chat { stream: false }, body).await?;
        format.parse_reply(&reply)
    }

    async fn chat_completions_streaming(
        &self,
        handler: &mut SseHandler,
        data: ChatCompletionsData,
    ) -> Result<()> {
        let format = self.provider.chat_format(&self.model)?;
        let body = format.build_body(data, &self.model)?;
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
        return sse_stream(request, |message| {
            if message.data == "[DONE]" {
                return Ok(true);
            }
            on_event("", &message.data)?;
            Ok(false)
        })
        .await;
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

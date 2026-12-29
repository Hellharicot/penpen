//! The client the rest of PenPen talks to, and the one implementation that builds,
//! sends and reads a request.
use super::providers::find_provider;
use super::providers::provider::{Api, Provider, RequestData};
use super::providers::stream_writer::StreamWriter;
use super::providers::wire_format::StreamParser;
use super::rate_limit::{CountUsage, Turn};
use super::transport::extensions::{apply_extensions, merge};
use super::transport::framing::sse_stream;
use super::transport::rate_limited::RateLimited;
use super::transport::request::into_builder;
use super::transport::response::catch_error;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, Client, Model, StreamSink,
};
use crate::domain::config::providers::{ModelData, ProviderEntry};
use crate::domain::config::settings::{ProviderSettings, Shared};

use anyhow::{Context, Result, anyhow, bail};
use log::debug;
use reqwest::{Client as ReqwestClient, RequestBuilder, StatusCode};
use serde_json::{Map, Value};

use std::time::Duration;

const MODELS_TIMEOUT: Duration = Duration::from_secs(30);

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
fn chat_params(
    provider: &dyn Provider,
    entry: &ProviderEntry,
    model: &Model,
) -> Result<Map<String, Value>> {
    let params = merge(&entry.params, &model.data().params);
    if !params.is_empty() {
        provider.chat_format(entry).check_params(&params)?;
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
    fn with_model_defaults(&self, data: ChatCompletionsData) -> ChatCompletionsData {
        let model = self.model.data();
        ChatCompletionsData {
            temperature: data.temperature.or(model.temperature),
            top_p: data.top_p.or(model.top_p),
            ..data
        }
    }

    fn request(&self, api: Api, mut body: Value) -> Result<(RequestData, ReqwestClient)> {
        let no_extensions = Map::new();
        let provider_extensions = match api {
            Api::Chat { .. } => &self.entry.extensions,
            _ => &no_extensions,
        };
        let model_extensions = &self.model.data().extensions;
        apply_extensions(&mut body, provider_extensions, model_extensions)?;
        let http = http_client(&self.entry, self.user_agent.as_deref())?;
        let request = self.provider.request(&self.entry, &self.model, api, body)?;
        Ok((request, http))
    }
}

fn set_proxy(mut builder: reqwest::ClientBuilder, proxy: &str) -> Result<reqwest::ClientBuilder> {
    builder = builder.no_proxy();
    if !proxy.is_empty() && proxy != "-" {
        builder = builder
            .proxy(reqwest::Proxy::all(proxy).with_context(|| format!("Invalid proxy `{proxy}`"))?);
    };
    Ok(builder)
}

fn http_client(entry: &ProviderEntry, user_agent: Option<&str>) -> Result<ReqwestClient> {
    let mut builder = ReqwestClient::builder();
    if let Some(proxy) = &entry.extra.proxy {
        builder = set_proxy(builder, proxy)?;
    }
    if let Some(user_agent) = user_agent {
        builder = builder.user_agent(user_agent);
    }
    let timeout = entry.extra.connect_timeout.unwrap_or(10);
    let read_timeout = entry.extra.read_timeout.unwrap_or(300);
    builder
        .connect_timeout(Duration::from_secs(timeout))
        .read_timeout(Duration::from_secs(read_timeout))
        .build()
        .context("Failed to build client")
}

async fn read_reply(request: RequestBuilder) -> Result<Value> {
    let response = request.send().await?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let headers = response.headers().clone();
        // Often not JSON.
        let text = response.text().await.unwrap_or_default();
        return Err(RateLimited::new(&headers, &text).into());
    }
    let reply: Value = response.json().await?;
    catch_error(&reply, status.as_u16())?;
    debug!("non-stream-data: {reply}");
    Ok(reply)
}

/// The models the API of a client lists, sorted by name.
pub async fn fetch_models(
    entry: &ProviderEntry,
    user_agent: Option<&str>,
) -> Result<Vec<ModelData>> {
    let provider =
        find_provider(&entry.kind).ok_or_else(|| anyhow!("Unknown type '{}'", entry.kind))?;
    let api = provider.models_api().ok_or_else(|| {
        anyhow!(
            "Its API does not list the models you can use: add them to its `models` in clients.yaml"
        )
    })?;
    let request = provider.request(entry, &Model::default(), Api::Models, Value::Null)?;
    let request = into_builder(request, &http_client(entry, user_agent)?);
    let reply = read_reply(request.timeout(MODELS_TIMEOUT)).await?;
    let mut models = (api.read)(&reply);
    if models.is_empty() {
        bail!("No models in the reply of its API");
    }
    models.sort_by(|a, b| a.name.cmp(&b.name));
    models.dedup_by(|a, b| a.name == b.name);
    Ok(models)
}

#[async_trait::async_trait]
impl Client for ApiClient {
    fn model(&self) -> &Model {
        &self.model
    }

    async fn chat_completions(&self, data: ChatCompletionsData) -> Result<ChatCompletionsOutput> {
        let data = self.with_model_defaults(data);
        let format = self.provider.chat_format(&self.entry);
        let body = format.build_body(data, &self.params, &self.model)?;
        let (request, http) = self.request(Api::Chat { stream: false }, body)?;
        let mut turn = Turn::new(&request, &self.model);
        let reply = loop {
            turn.wait().await;
            match read_reply(into_builder(request.clone(), &http)).await {
                Ok(reply) => break reply,
                Err(err) => turn.failed(err)?,
            }
        };
        let output = format.parse_reply(&reply);
        let used = output
            .as_ref()
            .ok()
            .and_then(|v| Some((v.input_tokens?, v.output_tokens.unwrap_or_default())));
        turn.answered(used);
        output
    }

    async fn chat_completions_streaming(
        &self,
        handler: &mut dyn StreamSink,
        data: ChatCompletionsData,
    ) -> Result<()> {
        let data = self.with_model_defaults(data);
        let format = self.provider.chat_format(&self.entry);
        let body = format.build_body(data, &self.params, &self.model)?;
        let (request, http) = self.request(Api::Chat { stream: true }, body)?;
        let mut turn = Turn::new(&request, &self.model);
        let mut sink = CountUsage::new(handler);
        let ended = loop {
            turn.wait().await;
            let mut parser = format.stream_parser();
            let mut writer = StreamWriter::new(&mut sink);
            let builder = into_builder(request.clone(), &http);
            match read_stream(builder, parser.as_mut(), &mut writer).await {
                Ok(()) => break parser.on_end(&mut writer).and_then(|()| writer.finish()),
                Err(err) => turn.failed(err)?,
            }
        };
        turn.answered(sink.used());
        ended
    }
}

async fn read_stream(
    request: RequestBuilder,
    parser: &mut dyn StreamParser,
    writer: &mut StreamWriter<'_>,
) -> Result<()> {
    sse_stream(request, |data| {
        if data == "[DONE]" {
            return Ok(true);
        }
        let data: Value = serde_json::from_str(data)?;
        debug!("stream-data: {data}");
        parser.on_event(&data, writer)?;
        Ok(false)
    })
    .await
}

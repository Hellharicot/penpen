//! Wire formats: how a request body is built and a reply is read. A format knows
//! nothing about URLs or credentials, so several providers can share one.

mod bedrock;
mod claude;
mod cohere;
mod gemini;
mod mistral;
mod openai;

pub use self::bedrock::{BedrockEmbeddings, BedrockFormat};
pub use self::claude::ClaudeFormat;
pub use self::cohere::{CohereEmbeddings, CohereFormat};
pub use self::gemini::{GeminiEmbeddings, GeminiFormat, VertexEmbeddings};
pub use self::mistral::MistralFormat;
pub use self::openai::{CommonRerank, OpenAiEmbeddings, OpenAiFormat};

use crate::client::stream_writer::StreamWriter;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Message,
    MessageContent, MessageContentPart, Model, RerankData, RerankOutput,
};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

pub trait ChatFormat: Send + Sync {
    fn build_body(&self, data: ChatCompletionsData, model: &Model) -> Result<Value>;

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput>;

    fn framing(&self) -> Framing {
        Framing::Sse
    }

    fn stream_parser(&self) -> Box<dyn StreamParser>;
}

/// How a streamed reply is cut into JSON events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// Server-sent events.
    Sse,
    /// One JSON array, sent piece by piece.
    JsonArray,
    /// The binary AWS event stream. The only framing where events have a type.
    Aws,
}

pub trait StreamParser: Send {
    fn on_event(&mut self, event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()>;

    fn on_end(&mut self, _out: &mut StreamWriter) -> Result<()> {
        Ok(())
    }
}

pub trait EmbeddingsFormat: Send + Sync {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value;

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput>;
}

pub trait RerankFormat: Send + Sync {
    fn build_body(&self, data: &RerankData, model: &Model) -> Value;

    fn parse_reply(&self, reply: Value) -> Result<RerankOutput>;
}

fn parse_embeddings<T: DeserializeOwned>(reply: Value) -> Result<T> {
    serde_json::from_value(reply).context("Invalid embeddings data")
}

/// For the formats that only take images as inline data.
fn reject_network_images(messages: &[Message]) -> Result<()> {
    let mut urls = vec![];
    for message in messages {
        if let MessageContent::Array(parts) = &message.content {
            for part in parts {
                if let MessageContentPart::ImageUrl { image_url } = part
                    && split_data_url(&image_url.url).is_none()
                {
                    urls.push(&image_url.url);
                }
            }
        }
    }
    if !urls.is_empty() {
        bail!("The model does not support network images: {urls:?}");
    }
    Ok(())
}

/// Splits `data:{mime type};base64,{data}`.
fn split_data_url(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("data:")?.split_once(";base64,")
}

/// The budget of `reasoning: {budget_tokens: n}`, for the Claude models.
fn thinking_budget(model: &Model) -> Option<u64> {
    model.reasoning()?.get("budget_tokens")?.as_u64()
}

fn set_some<T: Into<Value>>(object: &mut Value, key: &str, value: Option<T>) {
    if let Some(value) = value {
        object[key] = value.into();
    }
}

fn str_field<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)?.as_str()
}

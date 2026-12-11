//! How a provider's API is translated to and from PenPen's types.
//!
//! A chat format declares the provider's request, response and stream event types,
//! and converts between them and PenPen's neutral types. Everything that touches JSON
//! (serializing the request, reading the reply, decoding each stream event and the
//! user's `params`) is done here, once, for every format.
//!
//! Adding a provider:
//! 1. Describe it with an entry in `providers/api_key.rs` (URL, auth, paths).
//! 2. If it speaks a new protocol, add a file in its folder with a [`WireFormat`]:
//!    the vendor's structs, `build_request`, `read_response` and `on_event`.
//!    Its `Params` are the settings users can give it in `config.yaml`.
//! 3. Add a test in `provider_traffic_tests.rs` and run it with `UPDATE_SNAPSHOTS=1`.
use super::stream_writer::StreamWriter;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Model,
    RerankData, RerankOutput,
};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub trait WireFormat: Clone + Send + Sync + 'static {
    /// The body sent to the vendor.
    type Request: Serialize;
    /// The body of a non-streamed reply.
    type Response: DeserializeOwned;
    /// One event of a streamed reply.
    type Event: DeserializeOwned;
    /// What a stream must remember between events.
    type StreamState: Default + Send;
    /// The `params` users can set in `config.yaml`, on a client or a model, named as
    /// in the vendor's API. Mark it `#[serde(deny_unknown_fields)]` so a typo or an
    /// unsupported field is an error, and `#[serde(flatten)]` it into the request.
    type Params: DeserializeOwned + Default;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        params: Self::Params,
        model: &Model,
    ) -> Result<Self::Request>;

    /// An empty reply is rejected after this, so only vendor-specific checks go here.
    fn read_response(&self, response: Self::Response) -> Result<ChatCompletionsOutput>;

    fn on_event(
        &self,
        state: &mut Self::StreamState,
        event: Self::Event,
        out: &mut StreamWriter,
    ) -> Result<()>;

    fn on_end(&self, _state: &mut Self::StreamState, _out: &mut StreamWriter) -> Result<()> {
        Ok(())
    }

    fn framing(&self) -> Framing {
        Framing::Sse
    }
}

impl<F: WireFormat> ChatFormat for F {
    fn build_body(
        &self,
        data: ChatCompletionsData,
        params: &Map<String, Value>,
        model: &Model,
    ) -> Result<Value> {
        let request = self.build_request(data, read_params::<F>(params)?, model)?;
        serde_json::to_value(request).context("Failed to build the request body")
    }

    fn check_params(&self, params: &Map<String, Value>) -> Result<()> {
        read_params::<F>(params).map(|_| ())
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let invalid = || format!("Invalid response data: {reply}");
        let response = F::Response::deserialize(reply).with_context(invalid)?;
        let output = self.read_response(response)?;
        if output.text.is_empty() && output.tool_calls.is_empty() {
            bail!(invalid());
        }
        Ok(output)
    }

    fn framing(&self) -> Framing {
        WireFormat::framing(self)
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(WireStream {
            format: self.clone(),
            state: F::StreamState::default(),
        })
    }
}

fn read_params<F: WireFormat>(params: &Map<String, Value>) -> Result<F::Params> {
    if params.is_empty() {
        return Ok(F::Params::default());
    }
    Ok(F::Params::deserialize(Value::Object(params.clone()))?)
}

struct WireStream<F: WireFormat> {
    format: F,
    state: F::StreamState,
}

impl<F: WireFormat> StreamParser for WireStream<F> {
    /// The AWS framing sends the event type beside the data: it becomes the data's
    /// `type` field, so every format reads it the same way.
    fn on_event(&mut self, event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        let event = match data {
            Value::Object(fields) if !event_type.is_empty() => {
                let mut fields = fields.clone();
                fields.insert("type".into(), event_type.into());
                F::Event::deserialize(Value::Object(fields))
            }
            _ => F::Event::deserialize(data),
        };
        let event = event.with_context(|| format!("Invalid stream event: {event_type} {data}"))?;
        self.format.on_event(&mut self.state, event, out)
    }

    fn on_end(&mut self, out: &mut StreamWriter) -> Result<()> {
        self.format.on_end(&mut self.state, out)
    }
}

// ---- What the pipeline uses ----------------------------------------------------

/// The object-safe view of a format that the pipeline calls. Chat formats get it from
/// the blanket impl above: write a `WireFormat`, not a `ChatFormat`.
pub trait ChatFormat: Send + Sync {
    /// `params` are the user's settings for this format, already checked.
    fn build_body(
        &self,
        data: ChatCompletionsData,
        params: &Map<String, Value>,
        model: &Model,
    ) -> Result<Value>;

    /// Rejects the `params` this format does not handle.
    fn check_params(&self, params: &Map<String, Value>) -> Result<()>;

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

//! What the client needs from a format. Chat formats get this from `wire.rs`: write a
//! `WireFormat`, not a `ChatFormat`.
use crate::client::stream_writer::StreamWriter;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Model,
    RerankData, RerankOutput,
};

use anyhow::Result;
use serde_json::{Map, Value};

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

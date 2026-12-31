use crate::domain::client::{StreamInterruptedError, ToolCall};
use crate::infra::client::providers::helpers::nullable;
use crate::infra::client::providers::stream_writer::read_arguments;

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub struct Response {
    pub(super) choices: Vec<Choice>,
    /// In the last event only of a stream.
    pub(super) usage: Option<Usage>,
}

#[derive(Deserialize)]
pub(super) struct Choice {
    #[serde(alias = "delta")]
    pub(super) message: ReplyMessage,
    pub(super) finish_reason: Option<FinishReason>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FinishReason {
    /// The limit of the answer.
    Length,
    /// The limit of the context.
    ModelLength,
    Error,
    /// It said all it had to.
    #[serde(other)]
    Done,
}

#[derive(Deserialize)]
pub(super) struct ReplyMessage {
    #[serde(default, deserialize_with = "nullable")]
    pub(super) content: Content,
    #[serde(default, deserialize_with = "nullable")]
    pub(super) tool_calls: Vec<ReplyToolCall>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Content {
    Text(String),
    Chunks(Vec<Chunk>),
}

impl Default for Content {
    fn default() -> Self {
        Self::Chunks(vec![])
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Chunk {
    Text {
        text: String,
    },
    Thinking {
        thinking: Vec<Chunk>,
    },
    /// The sources of what comes before, as the ids the tool results gave them.
    Reference {
        reference_ids: Vec<Value>,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
pub(super) struct Usage {
    pub(super) prompt_tokens: Option<u64>,
    pub(super) completion_tokens: Option<u64>,
    #[serde(default, deserialize_with = "nullable")]
    pub(super) prompt_tokens_details: TokenDetails,
}

#[derive(Default, Deserialize)]
pub(super) struct TokenDetails {
    pub(super) cached_tokens: Option<u64>,
}

pub(super) enum Piece {
    Thinking(String),
    Text(String),
}

pub(super) fn read_content(content: Content) -> Vec<Piece> {
    match content {
        Content::Text(text) => vec![Piece::Text(text)],
        Content::Chunks(chunks) => chunks.into_iter().map(read_chunk).collect(),
    }
}

fn read_chunk(chunk: Chunk) -> Piece {
    match chunk {
        Chunk::Thinking { thinking } => {
            let texts = thinking.into_iter().filter_map(|v| match v {
                Chunk::Text { text } => Some(text),
                _ => None,
            });
            Piece::Thinking(texts.collect())
        }
        Chunk::Text { text } => Piece::Text(text),
        Chunk::Reference { reference_ids } => {
            let ids = reference_ids.iter().map(|v| match v {
                Value::String(id) => id.clone(),
                id => id.to_string(),
            });
            Piece::Text(format!("[{}]", ids.collect::<Vec<_>>().join(", ")))
        }
        Chunk::Other => Piece::Text(String::new()),
    }
}

/// Whether the answer stopped at a limit.
pub(super) fn is_cut(reason: Option<FinishReason>) -> Result<bool> {
    match reason {
        Some(FinishReason::Error) => {
            Err(StreamInterruptedError("Mistral failed in the middle of the answer".into()).into())
        }
        Some(FinishReason::Length | FinishReason::ModelLength) => Ok(true),
        Some(FinishReason::Done) | None => Ok(false),
    }
}

// ---- Tool calls ----------------------------------------------------------------

/// A tool call, or a piece of one in a stream.
#[derive(Deserialize)]
pub(super) struct ReplyToolCall {
    #[serde(default)]
    index: u64,
    id: Option<String>,
    function: ReplyFunction,
}

#[derive(Deserialize)]
struct ReplyFunction {
    #[serde(default, deserialize_with = "nullable")]
    name: String,
    /// JSON as a string, which can be cut in pieces, or an object.
    #[serde(default)]
    arguments: Value,
}

pub(super) struct PartialCall {
    index: u64,
    id: Option<String>,
    name: String,
    arguments: String,
}

impl PartialCall {
    pub(super) fn new(piece: ReplyToolCall) -> Self {
        let mut call = Self {
            index: piece.index,
            id: piece.id.clone().filter(|v| !v.is_empty()),
            name: String::new(),
            arguments: String::new(),
        };
        call.push(piece.function);
        call
    }

    fn push(&mut self, function: ReplyFunction) {
        if self.name.is_empty() {
            self.name = function.name;
        }
        match function.arguments {
            Value::Null => {}
            Value::String(arguments) => self.arguments.push_str(&arguments),
            arguments => self.arguments.push_str(&arguments.to_string()),
        }
    }

    pub(super) fn finish(self, is_cut: bool) -> Result<ToolCall> {
        let arguments = read_arguments(&self.name, &self.arguments, is_cut)?;
        Ok(ToolCall::new(self.name, arguments, self.id))
    }
}

#[derive(Default)]
pub struct StreamState {
    pub(super) calls: Vec<PartialCall>,
    pub(super) is_cut: bool,
}

impl StreamState {
    /// A piece goes on with the last call, unless it is of another one. The index is
    /// optional, so calls can also differ by their id alone.
    pub(super) fn push(&mut self, piece: ReplyToolCall) {
        let id = piece.id.as_ref().filter(|v| !v.is_empty());
        let same = self
            .calls
            .iter_mut()
            .rfind(|call| call.index == piece.index && (id.is_none() || call.id.as_ref() == id));
        match same {
            Some(call) => call.push(piece.function),
            None => self.calls.push(PartialCall::new(piece)),
        }
    }
}

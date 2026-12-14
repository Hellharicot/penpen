//! What the OpenAI-style formats (OpenAI, Mistral) share: messages, tool
//! calls, usage, and how streamed tool calls are put back together.
use crate::client::providers::helpers::nullable;
use crate::client::providers::stream_writer::{StreamWriter, parse_arguments};
use crate::client::{
    FunctionDeclaration, Message, MessageContent, MessageContentToolCalls, MessageRole, ToolCall,
};
use crate::utils::strip_think_tag;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
#[serde(untagged)]
pub enum RequestMessage {
    Content {
        role: MessageRole,
        content: MessageContent,
    },
    ToolCalls {
        role: MessageRole,
        tool_calls: Vec<RequestToolCall>,
    },
    ToolResult {
        role: MessageRole,
        content: String,
        tool_call_id: Option<String>,
    },
}

/// The messages of OpenAI's chat API. Calls made one after the other become one
/// exchange each, and calls made together share one.
pub fn build_messages(messages: Vec<Message>) -> Vec<RequestMessage> {
    let last = messages.len().saturating_sub(1);
    let mut built = vec![];
    for (i, Message { role, content }) in messages.into_iter().enumerate() {
        match content {
            MessageContent::ToolCalls(calls) => built.extend(build_tool_exchanges(calls)),
            // Past reasoning is not sent back.
            MessageContent::Text(text) if role.is_assistant() && i != last => {
                let content = MessageContent::Text(strip_think_tag(&text).into_owned());
                built.push(RequestMessage::Content { role, content });
            }
            content => built.push(RequestMessage::Content { role, content }),
        }
    }
    built
}

fn build_tool_exchanges(calls: MessageContentToolCalls) -> Vec<RequestMessage> {
    let MessageContentToolCalls {
        tool_results,
        sequence,
        ..
    } = calls;
    let mut built = vec![];
    for results in tool_results.chunks(batch_size(sequence, tool_results.len())) {
        let tool_calls = results
            .iter()
            .map(|v| RequestToolCall::new(&v.call, v.call.id.clone()))
            .collect();
        built.push(RequestMessage::ToolCalls {
            role: MessageRole::Assistant,
            tool_calls,
        });
        built.extend(results.iter().map(|v| RequestMessage::ToolResult {
            role: MessageRole::Tool,
            content: v.output.to_string(),
            tool_call_id: v.call.id.clone(),
        }));
    }
    built
}

/// How many tool results go in one exchange.
pub fn batch_size(sequence: bool, len: usize) -> usize {
    match sequence {
        true => 1,
        false => len.max(1),
    }
}

#[derive(Serialize)]
pub struct RequestToolCall {
    id: Option<String>,
    #[serde(rename = "type")]
    kind: &'static str,
    function: RequestFunction,
}

#[derive(Serialize)]
struct RequestFunction {
    name: String,
    /// JSON, as a string.
    arguments: String,
}

impl RequestToolCall {
    pub fn new(call: &ToolCall, id: Option<String>) -> Self {
        Self {
            id,
            kind: "function",
            function: RequestFunction {
                name: call.name.clone(),
                arguments: call.arguments.to_string(),
            },
        }
    }
}

#[derive(Serialize)]
pub struct Tool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: FunctionDeclaration,
}

pub fn tools(functions: Vec<FunctionDeclaration>) -> Vec<Tool> {
    let tools = functions.into_iter();
    tools
        .map(|function| Tool {
            kind: "function",
            function,
        })
        .collect()
}

/// One stop sequence or several.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub enum Stop {
    One(String),
    Many(Vec<String>),
}

/// The text of a field that should be a string. Some servers send other shapes.
pub fn text(value: &Option<Value>) -> Option<&str> {
    value.as_ref()?.as_str()
}

#[derive(Serialize)]
pub struct StreamOptions {
    include_usage: bool,
}

/// Asks for the token usage at the end of a stream.
pub const INCLUDE_USAGE: StreamOptions = StreamOptions {
    include_usage: true,
};

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ReplyToolCall {
    id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    function: ReplyFunction,
}

#[derive(Default, Deserialize)]
struct ReplyFunction {
    #[serde(default, deserialize_with = "nullable")]
    name: String,
    /// A JSON string, or the JSON itself on some servers.
    #[serde(default)]
    arguments: Value,
}

/// The calls that have a name.
pub fn read_tool_calls(calls: Vec<ReplyToolCall>) -> Result<Vec<ToolCall>> {
    let named = calls.into_iter().filter(|v| !v.function.name.is_empty());
    named
        .map(|ReplyToolCall { id, function }| {
            let arguments = match function.arguments {
                Value::String(arguments) => parse_arguments(&function.name, &arguments)?,
                Value::Null => json!({}),
                arguments => arguments,
            };
            Ok(ToolCall::new(function.name, arguments, id))
        })
        .collect()
}

#[derive(Default, Deserialize)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    #[serde(default, deserialize_with = "nullable")]
    prompt_tokens_details: TokenDetails,
}

#[derive(Default, Deserialize)]
struct TokenDetails {
    cached_tokens: Option<u64>,
}

impl Usage {
    pub fn cached_tokens(&self) -> Option<u64> {
        self.prompt_tokens_details.cached_tokens
    }

    pub fn write(&self, out: &mut StreamWriter) {
        out.usage(
            self.prompt_tokens.unwrap_or_default(),
            self.cached_tokens().unwrap_or_default(),
            self.completion_tokens.unwrap_or_default(),
        );
    }
}

// ---- Stream --------------------------------------------------------------------

/// A piece of one tool call, in the `tool_calls` of a stream delta.
#[derive(Deserialize)]
pub struct DeltaToolCall {
    #[serde(default, deserialize_with = "nullable")]
    index: u64,
    id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    function: DeltaFunction,
}

#[derive(Default, Deserialize)]
struct DeltaFunction {
    name: Option<String>,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Default)]
struct PartialCall {
    index: u64,
    id: Option<String>,
    name: String,
    arguments: String,
}

/// Tool calls being put back together from their pieces.
#[derive(Default)]
pub struct ToolCallDeltas {
    calls: Vec<PartialCall>,
}

impl ToolCallDeltas {
    /// A piece continues the last call with the same index, unless it brings a
    /// different id: some servers send every call with index 0.
    pub fn push(&mut self, piece: DeltaToolCall) {
        let id = piece.id.filter(|v| !v.is_empty());
        let position = self.calls.iter().rposition(|call| {
            call.index == piece.index && (id.is_none() || call.id.is_none() || call.id == id)
        });
        let position = position.unwrap_or_else(|| {
            self.calls.push(PartialCall {
                index: piece.index,
                ..Default::default()
            });
            self.calls.len() - 1
        });
        let call = &mut self.calls[position];
        if id.is_some() {
            call.id = id;
        }
        if let Some(name) = piece.function.name {
            // Some servers repeat the name, possibly growing, instead of sending the rest.
            if !name.is_empty() && name.starts_with(&call.name) {
                call.name = name;
            } else {
                call.name.push_str(&name);
            }
        }
        match piece.function.arguments {
            Value::Null => {}
            Value::String(arguments) => call.arguments.push_str(&arguments),
            arguments => call.arguments.push_str(&arguments.to_string()),
        }
    }

    pub fn finish(&mut self, out: &mut StreamWriter) -> Result<()> {
        for call in std::mem::take(&mut self.calls) {
            if !call.name.is_empty() {
                let arguments = parse_arguments(&call.name, &call.arguments)?;
                out.tool_call(ToolCall::new(call.name, arguments, call.id))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ToolCallDeltas;
    use crate::client::SseHandler;
    use crate::client::providers::stream_writer::StreamWriter;
    use crate::utils::create_abort_signal;

    use serde_json::{Value, json};
    use tokio::sync::mpsc::unbounded_channel;

    fn assemble(pieces: &[Value]) -> Value {
        let (tx, _rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut writer = StreamWriter::new(&mut handler);
        let mut deltas = ToolCallDeltas::default();
        for piece in pieces {
            deltas.push(serde_json::from_value(piece.clone()).unwrap());
        }
        deltas.finish(&mut writer).unwrap();
        writer.finish().unwrap();
        let (_, calls, _) = handler.take_with_usage();
        let calls = calls.iter();
        calls.map(|v| json!([v.id, v.name, v.arguments])).collect()
    }

    fn piece(index: u64, id: Option<&str>, name: Option<&str>, arguments: &str) -> Value {
        json!({"index": index, "id": id, "function": {"name": name, "arguments": arguments}})
    }

    #[test]
    fn interleaved_calls_are_separated_by_index() {
        let calls = assemble(&[
            piece(0, Some("a"), Some("one"), "{\"x\""),
            piece(1, Some("b"), Some("two"), "{\"y\""),
            piece(0, None, None, ":1}"),
            piece(1, None, None, ":2}"),
        ]);
        assert_eq!(
            calls,
            json!([["a", "one", {"x": 1}], ["b", "two", {"y": 2}]])
        );
    }

    #[test]
    fn calls_that_all_use_index_zero_are_separated_by_id() {
        let calls = assemble(&[
            piece(0, Some("a"), Some("one"), "{\"x\":"),
            piece(0, Some("a"), None, "1}"),
            piece(0, Some("b"), Some("two"), ""),
        ]);
        assert_eq!(calls, json!([["a", "one", {"x": 1}], ["b", "two", {}]]));
    }

    #[test]
    fn repeated_and_split_names_are_merged() {
        let calls = assemble(&[
            piece(0, None, Some("get_"), ""),
            piece(0, None, Some("get_time"), ""),
            piece(1, None, Some("get_"), ""),
            piece(1, None, Some("date"), ""),
        ]);
        assert_eq!(
            calls,
            json!([[null, "get_time", {}], [null, "get_date", {}]])
        );
    }
}

use crate::base::sha256;
use crate::domain::client::{
    FunctionDeclaration, JsonSchema, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, MessageRole, Model, ToolResult,
};
use crate::infra::client::providers::stream_writer::split_thinking;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    random_seed: Option<u64>,
    /// One sequence or several.
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<Stop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repetition_penalty: Option<f64>,
    /// `auto`, `none`, `any`, `required` or one function.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) parallel_tool_calls: Option<bool>,
    /// `{type: json_object}`, or `json_schema` with its schema.
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Map<String, Value>>,
    /// Prepends Mistral's safety prompt.
    #[serde(skip_serializing_if = "Option::is_none")]
    safe_prompt: Option<bool>,
    /// Moderation of what is sent and received.
    #[serde(skip_serializing_if = "Option::is_none")]
    guardrails: Option<Vec<Map<String, Value>>>,
    /// `auto`, `priority`, `fast` or `standard_only`.
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    watermarking: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Stop {
    One(String),
    Many(Vec<String>),
}

#[derive(Serialize)]
pub struct Request {
    pub(super) model: String,
    pub(super) messages: Vec<RequestMessage>,
    pub(super) prompt_cache_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) top_p: Option<f64>,
    #[serde(flatten)]
    pub(super) reasoning: Reasoning,
    #[serde(flatten)]
    pub(super) params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stream: Option<bool>,
}

/// The `reasoning` of a model: an effort alone, or these fields.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reasoning {
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    /// `reasoning`, for Mistral's system prompt for reasoning models.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_mode: Option<String>,
}

pub(super) fn read_reasoning(model: &Model) -> Result<Reasoning> {
    match model.reasoning() {
        None | Some(Value::Null) => Ok(Reasoning::default()),
        Some(Value::String(effort)) => Ok(Reasoning {
            reasoning_effort: Some(effort.clone()),
            prompt_mode: None,
        }),
        Some(fields) => Reasoning::deserialize(fields).with_context(|| {
            format!(
                "Invalid `reasoning` for '{}': give an effort, such as `high`",
                model.id()
            )
        }),
    }
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub(super) enum RequestMessage {
    System {
        content: String,
    },
    User {
        content: RequestContent,
    },
    /// Without content nor calls, it is refused.
    Assistant {
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<RequestContent>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<RequestToolCall>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        content: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum RequestContent {
    Text(String),
    Chunks(Vec<RequestChunk>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum RequestChunk {
    Text { text: String },
    ImageUrl { image_url: String },
    Thinking { thinking: Vec<RequestChunk> },
}

#[derive(Serialize)]
pub(super) struct RequestToolCall {
    id: String,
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

#[derive(Serialize)]
pub(super) struct Tool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: Function,
}

#[derive(Serialize)]
struct Function {
    name: String,
    description: String,
    parameters: JsonSchema,
}

impl Tool {
    pub(super) fn new(declaration: FunctionDeclaration) -> Self {
        Self {
            kind: "function",
            function: Function {
                name: declaration.name,
                description: declaration.description,
                parameters: declaration.parameters,
            },
        }
    }
}

/// The same for all the requests of a conversation, which start with the same messages:
/// Mistral then finds what it has in its cache more often.
pub(super) fn cache_key(messages: &[RequestMessage]) -> Result<String> {
    let first_user = messages
        .iter()
        .position(|v| matches!(v, RequestMessage::User { .. }));
    let start = &messages[..first_user.map_or(messages.len(), |v| v + 1)];
    let mut key = sha256(&serde_json::to_string(start)?);
    key.truncate(32);
    Ok(key)
}

pub(super) fn build_messages(messages: Vec<Message>, with_thinking: bool) -> Vec<RequestMessage> {
    let mut built = vec![];
    let mut generated_ids = 0;
    for Message { role, content } in messages {
        match (role, content) {
            (_, MessageContent::ToolCalls(calls)) => {
                built.extend(build_tool_exchange(
                    calls,
                    with_thinking,
                    &mut generated_ids,
                ));
            }
            (MessageRole::System, content) => {
                let content = content.to_text();
                if !content.is_empty() {
                    built.push(RequestMessage::System { content });
                }
            }
            (MessageRole::Assistant, content) => {
                let content = assistant_content(&content.to_text(), with_thinking);
                if content.is_some() {
                    built.push(RequestMessage::Assistant {
                        content,
                        tool_calls: vec![],
                    });
                }
            }
            (_, MessageContent::Text(text)) => built.push(RequestMessage::User {
                content: RequestContent::Text(text),
            }),
            (_, MessageContent::Array(parts)) => built.push(RequestMessage::User {
                content: RequestContent::Chunks(parts.into_iter().map(build_part).collect()),
            }),
        }
    }
    built
}

fn build_part(part: MessageContentPart) -> RequestChunk {
    match part {
        MessageContentPart::Text { text } => RequestChunk::Text { text },
        MessageContentPart::ImageUrl { image_url } => RequestChunk::ImageUrl {
            image_url: image_url.url,
        },
    }
}

/// Mistral wants the reasoning of its models back: they go on from it, above all between
/// tool calls. The other models could refuse it.
fn assistant_content(text: &str, with_thinking: bool) -> Option<RequestContent> {
    let (thinking, answer) = split_thinking(text);
    let answer = Some(answer).filter(|v| !v.trim().is_empty());
    let text = |v: &str| RequestChunk::Text {
        text: v.to_string(),
    };
    let Some(thinking) = thinking.filter(|_| with_thinking) else {
        return answer.map(|v| RequestContent::Text(v.to_string()));
    };
    let mut chunks = vec![RequestChunk::Thinking {
        thinking: vec![text(thinking)],
    }];
    chunks.extend(answer.map(text));
    Some(RequestContent::Chunks(chunks))
}

fn build_tool_exchange(
    calls: MessageContentToolCalls,
    with_thinking: bool,
    generated_ids: &mut usize,
) -> Vec<RequestMessage> {
    let mut tool_calls = vec![];
    let mut results = vec![];
    for ToolResult { call, output } in calls.tool_results {
        // Required, even for the calls of another provider that came without one.
        let id = call.id.unwrap_or_else(|| {
            *generated_ids += 1;
            format!("call{generated_ids:05}")
        });
        results.push(RequestMessage::Tool {
            tool_call_id: id.clone(),
            name: call.name.clone(),
            content: output.to_string(),
        });
        tool_calls.push(RequestToolCall {
            id,
            kind: "function",
            function: RequestFunction {
                name: call.name,
                arguments: call.arguments.to_string(),
            },
        });
    }
    let mut messages = vec![RequestMessage::Assistant {
        content: assistant_content(&calls.text, with_thinking),
        tool_calls,
    }];
    messages.extend(results);
    messages
}

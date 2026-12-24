use crate::domain::client::{
    FunctionDeclaration, JsonSchema, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, MessageRole, Model,
};
use crate::infra::client::providers::received::Received;
use crate::infra::client::providers::stream_writer::split_thinking;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub(super) static RECEIVED: Received = Received::new();

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    /// `auto`, `none`, `required` or one function.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) parallel_tool_calls: Option<bool>,
    /// `{verbosity: low, format: {type: json_schema, ...}}`
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Map<String, Value>>,
    /// `auto`, `default`, `flex`, `fast`...
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    /// `{ttl: 12h}` keeps the cache for longer than 30 minutes, and costs more to write.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_options: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    safety_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Map<String, Value>>,
}

#[derive(Serialize)]
pub struct Request {
    pub(super) model: String,
    pub(super) input: Vec<InputItem>,
    pub(super) store: bool,
    pub(super) include: [&'static str; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reasoning: Option<Value>,
    #[serde(flatten)]
    pub(super) params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stream: Option<bool>,
}

/// The `reasoning` of a model: an effort alone, or the fields of the API. A summary of the
/// reasoning must be asked for, `{effort: high, summary: auto}`, as OpenAI only gives it to the
/// organizations it has verified.
pub(super) fn read_reasoning(model: &Model) -> Result<Option<Value>> {
    match model.reasoning() {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(effort)) => Ok(Some(serde_json::json!({ "effort": effort }))),
        Some(fields @ Value::Object(_)) => Ok(Some(fields.clone())),
        Some(_) => bail!(
            "Invalid `reasoning` for '{}': give an effort, such as `high`",
            model.id()
        ),
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum InputItem {
    Message {
        role: &'static str,
        content: InputContent,
    },
    Call(CallItem),
    /// Of a reply, unchanged.
    Received(Value),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum CallItem {
    FunctionCall {
        call_id: String,
        name: String,
        /// JSON, as a string.
        arguments: String,
    },
    FunctionCallOutput {
        call_id: String,
        output: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum InputContent {
    Text(String),
    Parts(Vec<InputPart>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum InputPart {
    InputText {
        text: String,
    },
    InputImage {
        image_url: String,
        detail: &'static str,
    },
}

#[derive(Serialize)]
pub(super) struct Tool {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    description: String,
    parameters: JsonSchema,
    /// On by default, it would make all the parameters required.
    strict: bool,
}

impl From<FunctionDeclaration> for Tool {
    fn from(function: FunctionDeclaration) -> Self {
        Self {
            kind: "function",
            name: function.name,
            description: function.description,
            parameters: function.parameters,
            strict: false,
        }
    }
}

pub(super) fn build_items(message: Message, generated_ids: &mut usize) -> Vec<InputItem> {
    let Message { role, content } = message;
    let message = |role: &'static str, content: InputContent| InputItem::Message { role, content };
    match content {
        MessageContent::ToolCalls(calls) => build_tool_exchange(calls, generated_ids),
        // Not in `instructions`: the latest models never cache those.
        content if role == MessageRole::System => match content.to_text() {
            text if text.is_empty() => vec![],
            text => vec![message("developer", InputContent::Text(text))],
        },
        MessageContent::Text(text) if role == MessageRole::Assistant => {
            let (_, answer) = split_thinking(&text);
            build_answer(answer, RECEIVED.find(&[], answer))
        }
        MessageContent::Text(text) => vec![message("user", InputContent::Text(text))],
        MessageContent::Array(parts) => {
            let parts = parts.into_iter().map(build_part).collect();
            vec![message("user", InputContent::Parts(parts))]
        }
    }
}

fn build_answer(text: &str, received: Option<Vec<Value>>) -> Vec<InputItem> {
    match received {
        Some(items) => items.into_iter().map(InputItem::Received).collect(),
        None if text.trim().is_empty() => vec![],
        None => vec![InputItem::Message {
            role: "assistant",
            content: InputContent::Text(text.to_string()),
        }],
    }
}

fn build_tool_exchange(
    calls: MessageContentToolCalls,
    generated_ids: &mut usize,
) -> Vec<InputItem> {
    let MessageContentToolCalls { tool_results, text } = calls;
    // Required, even for the calls of another provider that came without one.
    let ids = tool_results.iter().map(|v| {
        v.call.id.clone().unwrap_or_else(|| {
            *generated_ids += 1;
            format!("call_{generated_ids}")
        })
    });
    let ids: Vec<String> = ids.collect();
    let borrowed: Vec<&str> = ids.iter().map(|v| v.as_str()).collect();
    let received = RECEIVED.find(&borrowed, "");
    let has_calls = received.is_some();
    let mut items = build_answer(split_thinking(&text).1, received);
    let mut outputs = vec![];
    for (result, call_id) in tool_results.into_iter().zip(ids) {
        outputs.push(InputItem::Call(CallItem::FunctionCallOutput {
            call_id: call_id.clone(),
            output: result.output.to_string(),
        }));
        if !has_calls {
            items.push(InputItem::Call(CallItem::FunctionCall {
                call_id,
                name: result.call.name,
                arguments: result.call.arguments.to_string(),
            }));
        }
    }
    items.extend(outputs);
    items
}

fn build_part(part: MessageContentPart) -> InputPart {
    match part {
        MessageContentPart::Text { text } => InputPart::InputText { text },
        MessageContentPart::ImageUrl { image_url } => InputPart::InputImage {
            image_url: image_url.url,
            detail: "auto",
        },
    }
}

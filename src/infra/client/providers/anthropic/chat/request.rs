use crate::domain::client::{
    FunctionDeclaration, JsonSchema, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, MessageRole, Model,
};
use crate::infra::client::providers::helpers::split_data_url;
use crate::infra::client::providers::received::Received;
use crate::infra::client::providers::stream_writer::split_thinking;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub(super) static RECEIVED: Received = Received::new();

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    /// `{type: auto, disable_parallel_tool_use: true}`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_choice: Option<Map<String, Value>>,
    /// `{format: {type: json_schema, schema: ...}}`. The effort is in the `reasoning`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) output_config: Option<Map<String, Value>>,
    /// `{type: ephemeral, ttl: 1h}` keeps the cache for an hour instead of five minutes, and
    /// costs more to write.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) cache_control: Option<Map<String, Value>>,
    /// `auto` or `standard_only`.
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    /// `global` or `us`.
    #[serde(skip_serializing_if = "Option::is_none")]
    inference_geo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Map<String, Value>>,
}

#[derive(Serialize)]
pub struct Request {
    pub(super) model: String,
    pub(super) max_tokens: isize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) system: Option<Vec<SystemBlock>>,
    pub(super) messages: Vec<RequestMessage>,
    pub(super) cache_control: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thinking: Option<Value>,
    #[serde(flatten)]
    pub(super) params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tools: Option<Vec<Tool>>,
}

#[derive(Serialize)]
pub(super) struct SystemBlock {
    #[serde(rename = "type")]
    pub(super) kind: &'static str,
    pub(super) text: String,
    pub(super) cache_control: Map<String, Value>,
}

/// The `thinking` and the effort, from the `reasoning` of the model: an effort, `none`, a
/// number of tokens for the models before Claude 4.6, or the fields of `thinking`.
pub(super) fn read_reasoning(model: &Model) -> Result<(Option<Value>, Option<String>)> {
    let budget = |tokens: &Value| json!({"type": "enabled", "budget_tokens": tokens});
    // PenPen changes what was sent when it loads a toolkit, masks old results or compresses a
    // session. The reasoning that came after would then be an error: it is dropped instead.
    let adaptive = || {
        json!({
            "type": "adaptive",
            "display": "summarized",
            "block_binding": {"prefix_mismatch_behavior": "drop_block"},
        })
    };
    Ok(match model.reasoning() {
        None | Some(Value::Null) => (model.data().supports_reasoning.then(adaptive), None),
        Some(Value::String(effort)) if effort == "none" => {
            (Some(json!({"type": "disabled"})), None)
        }
        Some(Value::String(effort)) => (Some(adaptive()), Some(effort.clone())),
        Some(tokens @ Value::Number(_)) => (Some(budget(tokens)), None),
        Some(Value::Object(fields)) => match (fields.get("type"), fields.get("budget_tokens")) {
            (None, Some(tokens)) => (Some(budget(tokens)), None),
            (Some(_), _) => (Some(json!(fields)), None),
            (None, None) => bail!(
                "Invalid `reasoning` for '{}': give an effort, such as `high`",
                model.id()
            ),
        },
        Some(_) => bail!(
            "Invalid `reasoning` for '{}': give an effort, such as `high`",
            model.id()
        ),
    })
}

#[derive(Serialize)]
pub(super) struct RequestMessage {
    role: &'static str,
    content: Content,
}

impl RequestMessage {
    fn user(content: Content) -> Self {
        Self {
            role: "user",
            content,
        }
    }

    fn assistant(content: Content) -> Self {
        Self {
            role: "assistant",
            content,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<RequestBlock>),
    /// A reply of Claude, unchanged.
    Received(Vec<Value>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RequestBlock {
    Text {
        text: String,
    },
    Image {
        source: ImageSource,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ImageSource {
    Base64 { media_type: String, data: String },
    Url { url: String },
}

#[derive(Serialize)]
pub(super) struct Tool {
    name: String,
    description: String,
    input_schema: JsonSchema,
}

impl From<FunctionDeclaration> for Tool {
    fn from(function: FunctionDeclaration) -> Self {
        Self {
            name: function.name,
            description: function.description,
            input_schema: function.parameters,
        }
    }
}

pub(super) fn build_messages(message: Message, generated_ids: &mut usize) -> Vec<RequestMessage> {
    let Message { role, content } = message;
    match content {
        MessageContent::ToolCalls(calls) => build_tool_exchange(calls, generated_ids),
        MessageContent::Text(text) if role == MessageRole::Assistant => {
            let (_, answer) = split_thinking(&text);
            if answer.trim().is_empty() {
                // It would be refused.
                return vec![];
            }
            let content = match RECEIVED.find(&[], answer) {
                Some(content) => Content::Received(content),
                None => Content::Text(answer.to_string()),
            };
            vec![RequestMessage::assistant(content)]
        }
        MessageContent::Text(text) => vec![RequestMessage::user(Content::Text(text))],
        MessageContent::Array(parts) => {
            let blocks = parts.into_iter().map(build_part).collect();
            vec![RequestMessage::user(Content::Blocks(blocks))]
        }
    }
}

/// All the results of a round go in one message, or Claude learns to call one tool at a time.
fn build_tool_exchange(
    calls: MessageContentToolCalls,
    generated_ids: &mut usize,
) -> Vec<RequestMessage> {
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

    let (_, text) = split_thinking(&text);
    let mut uses = vec![];
    if !text.trim().is_empty() {
        let text = text.to_string();
        uses.push(RequestBlock::Text { text });
    }
    let mut results = vec![];
    for (result, id) in tool_results.into_iter().zip(ids) {
        results.push(RequestBlock::ToolResult {
            tool_use_id: id.clone(),
            is_error: !result.output["error"].is_null(),
            content: result.output.to_string(),
        });
        uses.push(RequestBlock::ToolUse {
            id,
            name: result.call.name,
            input: result.call.arguments,
        });
    }
    vec![
        RequestMessage::assistant(received.map_or(Content::Blocks(uses), Content::Received)),
        RequestMessage::user(Content::Blocks(results)),
    ]
}

fn build_part(part: MessageContentPart) -> RequestBlock {
    match part {
        MessageContentPart::Text { text } => RequestBlock::Text { text },
        MessageContentPart::ImageUrl { image_url } => {
            let source = match split_data_url(&image_url.url) {
                Some((media_type, data)) => ImageSource::Base64 {
                    media_type: media_type.to_string(),
                    data: data.to_string(),
                },
                None => ImageSource::Url { url: image_url.url },
            };
            RequestBlock::Image { source }
        }
    }
}

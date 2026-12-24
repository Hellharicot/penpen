use crate::domain::client::{
    FunctionDeclaration, JsonSchema, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, MessageRole, Model, ToolCall,
};
use crate::infra::client::providers::helpers::split_data_url;
use crate::infra::client::providers::stream_writer::split_thinking;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// What users can set under `params:` in `clients.yaml`. They go in `generationConfig`, but
/// those that have their own place in the request.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Params {
    /// Only sample from the k most likely tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    /// How many tokens an image takes: `MEDIA_RESOLUTION_LOW`, `_MEDIUM` or `_HIGH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    media_resolution: Option<String>,
    /// `{text: {mimeType: APPLICATION_JSON, schema: ...}}`
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Map<String, Value>>,
    /// `{functionCallingConfig: {mode: ANY}}`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_config: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) safety_settings: Option<Vec<Map<String, Value>>>,
    /// `standard`, `flex` or `priority`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) service_tier: Option<String>,
    /// Whether Google logs the requests, over the choice of the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) store: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub(super) contents: Vec<Content>,
    pub(super) generation_config: GenerationConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) system_instruction: Option<SystemInstruction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tools: Option<Vec<Tools>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_config: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) safety_settings: Option<Vec<Map<String, Value>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) store: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GenerationConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thinking_config: Option<ThinkingConfig>,
    #[serde(flatten)]
    pub(super) params: Params,
}

/// The API refuses a level and a budget together.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct ThinkingConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_level: Option<String>,
    /// In tokens, for Gemini 2.5.
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_budget: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_thoughts: Option<bool>,
}

/// The `reasoning` of a model: a level, a budget, or the fields of the API.
pub(super) fn read_reasoning(model: &Model) -> Result<Option<ThinkingConfig>> {
    let mut config = ThinkingConfig {
        include_thoughts: Some(true),
        ..Default::default()
    };
    match model.reasoning() {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(level)) => config.thinking_level = Some(level.to_uppercase()),
        Some(Value::Number(budget)) => config.thinking_budget = budget.as_i64(),
        Some(fields) => {
            config = ThinkingConfig::deserialize(fields).with_context(|| {
                format!(
                    "Invalid `reasoning` for '{}': give a level, such as `high`, or a number of \
                     tokens for Gemini 2.5",
                    model.id()
                )
            })?;
        }
    }
    Ok(Some(config))
}

#[derive(Serialize)]
pub(super) struct SystemInstruction {
    pub(super) parts: Vec<Part>,
}

#[derive(Serialize)]
pub(super) struct Content {
    role: &'static str,
    parts: Vec<Part>,
}

/// Only one of the fields is set, with the signature beside it.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Part {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inline_data: Option<InlineData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    function_call: Option<FunctionCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    function_response: Option<FunctionResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thought_signature: Option<String>,
}

impl Part {
    pub(super) fn text(text: String) -> Self {
        Self {
            text: Some(text),
            ..Default::default()
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InlineData {
    mime_type: String,
    data: String,
}

#[derive(Serialize)]
struct FunctionResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    /// An object.
    response: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Tools {
    pub(super) function_declarations: Vec<Declaration>,
}

#[derive(Serialize)]
pub(super) struct Declaration {
    name: String,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameters: Option<JsonSchema>,
}

/// Gemini rejects parameters whose `properties` are empty.
impl From<FunctionDeclaration> for Declaration {
    fn from(function: FunctionDeclaration) -> Self {
        let has_properties = !function.parameters.is_empty_properties();
        Self {
            name: function.name,
            description: function.description,
            parameters: has_properties.then_some(function.parameters),
        }
    }
}

pub(super) fn build_contents(message: Message) -> Vec<Content> {
    let Message { role, content } = message;
    let role = match role {
        MessageRole::User | MessageRole::Tool => "user",
        _ => "model",
    };
    let parts = match content {
        MessageContent::ToolCalls(calls) => return build_tool_exchange(calls),
        MessageContent::Text(text) if role == "model" => answer_part(&text).into_iter().collect(),
        MessageContent::Text(text) => vec![Part::text(text)],
        MessageContent::Array(parts) => parts.into_iter().map(build_part).collect(),
    };
    // Without parts, it is refused.
    match parts.is_empty() {
        true => vec![],
        false => vec![Content { role, parts }],
    }
}

/// Without the reasoning: it is a summary, and the signatures hold the real one.
fn answer_part(text: &str) -> Option<Part> {
    let (_, answer) = split_thinking(text);
    (!answer.trim().is_empty()).then(|| Part::text(answer.to_string()))
}

/// All the calls, then all the results: Gemini refuses them mixed.
fn build_tool_exchange(calls: MessageContentToolCalls) -> Vec<Content> {
    let mut call_parts: Vec<_> = answer_part(&calls.text).into_iter().collect();
    let mut responses = vec![];
    for result in calls.tool_results {
        let call = result.call;
        responses.push(Part {
            function_response: Some(FunctionResponse {
                id: call.id.clone(),
                name: call.name.clone(),
                response: match result.output {
                    output @ Value::Object(_) => output,
                    output => json!({ "result": output }),
                },
            }),
            ..Default::default()
        });
        call_parts.push(Part {
            function_call: Some(FunctionCall {
                id: call.id,
                name: call.name,
                args: call.arguments,
            }),
            thought_signature: call.thought_signature,
            ..Default::default()
        });
    }
    vec![
        Content {
            role: "model",
            parts: call_parts,
        },
        Content {
            role: "user",
            parts: responses,
        },
    ]
}

fn build_part(part: MessageContentPart) -> Part {
    match part {
        MessageContentPart::Text { text } => Part::text(text),
        MessageContentPart::ImageUrl { image_url } => {
            let (mime_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            Part {
                inline_data: Some(InlineData {
                    mime_type: mime_type.to_string(),
                    data: data.to_string(),
                }),
                ..Default::default()
            }
        }
    }
}

// ---- Request and response ------------------------------------------------------

#[derive(Deserialize, Serialize)]
pub(super) struct FunctionCall {
    /// Gemini 3 and later give one, and want it back with the result.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    /// An object, left out when the function takes nothing.
    #[serde(default)]
    args: Value,
}

impl FunctionCall {
    pub(super) fn into_tool_call(self, thought_signature: Option<String>) -> ToolCall {
        let args = match self.args {
            Value::Null => json!({}),
            args => args,
        };
        ToolCall::new(self.name, args, self.id).with_thought_signature(thought_signature)
    }
}

//! Anthropic's Messages API.
use crate::client::providers::helpers::{reject_network_images, split_data_url};
use crate::client::providers::stream_writer::StreamWriter;
use crate::client::providers::stream_writer::with_thinking;
use crate::client::providers::wire_format::WireFormat;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, FunctionDeclaration, JsonSchema, Message,
    MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolCall,
    extract_system_message,
};
use crate::utils::strip_think_tag;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone)]
pub struct ClaudeFormat;

impl WireFormat for ClaudeFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = StreamState;
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        params: Params,
        model: &Model,
    ) -> Result<Request> {
        let ChatCompletionsData {
            mut messages,
            temperature,
            top_p,
            functions,
            stream,
        } = data;
        reject_network_images(&messages)?;
        let system = extract_system_message(&mut messages);
        let last = messages.len().saturating_sub(1);
        let messages = messages
            .into_iter()
            .enumerate()
            .flat_map(|(i, message)| build_messages(message, i == last))
            .collect();
        // Sampling parameters are not allowed together with thinking.
        let thinking = thinking(model);
        let sampling = |value: Option<f64>| value.filter(|_| thinking.is_none());
        if thinking.is_some() && params.top_k.is_some() {
            bail!("`top_k` cannot be used with thinking (`reasoning.budget_tokens`)");
        }
        Ok(Request {
            model: model.real_name().to_string(),
            messages,
            system,
            max_tokens: model.max_tokens_param(),
            temperature: sampling(temperature),
            top_p: sampling(top_p),
            params,
            thinking,
            stream: stream.then_some(true),
            tools: functions.map(|v| v.into_iter().map(Tool::from).collect()),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let mut texts = vec![];
        let mut thinking = None;
        let mut tool_calls = vec![];
        for block in response.content {
            match block {
                ReplyBlock::Thinking { thinking: text } => thinking = Some(text),
                ReplyBlock::Text { text } if !text.is_empty() => texts.push(text),
                ReplyBlock::ToolUse { id, name, input } => {
                    tool_calls.push(ToolCall::new(name, input, Some(id)));
                }
                _ => {}
            }
        }
        Ok(ChatCompletionsOutput {
            text: with_thinking(thinking.as_deref(), &texts.join("\n\n")),
            tool_calls,
            input_tokens: response.usage.input_tokens,
            output_tokens: response.usage.output_tokens,
            cached_tokens: None,
            ..Default::default()
        })
    }

    fn on_event(
        &self,
        state: &mut StreamState,
        event: Event,
        out: &mut StreamWriter,
    ) -> Result<()> {
        match event {
            Event::MessageStart { message } => {
                state.input_tokens = message.usage.input_tokens.unwrap_or_default();
            }
            Event::ContentBlockStart {
                content_block: StartBlock::ToolUse { id, name },
            } => out.start_tool_call(&id, &name)?,
            Event::ContentBlockDelta { delta } => {
                if let Some(text) = delta.text {
                    out.text(&text)?;
                } else if let Some(text) = delta.thinking {
                    out.thinking(&text)?;
                } else if let Some(arguments) = delta.partial_json {
                    out.tool_arguments(&arguments);
                }
            }
            Event::ContentBlockStop => out.close_thinking()?,
            Event::MessageDelta {
                usage:
                    Some(Usage {
                        output_tokens: Some(output_tokens),
                        ..
                    }),
            } => out.usage(state.input_tokens, 0, output_tokens),
            _ => {}
        }
        Ok(())
    }
}

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    /// Only sample from the k most likely tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    /// Text that stops the generation.
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
}

#[derive(Default)]
pub struct StreamState {
    /// Sent at the start of the stream, reported with the output tokens at its end.
    input_tokens: u64,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    messages: Vec<RequestMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
}

#[derive(Serialize)]
struct RequestMessage {
    role: MessageRole,
    content: Content,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<RequestBlock>),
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
        id: Option<String>,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: Option<String>,
        content: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ImageSource {
    Base64 { media_type: String, data: String },
}

#[derive(Serialize)]
struct Tool {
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

/// One PenPen message, as one or more Claude messages: a tool exchange becomes the
/// assistant's `tool_use` blocks followed by the user's `tool_result` blocks.
fn build_messages(message: Message, is_last: bool) -> Vec<RequestMessage> {
    let Message { role, content } = message;
    let content = match content {
        // Past reasoning is not sent back.
        MessageContent::Text(text) if role.is_assistant() && !is_last => {
            Content::Text(strip_think_tag(&text).into_owned())
        }
        MessageContent::Text(text) => Content::Text(text),
        MessageContent::Array(parts) => {
            Content::Blocks(parts.into_iter().map(build_part).collect())
        }
        MessageContent::ToolCalls(calls) => return build_tool_exchange(calls),
    };
    vec![RequestMessage { role, content }]
}

fn build_tool_exchange(calls: MessageContentToolCalls) -> Vec<RequestMessage> {
    let mut uses = vec![];
    let mut results = vec![];
    // Past reasoning is not sent back.
    let text = strip_think_tag(&calls.text).into_owned();
    if !text.trim().is_empty() {
        uses.push(RequestBlock::Text { text });
    }
    for result in calls.tool_results {
        results.push(RequestBlock::ToolResult {
            tool_use_id: result.call.id.clone(),
            content: result.output.to_string(),
        });
        uses.push(RequestBlock::ToolUse {
            id: result.call.id,
            name: result.call.name,
            input: result.call.arguments,
        });
    }
    vec![
        RequestMessage {
            role: MessageRole::Assistant,
            content: Content::Blocks(uses),
        },
        RequestMessage {
            role: MessageRole::User,
            content: Content::Blocks(results),
        },
    ]
}

fn build_part(part: MessageContentPart) -> RequestBlock {
    match part {
        MessageContentPart::Text { text } => RequestBlock::Text { text },
        MessageContentPart::ImageUrl { image_url } => {
            let (media_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            RequestBlock::Image {
                source: ImageSource::Base64 {
                    media_type: media_type.to_string(),
                    data: data.to_string(),
                },
            }
        }
    }
}

/// Extended thinking of the Claude models.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Thinking {
    Enabled { budget_tokens: u64 },
}

/// From `reasoning: {budget_tokens: n}` in the model's config.
fn thinking(model: &Model) -> Option<Thinking> {
    let budget_tokens = model.reasoning()?.get("budget_tokens")?.as_u64()?;
    Some(Thinking::Enabled { budget_tokens })
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    #[serde(default)]
    content: Vec<ReplyBlock>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ReplyBlock {
    Thinking {
        thinking: String,
    },
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
pub struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

// ---- Stream --------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    MessageStart {
        message: StartMessage,
    },
    ContentBlockStart {
        content_block: StartBlock,
    },
    ContentBlockDelta {
        delta: Delta,
    },
    ContentBlockStop,
    MessageDelta {
        usage: Option<Usage>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub struct StartMessage {
    #[serde(default)]
    usage: Usage,
}

/// Only a tool call needs its start: text and thinking arrive as deltas.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StartBlock {
    ToolUse {
        id: String,
        name: String,
    },
    #[serde(other)]
    Other,
}

/// Holds one of the three, whatever its `type` says.
#[derive(Deserialize)]
pub struct Delta {
    text: Option<String>,
    thinking: Option<String>,
    partial_json: Option<String>,
}

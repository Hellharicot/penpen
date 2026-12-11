//! The Bedrock Converse API.
use super::body::{
    Thinking, input_type, nullable, parse_embeddings, reject_network_images, split_data_url,
    thinking,
};
use super::format::{EmbeddingsFormat, Framing};
use super::wire::WireFormat;
use crate::client::stream_writer::StreamWriter;
use crate::client::thinking::with_thinking;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput,
    FunctionDeclaration, JsonSchema, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, MessageRole, Model, ToolCall, extract_system_message,
};
use crate::utils::strip_think_tag;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct BedrockFormat;

impl WireFormat for BedrockFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = ();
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
            stream: _,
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
        Ok(Request {
            inference_config: InferenceConfig {
                max_tokens: model.max_tokens_param(),
                temperature: sampling(temperature),
                top_p: sampling(top_p),
                params,
            },
            messages,
            system: system.map(|text| vec![SystemText { text }]),
            tool_config: functions.map(|functions| ToolConfig {
                tools: functions.into_iter().map(Tool::from).collect(),
            }),
            additional_model_request_fields: thinking.map(|thinking| AdditionalFields { thinking }),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let mut texts = vec![];
        let mut thinking = None;
        let mut tool_calls = vec![];
        for block in response.output.message.content {
            if let Some(text) = block.text {
                if !text.is_empty() {
                    texts.push(text);
                }
            } else if let Some(text) = block.reasoning_content.reasoning_text.text {
                thinking = Some(text);
            } else {
                tool_calls.extend(block.tool_use.into_tool_call());
            }
        }
        Ok(ChatCompletionsOutput {
            text: with_thinking(thinking.as_deref(), &texts.join("\n\n")),
            tool_calls,
            id: None,
            input_tokens: response.usage.input_tokens,
            output_tokens: response.usage.output_tokens,
            cached_tokens: None,
        })
    }

    fn on_event(&self, _state: &mut (), event: Event, out: &mut StreamWriter) -> Result<()> {
        match event {
            Event::ContentBlockStart { start } => {
                let tool_use = start.tool_use;
                if let (Some(id), Some(name)) = (tool_use.tool_use_id, tool_use.name) {
                    out.start_tool_call(&id, &name)?;
                }
            }
            Event::ContentBlockDelta { delta } => {
                if let Some(text) = delta.text {
                    out.text(&text)?;
                } else if let Some(text) = delta.reasoning_content.text {
                    out.thinking(&text)?;
                } else if let Some(arguments) = delta.tool_use.input {
                    out.tool_arguments(&arguments);
                }
            }
            Event::ContentBlockStop => out.close_thinking()?,
            Event::Metadata { usage } => {
                if let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) {
                    out.usage(input, 0, output);
                }
            }
            Event::Other => {}
        }
        Ok(())
    }

    fn framing(&self) -> Framing {
        Framing::Aws
    }
}

/// What users can set under `params:` in `config.yaml`. They go in `inferenceConfig`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    inference_config: InferenceConfig,
    messages: Vec<RequestMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Vec<SystemText>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_config: Option<ToolConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_model_request_fields: Option<AdditionalFields>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InferenceConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(flatten)]
    params: Params,
}

#[derive(Serialize)]
struct SystemText {
    text: String,
}

#[derive(Serialize)]
struct RequestMessage {
    role: MessageRole,
    content: Vec<Block>,
}

/// Each block is an object with a single field, named after its kind.
#[derive(Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Block {
    Text(String),
    Image {
        format: String,
        source: ImageSource,
    },
    ToolUse {
        tool_use_id: Option<String>,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: Option<String>,
        content: Vec<JsonContent>,
    },
}

#[derive(Serialize)]
struct ImageSource {
    bytes: String,
}

#[derive(Serialize)]
struct JsonContent {
    json: Value,
}

#[derive(Serialize)]
struct ToolConfig {
    tools: Vec<Tool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tool {
    tool_spec: ToolSpec,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolSpec {
    name: String,
    description: String,
    input_schema: InputSchema,
}

#[derive(Serialize)]
struct InputSchema {
    json: JsonSchema,
}

impl From<FunctionDeclaration> for Tool {
    fn from(function: FunctionDeclaration) -> Self {
        Self {
            tool_spec: ToolSpec {
                name: function.name,
                description: function.description,
                input_schema: InputSchema {
                    json: function.parameters,
                },
            },
        }
    }
}

#[derive(Serialize)]
struct AdditionalFields {
    thinking: Thinking,
}

/// One PenPen message, as one or more Bedrock messages: a tool exchange becomes the
/// assistant's `toolUse` blocks followed by the user's `toolResult` blocks.
fn build_messages(message: Message, is_last: bool) -> Vec<RequestMessage> {
    let Message { role, content } = message;
    let content = match content {
        // Past reasoning is not sent back.
        MessageContent::Text(text) if role.is_assistant() && !is_last => {
            vec![Block::Text(strip_think_tag(&text).into_owned())]
        }
        MessageContent::Text(text) => vec![Block::Text(text)],
        MessageContent::Array(parts) => parts.into_iter().map(build_part).collect(),
        MessageContent::ToolCalls(calls) => return build_tool_exchange(calls),
    };
    vec![RequestMessage { role, content }]
}

fn build_tool_exchange(calls: MessageContentToolCalls) -> Vec<RequestMessage> {
    let mut uses = vec![];
    let mut results = vec![];
    if !calls.text.is_empty() {
        uses.push(Block::Text(calls.text));
    }
    for result in calls.tool_results {
        results.push(Block::ToolResult {
            tool_use_id: result.call.id.clone(),
            content: vec![JsonContent {
                json: result.output,
            }],
        });
        uses.push(Block::ToolUse {
            tool_use_id: result.call.id,
            name: result.call.name,
            input: result.call.arguments,
        });
    }
    vec![
        RequestMessage {
            role: MessageRole::Assistant,
            content: uses,
        },
        RequestMessage {
            role: MessageRole::User,
            content: results,
        },
    ]
}

fn build_part(part: MessageContentPart) -> Block {
    match part {
        MessageContentPart::Text { text } => Block::Text(text),
        MessageContentPart::ImageUrl { image_url } => {
            let (mime_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            Block::Image {
                format: mime_type.replace("image/", ""),
                source: ImageSource {
                    bytes: data.to_string(),
                },
            }
        }
    }
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    #[serde(default, deserialize_with = "nullable")]
    output: Output,
    #[serde(default, deserialize_with = "nullable")]
    usage: Usage,
}

#[derive(Default, Deserialize)]
struct Output {
    #[serde(default, deserialize_with = "nullable")]
    message: OutputMessage,
}

#[derive(Default, Deserialize)]
struct OutputMessage {
    #[serde(default, deserialize_with = "nullable")]
    content: Vec<ReplyBlock>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyBlock {
    text: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    reasoning_content: ReasoningContent,
    #[serde(default, deserialize_with = "nullable")]
    tool_use: ToolUse,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReasoningContent {
    #[serde(default, deserialize_with = "nullable")]
    reasoning_text: Text,
}

#[derive(Default, Deserialize)]
struct Text {
    text: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUse {
    tool_use_id: Option<String>,
    name: Option<String>,
    input: Option<Value>,
}

impl ToolUse {
    fn into_tool_call(self) -> Option<ToolCall> {
        let (id, name, input) = (self.tool_use_id?, self.name?, self.input?);
        Some(ToolCall::new(name, input, Some(id)))
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

// ---- Stream --------------------------------------------------------------------

/// The type comes from the AWS frame, see `wire.rs`.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    ContentBlockStart {
        #[serde(default, deserialize_with = "nullable")]
        start: Start,
    },
    ContentBlockDelta {
        #[serde(default, deserialize_with = "nullable")]
        delta: Delta,
    },
    ContentBlockStop,
    Metadata {
        #[serde(default, deserialize_with = "nullable")]
        usage: Usage,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    #[serde(default, deserialize_with = "nullable")]
    tool_use: ToolUse,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delta {
    text: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    reasoning_content: Text,
    #[serde(default, deserialize_with = "nullable")]
    tool_use: ToolInput,
}

#[derive(Default, Deserialize)]
struct ToolInput {
    input: Option<String>,
}

// ---- Embeddings ----------------------------------------------------------------

/// The body of Cohere's embedding models on Bedrock.
pub struct BedrockEmbeddings;

impl EmbeddingsFormat for BedrockEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, _model: &Model) -> Value {
        json!({
            "texts": data.texts,
            "input_type": input_type(data),
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: EmbeddingsOutput,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings)
    }
}

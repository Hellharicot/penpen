//! Cohere's v2 chat API: OpenAI's request, with replies and stream events of its own.
use super::body::{input_type, nullable, parse_embeddings};
use super::format::EmbeddingsFormat;
use super::openai_dialect::{
    ReplyToolCall, RequestMessage, Tool, build_messages, read_tool_calls, tools,
};
use super::wire::WireFormat;
use crate::client::stream_writer::StreamWriter;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Model,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct CohereFormat;

impl WireFormat for CohereFormat {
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
        Ok(Request {
            model: model.real_name().to_string(),
            messages: build_messages(data.messages),
            max_tokens: model.max_tokens_param(),
            temperature: data.temperature,
            p: data.top_p,
            params,
            stream: data.stream.then_some(true),
            tools: data.functions.map(tools),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let ReplyMessage {
            content,
            tool_plan,
            tool_calls,
        } = response.message;
        let tool_calls = read_tool_calls(tool_calls)?;
        let mut text = content.into_iter().next().and_then(|v| v.text);
        // The plan stands for the answer when the model only calls tools.
        if text.as_deref().unwrap_or_default().is_empty() && !tool_calls.is_empty() {
            text = tool_plan;
        }
        let billed = response.usage.billed_units;
        Ok(ChatCompletionsOutput {
            text: text.unwrap_or_default(),
            tool_calls,
            id: response.id,
            input_tokens: billed.input_tokens(),
            output_tokens: billed.output_tokens(),
            cached_tokens: None,
        })
    }

    fn on_event(&self, _state: &mut (), event: Event, out: &mut StreamWriter) -> Result<()> {
        match event {
            Event::ContentDelta { delta } => {
                let text = delta.message.content.text.unwrap_or_default();
                out.text(&text)?
            }
            Event::ToolPlanDelta { delta } => {
                out.text(&delta.message.tool_plan.unwrap_or_default())?
            }
            Event::ToolCallStart { delta } => {
                let call = delta.message.tool_calls;
                if let (Some(id), Some(name)) = (call.id, call.function.name) {
                    out.start_tool_call(&id, &name)?;
                }
            }
            Event::ToolCallDelta { delta } => {
                let arguments = delta.message.tool_calls.function.arguments;
                out.tool_arguments(&arguments.unwrap_or_default())
            }
            Event::MessageEnd { delta } => {
                let billed = delta.usage.billed_units;
                if let (Some(input), Some(output)) = (billed.input_tokens(), billed.output_tokens())
                {
                    out.usage(input, 0, output);
                }
            }
            Event::Other => {}
        }
        Ok(())
    }
}

/// What users can set under `params:` in `config.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    /// Only sample from the k most likely tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    k: Option<u32>,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    messages: Vec<RequestMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    /// `top_p`, under Cohere's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    p: Option<f64>,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    message: ReplyMessage,
    #[serde(default, deserialize_with = "nullable")]
    usage: Usage,
}

#[derive(Default, Deserialize)]
struct ReplyMessage {
    #[serde(default, deserialize_with = "nullable")]
    content: Vec<ContentItem>,
    tool_plan: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<ReplyToolCall>,
}

#[derive(Deserialize)]
struct ContentItem {
    text: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct Usage {
    #[serde(default, deserialize_with = "nullable")]
    billed_units: BilledUnits,
}

/// Cohere may send these as decimals.
#[derive(Default, Deserialize)]
struct BilledUnits {
    input_tokens: Option<f64>,
    output_tokens: Option<f64>,
}

impl BilledUnits {
    fn input_tokens(&self) -> Option<u64> {
        self.input_tokens.map(|v| v as u64)
    }

    fn output_tokens(&self) -> Option<u64> {
        self.output_tokens.map(|v| v as u64)
    }
}

// ---- Stream --------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    ContentDelta {
        #[serde(default, deserialize_with = "nullable")]
        delta: Delta,
    },
    ToolPlanDelta {
        #[serde(default, deserialize_with = "nullable")]
        delta: Delta,
    },
    ToolCallStart {
        #[serde(default, deserialize_with = "nullable")]
        delta: Delta,
    },
    ToolCallDelta {
        #[serde(default, deserialize_with = "nullable")]
        delta: Delta,
    },
    MessageEnd {
        #[serde(default, deserialize_with = "nullable")]
        delta: EndDelta,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
pub struct Delta {
    #[serde(default, deserialize_with = "nullable")]
    message: DeltaMessage,
}

#[derive(Default, Deserialize)]
struct DeltaMessage {
    #[serde(default, deserialize_with = "nullable")]
    content: DeltaContent,
    tool_plan: Option<String>,
    /// One call, not a list.
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: DeltaCall,
}

#[derive(Default, Deserialize)]
struct DeltaContent {
    text: Option<String>,
}

#[derive(Default, Deserialize)]
struct DeltaCall {
    id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    function: DeltaFunction,
}

#[derive(Default, Deserialize)]
struct DeltaFunction {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct EndDelta {
    #[serde(default, deserialize_with = "nullable")]
    usage: Usage,
}

// ---- Embeddings ----------------------------------------------------------------

pub struct CohereEmbeddings;

impl EmbeddingsFormat for CohereEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        json!({
            "model": model.real_name(),
            "texts": data.texts,
            "input_type": input_type(data),
            "embedding_types": ["float"],
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: Vectors,
        }
        #[derive(Deserialize)]
        struct Vectors {
            float: EmbeddingsOutput,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings.float)
    }
}

//! OpenAI's chat completions API, also spoken by many other servers.
use super::body::{nullable, parse_embeddings};
use super::format::{EmbeddingsFormat, RerankFormat};
use super::openai_dialect::{
    DeltaToolCall, INCLUDE_USAGE, ReplyToolCall, RequestMessage, Stop, StreamOptions, Tool,
    ToolCallDeltas, Usage, build_messages, read_tool_calls, text, tools,
};
use super::wire::WireFormat;
use crate::client::stream_writer::StreamWriter;
use crate::client::thinking::with_thinking;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Model,
    RerankData, RerankOutput,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone)]
pub struct OpenAiFormat {
    /// Asks for token usage at the end of a stream. Not every server that speaks this
    /// format accepts the option.
    pub stream_usage: bool,
}

impl WireFormat for OpenAiFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = ToolCallDeltas;
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        params: Params,
        model: &Model,
    ) -> Result<Request> {
        let max_tokens = model.max_tokens_param();
        let use_max_completion_tokens = model.data().use_max_completion_tokens;
        Ok(Request {
            model: model.real_name().to_string(),
            messages: build_messages(data.messages),
            max_tokens: max_tokens.filter(|_| !use_max_completion_tokens),
            max_completion_tokens: max_tokens.filter(|_| use_max_completion_tokens),
            temperature: data.temperature,
            top_p: data.top_p,
            params,
            stream: data.stream.then_some(true),
            stream_options: (data.stream && self.stream_usage).then_some(INCLUDE_USAGE),
            tools: data.functions.map(tools),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let choice = response.choices.into_iter().next();
        let message = choice.map(|v| v.message).unwrap_or_default();
        let thinking = text(&message.reasoning_content)
            .or_else(|| text(&message.reasoning))
            .map(|v| v.trim())
            .filter(|v| !v.is_empty());
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text: with_thinking(thinking, text(&message.content).unwrap_or_default()),
            tool_calls: read_tool_calls(message.tool_calls)?,
            id: response.id,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            cached_tokens: usage.cached_tokens(),
        })
    }

    fn on_event(
        &self,
        calls: &mut ToolCallDeltas,
        event: Event,
        out: &mut StreamWriter,
    ) -> Result<()> {
        if let Some(usage) = event.usage {
            usage.write(out);
        }
        let delta = event.choices.into_iter().next().map(|v| v.delta);
        let delta = delta.unwrap_or_default();
        if let Some(content) = text(&delta.content).filter(|v| !v.is_empty()) {
            out.text(content)?;
        } else if let Some(reasoning) = text(&delta.reasoning_content).or(text(&delta.reasoning)) {
            out.thinking(reasoning)?;
        }
        for piece in delta.tool_calls {
            out.close_thinking()?;
            calls.push(piece);
        }
        Ok(())
    }

    fn on_end(&self, calls: &mut ToolCallDeltas, out: &mut StreamWriter) -> Result<()> {
        calls.finish(out)
    }
}

/// What users can set under `params:` in `config.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<Stop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    /// Token id to bias, from -100 to 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    logit_bias: Option<Map<String, Value>>,
    /// For reasoning models: `minimal`, `low`, `medium` or `high`.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    messages: Vec<RequestMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<isize>,
    /// Replaces `max_tokens` on newer OpenAI models.
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    choices: Vec<Choice>,
    #[serde(default, deserialize_with = "nullable")]
    usage: Usage,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default, deserialize_with = "nullable")]
    message: ReplyMessage,
}

#[derive(Default, Deserialize)]
struct ReplyMessage {
    content: Option<Value>,
    /// Reasoning, under one name or the other depending on the server.
    reasoning_content: Option<Value>,
    reasoning: Option<Value>,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<ReplyToolCall>,
}

// ---- Stream --------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Event {
    #[serde(default, deserialize_with = "nullable")]
    choices: Vec<StreamChoice>,
    /// In the last event only, when asked for.
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default, deserialize_with = "nullable")]
    delta: Delta,
}

#[derive(Default, Deserialize)]
struct Delta {
    content: Option<Value>,
    reasoning_content: Option<Value>,
    reasoning: Option<Value>,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<DeltaToolCall>,
}

// ---- Embeddings and rerank -----------------------------------------------------

pub struct OpenAiEmbeddings;

impl EmbeddingsFormat for OpenAiEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        json!({
            "input": data.texts,
            "model": model.real_name()
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            data: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            embedding: Vec<f32>,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.data.into_iter().map(|v| v.embedding).collect())
    }
}

/// The rerank API that Cohere introduced and most providers copied.
pub struct CommonRerank;

impl RerankFormat for CommonRerank {
    fn build_body(&self, data: &RerankData, model: &Model) -> Value {
        let mut body = json!({
            "model": model.real_name(),
            "query": data.query,
            "documents": data.documents,
        });
        let limit = match model.client_name().starts_with("voyageai") {
            true => "top_k",
            false => "top_n",
        };
        body[limit] = data.top_n.into();
        body
    }

    fn parse_reply(&self, mut reply: Value) -> Result<RerankOutput> {
        let field = match reply["results"].is_null() {
            true => "data",
            false => "results",
        };
        serde_json::from_value(reply[field].take()).context("Invalid rerank data")
    }
}

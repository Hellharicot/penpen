//! The chat completions API of OpenAI, for the other servers that speak it, more or less: what
//! they do differently is accepted in replies.
use super::messages::{
    DeltaToolCall, INCLUDE_USAGE, ReplyToolCall, RequestMessage, Stop, StreamOptions, Tool,
    ToolCallDeltas, Usage, build_messages, read_tool_calls, text, tools,
};
use crate::domain::client::{ChatCompletionsData, ChatCompletionsOutput, Model};
use crate::infra::client::providers::helpers::nullable;
use crate::infra::client::providers::stream_writer::StreamWriter;
use crate::infra::client::providers::stream_writer::with_thinking;
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone)]
pub struct ChatFormat;

impl WireFormat for ChatFormat {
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
        Ok(Request {
            model: model.real_name().to_string(),
            messages: build_messages(data.messages),
            max_tokens: model.max_tokens_param(),
            reasoning_effort: read_effort(model)?,
            temperature: data.temperature,
            top_p: data.top_p,
            params,
            stream: data.stream.then_some(true),
            stream_options: data.stream.then_some(INCLUDE_USAGE),
            tools: data.functions.map(tools),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let choice = response.choices.into_iter().next().unwrap_or_default();
        let is_cut = choice.finish_reason.as_deref() == Some("length");
        let message = choice.message;
        let thinking = text(&message.reasoning_content)
            .or_else(|| text(&message.reasoning))
            .map(|v| v.trim())
            .filter(|v| !v.is_empty());
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text: with_thinking(thinking, text(&message.content).unwrap_or_default()),
            tool_calls: read_tool_calls(message.tool_calls, is_cut)?,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            cached_tokens: usage.cached_tokens(),
            cache_write_extra: 0,
            is_cut,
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
        if let Some(message) = event.error.as_ref().and_then(|v| v["message"].as_str()) {
            bail!("{message}");
        }
        let choice = event.choices.into_iter().next().unwrap_or_default();
        if choice.finish_reason.as_deref() == Some("length") {
            out.cut();
            calls.is_cut = true;
        }
        let delta = choice.delta;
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

/// What users can set under `params:` in `clients.yaml`.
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
}

/// The `reasoning` of a model.
fn read_effort(model: &Model) -> Result<Option<String>> {
    match model.reasoning() {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(effort)) => Ok(Some(effort.clone())),
        Some(_) => bail!(
            "Invalid `reasoning` for '{}': give an effort, such as `high`",
            model.id()
        ),
    }
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    messages: Vec<RequestMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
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
    #[serde(default, deserialize_with = "nullable")]
    choices: Vec<Choice>,
    #[serde(default, deserialize_with = "nullable")]
    usage: Usage,
}

#[derive(Default, Deserialize)]
struct Choice {
    #[serde(default, deserialize_with = "nullable")]
    message: ReplyMessage,
    finish_reason: Option<String>,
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
    /// In the last event only.
    usage: Option<Usage>,
    /// When a stream fails after its start.
    error: Option<Value>,
}

#[derive(Default, Deserialize)]
struct StreamChoice {
    #[serde(default, deserialize_with = "nullable")]
    delta: Delta,
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    content: Option<Value>,
    reasoning_content: Option<Value>,
    reasoning: Option<Value>,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<DeltaToolCall>,
}

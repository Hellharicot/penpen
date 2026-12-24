use super::request::RECEIVED;
use crate::domain::client::ToolCall;
use crate::infra::client::providers::helpers::nullable;
use crate::infra::client::providers::stream_writer::read_arguments;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub struct Response {
    status: Option<String>,
    error: Option<ResponseError>,
    incomplete_details: Option<IncompleteDetails>,
    /// Kept as it is, to be sent back.
    #[serde(default)]
    pub(super) output: Vec<Value>,
    #[serde(default, deserialize_with = "nullable")]
    pub(super) usage: Usage,
}

#[derive(Deserialize)]
struct IncompleteDetails {
    reason: Option<String>,
}

#[derive(Deserialize)]
pub struct ResponseError {
    code: Option<String>,
    message: String,
}

impl ResponseError {
    pub(super) fn describe(&self) -> anyhow::Error {
        let code = self.code.as_deref().unwrap_or("error");
        // As when the request is refused at once, so that it is tried again.
        let status = match code {
            "server_error" => " (status: 500)",
            _ => "",
        };
        anyhow::anyhow!("{} (code: {code}){status}", self.message)
    }
}

impl Response {
    /// Whether the answer stopped at a limit.
    pub(super) fn is_cut(&self) -> Result<bool> {
        if let Some(error) = &self.error {
            return Err(error.describe());
        }
        match self.status.as_deref() {
            Some("incomplete") => {
                let details = self.incomplete_details.as_ref();
                if details.and_then(|v| v.reason.as_deref()) == Some("content_filter") {
                    bail!("OpenAI stopped the answer (content_filter)");
                }
                Ok(true)
            }
            Some(status @ ("failed" | "cancelled")) => bail!("OpenAI did not answer ({status})"),
            _ => Ok(false),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Usage {
    /// All of them.
    pub(super) input_tokens: u64,
    #[serde(deserialize_with = "nullable")]
    pub(super) input_tokens_details: InputDetails,
    /// With the reasoning.
    pub(super) output_tokens: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct InputDetails {
    pub(super) cached_tokens: u64,
    /// Only the models since GPT-5.6 have a price for it.
    cache_write_tokens: u64,
    #[serde(deserialize_with = "nullable")]
    cache_write_tokens_details: CacheWriteDetails,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CacheWriteDetails {
    ttl_12h_tokens: u64,
}

impl Usage {
    /// Writing for 12 hours costs 2.5 times the price of the input, and 1.25 times for 30
    /// minutes.
    pub(super) fn cache_write_extra(&self) -> u64 {
        let details = &self.input_tokens_details;
        let long = details.cache_write_tokens_details.ttl_12h_tokens;
        long * 3 / 2 + details.cache_write_tokens.saturating_sub(long) / 4
    }
}

/// Those of a list of parts. A refusal is an answer too.
pub(super) fn texts(parts: &Value) -> impl Iterator<Item = &str> {
    let parts = parts.as_array().into_iter().flatten();
    let texts = parts.filter_map(|v| v["text"].as_str().or(v["refusal"].as_str()));
    texts.filter(|v| !v.is_empty())
}

pub(super) fn answer(output: &[Value]) -> String {
    let messages = output.iter().filter(|v| v["type"] == "message");
    let messages = messages.map(|v| texts(&v["content"]).collect::<String>());
    let messages: Vec<_> = messages.filter(|v| !v.is_empty()).collect();
    messages.join("\n\n")
}

/// The calls of a whole reply, which is kept to be sent back.
pub(super) fn finish(mut output: Vec<Value>, is_cut: bool) -> Result<Vec<ToolCall>> {
    let calls = output.iter().filter(|v| v["type"] == "function_call");
    let calls = calls.map(|v| {
        let text = |field: &str| v[field].as_str().unwrap_or_default();
        let arguments = match v["status"].as_str() {
            Some("incomplete") if is_cut => None,
            _ => Some(read_arguments(text("name"), text("arguments"), is_cut)),
        };
        let arguments = arguments.context("The model reached its limit while calling a tool")??;
        let id = Some(text("call_id").to_string());
        Ok(ToolCall::new(text("name").to_string(), arguments, id))
    });
    let calls = calls.collect::<Result<Vec<_>>>()?;
    let ids: Vec<&str> = calls.iter().filter_map(|v| v.id.as_deref()).collect();
    let text = answer(&output);
    let items = output.iter_mut().filter(|v| v["type"] == "function_call");
    for (item, call) in items.zip(&calls) {
        if call.arguments.is_string() {
            // The API refuses them back as they came.
            item["arguments"] = "{}".into();
        }
    }
    RECEIVED.keep(&ids, &text, output);
    Ok(calls)
}

// ---- Stream --------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(
        rename = "response.output_text.delta",
        alias = "response.refusal.delta"
    )]
    Text { delta: String, output_index: u64 },
    #[serde(rename = "response.reasoning_summary_part.added")]
    SummaryPart,
    #[serde(rename = "response.reasoning_summary_text.delta")]
    Summary { delta: String },
    #[serde(rename = "response.output_item.done")]
    ItemDone { item: Value },
    #[serde(
        rename = "response.completed",
        alias = "response.incomplete",
        alias = "response.failed"
    )]
    End { response: Response },
    #[serde(rename = "error")]
    Error(ResponseError),
    #[serde(other)]
    Other,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent SSE stream parser state flags"
)]
#[derive(Default)]
pub struct StreamState {
    pub(super) output: Vec<Value>,
    /// The index of the message that is coming.
    pub(super) message: Option<u64>,
    pub(super) has_summary: bool,
    /// Between two parts of the summary.
    pub(super) needs_blank_line: bool,
    pub(super) is_ended: bool,
    pub(super) is_cut: bool,
}

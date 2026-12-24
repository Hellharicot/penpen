use super::request::RECEIVED;
use crate::domain::client::ToolCall;
use crate::infra::client::providers::helpers::nullable;
use crate::infra::client::providers::stream_writer::{StreamWriter, parse_arguments};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct Response {
    /// Kept as they are, to be sent back.
    pub(super) content: Vec<Value>,
    #[serde(flatten)]
    pub(super) stop: Stop,
    #[serde(default)]
    pub(super) usage: Usage,
}

#[derive(Deserialize)]
pub struct Stop {
    stop_reason: Option<String>,
    /// For a refusal.
    stop_details: Option<Value>,
}

impl Stop {
    /// Whether the answer stopped at a limit.
    pub(super) fn is_cut(&self) -> Result<bool> {
        match self.stop_reason.as_deref() {
            Some("max_tokens" | "model_context_window_exceeded") => Ok(true),
            Some("refusal") => {
                let details = self.stop_details.as_ref();
                let detail = |name: &str| details.and_then(|v| v[name].as_str());
                let category = detail("category").map(|v| format!(" ({v})"));
                let explanation = detail("explanation").map(|v| format!(": {v}"));
                bail!(
                    "Claude refused to answer{}{}",
                    category.unwrap_or_default(),
                    explanation.unwrap_or_default()
                )
            }
            _ => Ok(false),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Without what was read from the cache, or written to it.
    input_tokens: u64,
    #[serde(deserialize_with = "nullable")]
    cache_creation_input_tokens: u64,
    #[serde(deserialize_with = "nullable")]
    pub(super) cache_read_input_tokens: u64,
    /// What was written, by how long it is kept.
    #[serde(deserialize_with = "nullable")]
    cache_creation: CacheCreation,
    pub(super) output_tokens: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CacheCreation {
    ephemeral_1h_input_tokens: u64,
}

impl Usage {
    pub(super) fn all_input_tokens(&self) -> u64 {
        self.input_tokens + self.cache_creation_input_tokens + self.cache_read_input_tokens
    }

    /// Writing for an hour costs twice the price of the input, and 1.25 times for five minutes.
    pub(super) fn cache_write_extra(&self) -> u64 {
        let long = self.cache_creation.ephemeral_1h_input_tokens;
        long + self.cache_creation_input_tokens.saturating_sub(long) / 4
    }
}

/// The calls of a whole reply, which is kept to be sent back.
pub(super) fn finish(mut content: Vec<Value>, is_cut: bool) -> Result<Vec<ToolCall>> {
    let is_call = |v: &&Value| v["type"] == "tool_use";
    if is_cut && content.last().as_ref().is_some_and(is_call) {
        // Its arguments can look complete.
        bail!("The model reached its limit while calling a tool");
    }
    let text = |v: &Value, field: &str| v[field].as_str().unwrap_or_default().to_string();
    let calls: Vec<ToolCall> = content
        .iter()
        .filter(is_call)
        .map(|v| ToolCall::new(text(v, "name"), v["input"].clone(), Some(text(v, "id"))))
        .collect();
    let ids: Vec<&str> = calls.iter().filter_map(|v| v.id.as_deref()).collect();
    let texts = content.iter().filter(|v| v["type"] == "text");
    let answer: String = texts.map(|v| text(v, "text")).collect();
    for block in content.iter_mut().filter(|v| v["type"] == "tool_use") {
        if block["input"].is_string() {
            // The API refuses them back as they came.
            block["input"] = json!({});
        }
    }
    RECEIVED.keep(&ids, &answer, content);
    Ok(calls)
}

// ---- Stream --------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    MessageStart {
        message: StartMessage,
    },
    ContentBlockStart {
        content_block: Value,
    },
    ContentBlockDelta {
        delta: Delta,
    },
    ContentBlockStop,
    MessageDelta {
        delta: Stop,
        #[serde(default)]
        usage: Usage,
    },
    Error {
        error: StreamError,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub struct StartMessage {
    #[serde(default)]
    pub(super) usage: Usage,
}

#[derive(Deserialize)]
pub struct StreamError {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) message: String,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
pub enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(rename = "signature_delta")]
    Signature { signature: String },
    #[serde(rename = "input_json_delta")]
    InputJson { partial_json: String },
    #[serde(other)]
    Other,
}

/// The reply being put back together.
#[derive(Default)]
pub struct StreamState {
    pub(super) content: Vec<Value>,
    /// The arguments of the call that is coming.
    arguments: String,
    /// Between two blocks of reasoning.
    pub(super) needs_blank_line: bool,
    pub(super) usage: Usage,
    pub(super) is_cut: bool,
}

impl StreamState {
    pub(super) fn on_delta(&mut self, delta: Delta, out: &mut StreamWriter) -> Result<()> {
        let Some(block) = self.content.last_mut() else {
            return Ok(());
        };
        let mut append = |field: &str, more: &str| {
            let text = block[field].as_str().unwrap_or_default();
            block[field] = format!("{text}{more}").into();
        };
        match delta {
            Delta::Text { text } => {
                append("text", &text);
                out.text(&text)?;
            }
            Delta::Thinking { thinking } => {
                append("thinking", &thinking);
                if !thinking.is_empty() && std::mem::take(&mut self.needs_blank_line) {
                    out.thinking("\n\n")?;
                }
                out.thinking(&thinking)?;
            }
            Delta::Signature { signature } => append("signature", &signature),
            Delta::InputJson { partial_json } => self.arguments.push_str(&partial_json),
            Delta::Other => {}
        }
        Ok(())
    }

    pub(super) fn on_block_end(&mut self) -> Result<()> {
        let arguments = std::mem::take(&mut self.arguments);
        if let Some(block) = self.content.last_mut().filter(|v| v["type"] == "tool_use") {
            let name = block["name"].as_str().unwrap_or_default();
            // Not whole when the answer is cut, which is only known at its end.
            block["input"] = match parse_arguments(name, &arguments) {
                Ok(input) => input,
                Err(_) => Value::String(arguments),
            };
        }
        Ok(())
    }
}

//! Claude's Messages API: https://platform.claude.com/docs/en/api/messages
use super::models;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, FunctionDeclaration, JsonSchema, Message,
    MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolCall,
    extract_system_message,
};
use crate::infra::client::providers::helpers::{nullable, split_data_url};
use crate::infra::client::providers::provider::{ApiKeyProvider, Auth};
use crate::infra::client::providers::received::Received;
use crate::infra::client::providers::stream_writer::{
    StreamWriter, parse_arguments, split_thinking, with_thinking,
};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const CLAUDE: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.anthropic.com/v1"),
    other_key_variable: Some("ANTHROPIC_API_KEY"),
    auth: Auth::Header("x-api-key"),
    headers: &[
        ("anthropic-version", "2026-10-21"),
        // For `block_binding`.
        ("anthropic-beta", "thinking-binding-controls-2026-08-01"),
    ],
    models: Some(&models::MODELS),
    chat_path: "/messages",
    ..ApiKeyProvider::new("claude", &ClaudeFormat)
};

/// The API requires a limit. All the models still served can write this much.
const DEFAULT_MAX_TOKENS: isize = 64_000;

static RECEIVED: Received = Received::new();

#[derive(Clone)]
pub struct ClaudeFormat;

impl WireFormat for ClaudeFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = StreamState;
    type Params = Params;

    /// The temperature and `top_p` are left out: the API refuses them.
    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let mut messages = data.messages;
        let system = extract_system_message(&mut messages).filter(|v| !v.is_empty());
        let tools = data.functions.filter(|v| !v.is_empty());
        if tools.is_none() {
            // About the tools of the request.
            params.tool_choice = None;
        }
        let (thinking, effort) = read_reasoning(model)?;
        if let Some(effort) = effort {
            let config = params.output_config.get_or_insert_default();
            config.insert("effort".into(), effort.into());
        }
        // Claude caches nothing unless asked: here, all that is sent. The end moves at each
        // request, so the start has its own mark, for what begins with the same instructions.
        let cache_control = params.cache_control.take().unwrap_or_else(|| {
            let default = [("type".to_string(), json!("ephemeral"))];
            default.into_iter().collect()
        });
        let mut generated_ids = 0;
        let messages = messages.into_iter();
        let messages = messages.flat_map(|v| build_messages(v, &mut generated_ids));
        Ok(Request {
            model: model.real_name().to_string(),
            max_tokens: model.max_output_tokens().unwrap_or(DEFAULT_MAX_TOKENS),
            system: system.map(|text| {
                vec![SystemBlock {
                    kind: "text",
                    text,
                    cache_control: cache_control.clone(),
                }]
            }),
            messages: messages.collect(),
            cache_control,
            thinking,
            params,
            stream: data.stream.then_some(true),
            tools: tools.map(|v| v.into_iter().map(Tool::from).collect()),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let is_cut = response.stop.is_cut()?;
        let texts = |kind: &str, field: &str| -> Vec<&str> {
            let blocks = response.content.iter().filter(|v| v["type"] == kind);
            let texts = blocks.filter_map(|v| v[field].as_str());
            texts.filter(|v| !v.is_empty()).collect()
        };
        let thinking = texts("thinking", "thinking").join("\n\n");
        let text = texts("text", "text").concat();
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.as_str()).filter(|v| !v.is_empty()), &text),
            tool_calls: finish(response.content, is_cut)?,
            input_tokens: Some(usage.all_input_tokens()),
            output_tokens: Some(usage.output_tokens),
            cached_tokens: Some(usage.cache_read_input_tokens),
            cache_write_extra: usage.cache_write_extra(),
            is_cut,
        })
    }

    fn on_event(
        &self,
        state: &mut StreamState,
        event: Event,
        out: &mut StreamWriter,
    ) -> Result<()> {
        match event {
            Event::MessageStart { message } => state.usage = message.usage,
            Event::ContentBlockStart { content_block } => {
                let is_thinking = |v: &Value| v["type"] == "thinking";
                if is_thinking(&content_block) && state.content.last().is_some_and(is_thinking) {
                    state.needs_blank_line = true;
                }
                state.content.push(content_block);
            }
            Event::ContentBlockDelta { delta } => state.on_delta(delta, out)?,
            Event::ContentBlockStop => state.on_block_end()?,
            Event::MessageDelta { delta, usage } => {
                out.usage(
                    state.usage.all_input_tokens(),
                    state.usage.cache_read_input_tokens,
                    usage.output_tokens,
                );
                out.cache_write(state.usage.cache_write_extra());
                if delta.is_cut()? {
                    state.is_cut = true;
                    out.cut();
                }
            }
            Event::Error { error } => {
                // As when the request is refused at once, so that it is tried again.
                let status = match error.kind.as_str() {
                    "overloaded_error" => " (status: 529)",
                    "api_error" => " (status: 500)",
                    _ => "",
                };
                bail!("{} (type: {}){status}", error.message, error.kind);
            }
            Event::Other => {}
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        for call in finish(std::mem::take(&mut state.content), state.is_cut)? {
            out.tool_call(call)?;
        }
        Ok(())
    }
}

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    /// `{type: auto, disable_parallel_tool_use: true}`
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Map<String, Value>>,
    /// `{format: {type: json_schema, schema: ...}}`. The effort is in the `reasoning`.
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<Map<String, Value>>,
    /// `{type: ephemeral, ttl: 1h}` keeps the cache for an hour instead of five minutes, and
    /// costs more to write.
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<Map<String, Value>>,
    /// `auto` or `standard_only`.
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    /// `global` or `us`.
    #[serde(skip_serializing_if = "Option::is_none")]
    inference_geo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Map<String, Value>>,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    max_tokens: isize,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Vec<SystemBlock>>,
    messages: Vec<RequestMessage>,
    cache_control: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Value>,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
}

#[derive(Serialize)]
struct SystemBlock {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
    cache_control: Map<String, Value>,
}

/// The `thinking` and the effort, from the `reasoning` of the model: an effort, `none`, a
/// number of tokens for the models before Claude 4.6, or the fields of `thinking`.
fn read_reasoning(model: &Model) -> Result<(Option<Value>, Option<String>)> {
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
struct RequestMessage {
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

fn build_messages(message: Message, generated_ids: &mut usize) -> Vec<RequestMessage> {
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

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    /// Kept as they are, to be sent back.
    content: Vec<Value>,
    #[serde(flatten)]
    stop: Stop,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
pub struct Stop {
    stop_reason: Option<String>,
    /// For a refusal.
    stop_details: Option<Value>,
}

impl Stop {
    /// Whether the answer stopped at a limit.
    fn is_cut(&self) -> Result<bool> {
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
    cache_read_input_tokens: u64,
    /// What was written, by how long it is kept.
    #[serde(deserialize_with = "nullable")]
    cache_creation: CacheCreation,
    output_tokens: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CacheCreation {
    ephemeral_1h_input_tokens: u64,
}

impl Usage {
    fn all_input_tokens(&self) -> u64 {
        self.input_tokens + self.cache_creation_input_tokens + self.cache_read_input_tokens
    }

    /// Writing for an hour costs twice the price of the input, and 1.25 times for five minutes.
    fn cache_write_extra(&self) -> u64 {
        let long = self.cache_creation.ephemeral_1h_input_tokens;
        long + self.cache_creation_input_tokens.saturating_sub(long) / 4
    }
}

/// The calls of a whole reply, which is kept to be sent back.
fn finish(mut content: Vec<Value>, is_cut: bool) -> Result<Vec<ToolCall>> {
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
    usage: Usage,
}

#[derive(Deserialize)]
pub struct StreamError {
    #[serde(rename = "type")]
    kind: String,
    message: String,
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
    content: Vec<Value>,
    /// The arguments of the call that is coming.
    arguments: String,
    /// Between two blocks of reasoning.
    needs_blank_line: bool,
    usage: Usage,
    is_cut: bool,
}

impl StreamState {
    fn on_delta(&mut self, delta: Delta, out: &mut StreamWriter) -> Result<()> {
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

    fn on_block_end(&mut self) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::ClaudeFormat;
    use crate::base::create_abort_signal;
    use crate::domain::client::{
        ChatCompletionsData, ChatCompletionsOutput, ImageUrl, Message, MessageContent,
        MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolCall, ToolResult,
    };
    use crate::infra::client::SseHandler;
    use crate::infra::client::providers::stream_writer::StreamWriter;
    use crate::infra::client::providers::wire_format::ChatFormat;

    use anyhow::Result;
    use pretty_assertions::assert_eq;
    use serde_json::{Map, Value, json};
    use tokio::sync::mpsc::unbounded_channel;

    fn text(role: MessageRole, text: &str) -> Message {
        Message::new(role, MessageContent::Text(text.into()))
    }

    fn model(reasoning: Value, supports_reasoning: bool) -> Model {
        let mut model = Model::new("claude", "opus");
        model.data_mut().reasoning = Some(reasoning).filter(|v| !v.is_null());
        model.data_mut().supports_reasoning = supports_reasoning;
        model
    }

    fn body(messages: Vec<Message>, model: &Model, params: Value) -> Result<Value> {
        let data = ChatCompletionsData {
            messages,
            temperature: Some(0.5),
            top_p: Some(0.5),
            functions: None,
            stream: false,
        };
        let params: Map<String, Value> = serde_json::from_value(params)?;
        ClaudeFormat.build_body(data, &params, model)
    }

    fn stream(events: Vec<Value>) -> Result<ChatCompletionsOutput> {
        let (tx, _rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut parser = ClaudeFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        for event in events {
            parser.on_event(&event, &mut writer)?;
        }
        parser.on_end(&mut writer)?;
        writer.finish()?;
        Ok(handler.into_output())
    }

    /// A block as a stream sends it.
    fn block(start: Value, deltas: &[Value]) -> Vec<Value> {
        let mut events = vec![json!({"type": "content_block_start", "content_block": start})];
        let deltas = deltas.iter();
        events.extend(deltas.map(|v| json!({"type": "content_block_delta", "delta": v})));
        events.push(json!({"type": "content_block_stop"}));
        events
    }

    fn end(reason: &str) -> Value {
        json!({"type": "message_delta", "delta": {"stop_reason": reason}, "usage": {"output_tokens": 9}})
    }

    #[test]
    fn replies_go_back_as_they_came() {
        let events = [
            block(
                json!({"type": "thinking", "thinking": "", "signature": ""}),
                &[
                    json!({"type": "thinking_delta", "thinking": "h"}),
                    json!({"type": "thinking_delta", "thinking": "m"}),
                    json!({"type": "signature_delta", "signature": "sig"}),
                ],
            ),
            block(json!({"type": "redacted_thinking", "data": "secret"}), &[]),
            block(
                json!({"type": "text", "text": ""}),
                &[json!({"type": "text_delta", "text": "Let me see."})],
            ),
            block(
                json!({"type": "tool_use", "id": "back-1", "name": "read", "input": {}}),
                &[
                    json!({"type": "input_json_delta", "partial_json": "{\"path\":"}),
                    json!({"type": "input_json_delta", "partial_json": "\"a\"}"}),
                ],
            ),
            block(
                json!({"type": "tool_use", "id": "back-2", "name": "now", "input": {}}),
                &[],
            ),
            vec![end("tool_use")],
        ];
        let output = stream(events.concat()).unwrap();
        assert_eq!(output.text, "<think>\nhm\n</think>\n\nLet me see.");
        let last = json!({"content": [
            {"type": "thinking", "thinking": "", "signature": "end"},
            {"type": "text", "text": "All is "},
            {"type": "text", "text": "well here."},
        ], "stop_reason": "end_turn"});
        let answer = ClaudeFormat.parse_reply(&last).unwrap();
        assert_eq!(answer.text, "All is well here.");

        let results = output.tool_calls.into_iter();
        let results = results
            .map(|v| ToolResult::new(v, json!({"error": "no"})))
            .collect();
        let calls = MessageContentToolCalls::new(results, output.text);
        let messages = vec![
            text(MessageRole::User, "go"),
            Message::new(MessageRole::Tool, MessageContent::ToolCalls(calls)),
            text(MessageRole::Assistant, &answer.text),
        ];
        let body = body(messages, &model(json!(null), true), json!({})).unwrap();
        assert_eq!(
            body["messages"],
            json!([
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hm", "signature": "sig"},
                    {"type": "redacted_thinking", "data": "secret"},
                    {"type": "text", "text": "Let me see."},
                    {"type": "tool_use", "id": "back-1", "name": "read", "input": {"path": "a"}},
                    {"type": "tool_use", "id": "back-2", "name": "now", "input": {}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "back-1", "content": "{\"error\":\"no\"}", "is_error": true},
                    {"type": "tool_result", "tool_use_id": "back-2", "content": "{\"error\":\"no\"}", "is_error": true},
                ]},
                {"role": "assistant", "content": last["content"]},
            ])
        );
    }

    #[test]
    fn what_others_said_goes_without_its_reasoning() {
        let call = ToolCall::new("read".into(), json!({"path": "a"}), None);
        let results = vec![ToolResult::new(call, json!("text"))];
        let calls = MessageContentToolCalls::new(results, "<think>\nhm\n</think>\n\n".into());
        let calls = || Message::new(MessageRole::Tool, MessageContent::ToolCalls(calls.clone()));
        let messages = vec![
            text(MessageRole::User, "go"),
            calls(),
            calls(),
            text(
                MessageRole::Assistant,
                "<think>\nso\n</think>\n\nNever said by Claude.",
            ),
            text(MessageRole::Assistant, "<think>\nonly\n</think>\n\n"),
        ];
        let body = body(messages, &model(json!(null), true), json!({})).unwrap();
        let round = |id: &str| {
            [
                json!({"role": "assistant", "content": [
                    {"type": "tool_use", "id": id, "name": "read", "input": {"path": "a"}},
                ]}),
                json!({"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": id, "content": "\"text\""},
                ]}),
            ]
        };
        let [first_use, first_result] = round("call_1");
        let [second_use, second_result] = round("call_2");
        assert_eq!(
            body["messages"],
            json!([
                {"role": "user", "content": "go"},
                first_use, first_result, second_use, second_result,
                {"role": "assistant", "content": "Never said by Claude."},
            ])
        );
    }

    #[test]
    fn reasoning_is_an_effort_a_budget_or_its_fields() {
        let sent = |reasoning: Value, supports_reasoning: bool| {
            let model = model(reasoning, supports_reasoning);
            let body = body(vec![text(MessageRole::User, "go")], &model, json!({}))?;
            assert!(body.get("temperature").is_none() && body.get("top_p").is_none());
            anyhow::Ok(json!([body["thinking"], body["output_config"]]))
        };
        let adaptive = json!({
            "type": "adaptive", "display": "summarized",
            "block_binding": {"prefix_mismatch_behavior": "drop_block"},
        });
        let budget = json!({"type": "enabled", "budget_tokens": 2000});
        for (reasoning, supports_reasoning, expected) in [
            (json!(null), false, json!([null, null])),
            (json!(null), true, json!([adaptive, null])),
            (json!("high"), true, json!([adaptive, {"effort": "high"}])),
            (json!("none"), true, json!([{"type": "disabled"}, null])),
            (json!(2000), false, json!([budget, null])),
            (json!({"budget_tokens": 2000}), false, json!([budget, null])),
            (
                json!({"type": "between_tools"}),
                true,
                json!([{"type": "between_tools"}, null]),
            ),
        ] {
            assert_eq!(sent(reasoning, supports_reasoning).unwrap(), expected);
        }
        let error = sent(json!({"effort": "high"}), true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("claude:opus"), "{error}");
    }

    #[test]
    fn the_cache_is_asked_for_all_that_is_sent() {
        let messages = || {
            vec![
                text(MessageRole::System, "Be brief."),
                text(MessageRole::User, "go"),
            ]
        };
        let marks = |params: Value| {
            let body = body(messages(), &model(json!(null), false), params).unwrap();
            [
                body["cache_control"].clone(),
                body["system"][0]["cache_control"].clone(),
            ]
        };
        let short = json!({"type": "ephemeral"});
        assert_eq!(marks(json!({})), [short.clone(), short]);
        let long = json!({"type": "ephemeral", "ttl": "1h"});
        assert_eq!(marks(json!({"cache_control": long})), [long.clone(), long]);
    }

    #[test]
    fn writing_to_the_cache_has_its_price() {
        let mut usage = json!({
            "input_tokens": 10, "cache_creation_input_tokens": 500,
            "cache_read_input_tokens": 1000, "output_tokens": 3,
        });
        let mut extra = || {
            let reply = json!({"content": [{"type": "text", "text": "Hi"}], "usage": usage});
            let start = json!({"type": "message_start", "message": {"usage": usage}});
            let streamed = stream(vec![start, end("end_turn")]).unwrap();
            let output = ClaudeFormat.parse_reply(&reply).unwrap();
            assert_eq!(output.input_tokens, Some(1510));
            assert_eq!(output.cache_write_extra, streamed.cache_write_extra);
            usage["cache_creation"] =
                json!({"ephemeral_5m_input_tokens": 100, "ephemeral_1h_input_tokens": 400});
            output.cache_write_extra
        };
        assert_eq!([extra(), extra()], [125, 425]);
    }

    #[test]
    fn images_can_be_addresses() {
        let image = |url: &str| MessageContentPart::ImageUrl {
            image_url: ImageUrl { url: url.into() },
        };
        let parts = vec![
            image("data:image/png;base64,QUJD"),
            image("https://a.b/c.png"),
        ];
        let messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Array(parts),
        )];
        let body = body(messages, &model(json!(null), false), json!({})).unwrap();
        assert_eq!(
            body["messages"][0]["content"],
            json!([
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}},
                {"type": "image", "source": {"type": "url", "url": "https://a.b/c.png"}},
            ])
        );
    }

    #[test]
    fn arguments_that_are_not_json_do_not_go_back() {
        let broken = "{\"path\": \"a\" oops";
        let start = json!({"type": "tool_use", "id": "broken", "name": "read", "input": {}});
        let delta = json!({"type": "input_json_delta", "partial_json": broken});
        let output = stream([block(start, &[delta]), vec![end("tool_use")]].concat()).unwrap();
        let mut called = output.tool_calls[0].clone();
        assert_eq!(called.arguments, json!(broken));
        called.arguments = json!({});
        let results = vec![ToolResult::new(called, json!({"error": "not JSON"}))];
        let calls = MessageContentToolCalls::new(results, String::new());
        let message = Message::new(MessageRole::Tool, MessageContent::ToolCalls(calls));
        let body = body(vec![message], &Model::new("anthropic", "claude"), json!({})).unwrap();
        assert_eq!(
            body["messages"][0]["content"][0]["input"],
            json!({}),
            "{body}"
        );
    }

    #[test]
    fn an_answer_that_stops_too_early_is_known() {
        let words = || {
            let delta = json!({"type": "text_delta", "text": "Once upon"});
            block(json!({"type": "text", "text": ""}), &[delta])
        };
        for (reason, is_cut) in [
            ("end_turn", false),
            ("max_tokens", true),
            ("model_context_window_exceeded", true),
        ] {
            let output = stream([words(), vec![end(reason)]].concat()).unwrap();
            assert_eq!(output.is_cut, is_cut);
        }
        let call = json!({"type": "tool_use", "id": "cut", "name": "write", "input": {}});
        for arguments in ["{\"text\": \"On", "{}"] {
            let delta = json!({"type": "input_json_delta", "partial_json": arguments});
            let events = [block(call.clone(), &[delta]), vec![end("max_tokens")]].concat();
            let error = stream(events).unwrap_err().to_string();
            assert!(error.contains("limit"), "{error}");
        }
        let mut refusal = end("refusal");
        refusal["delta"]["stop_details"] = json!({"category": "cyber", "explanation": "No."});
        let error = stream([words(), vec![refusal]].concat()).unwrap_err();
        assert_eq!(error.to_string(), "Claude refused to answer (cyber): No.");
    }

    #[test]
    fn a_stream_that_fails_is_an_error() {
        let error =
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "Busy"}});
        let error = stream(vec![error]).unwrap_err().to_string();
        assert_eq!(error, "Busy (type: overloaded_error) (status: 529)");
    }
}

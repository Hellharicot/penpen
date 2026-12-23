//! Mistral's chat completions API: https://docs.mistral.ai/api/endpoint/chat
use super::models;
use crate::base::sha256;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, FunctionDeclaration, JsonSchema, Message,
    MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolCall,
    ToolResult,
};
use crate::infra::client::providers::helpers::nullable;
use crate::infra::client::providers::provider::ApiKeyProvider;
use crate::infra::client::providers::stream_writer::{
    StreamWriter, read_arguments, split_thinking, with_thinking,
};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MISTRAL: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.mistral.ai/v1"),
    endpoints: &[("eu", "https://api.eu.mistral.ai/v1")],
    models: Some(&models::MODELS),
    chat_path: "/chat/completions",
    ..ApiKeyProvider::new("mistral", &MistralFormat)
};

#[derive(Clone)]
pub struct MistralFormat;

impl WireFormat for MistralFormat {
    type Request = Request;
    type Response = Response;
    /// Every event of the stream is a partial reply.
    type Event = Response;
    type StreamState = StreamState;
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let messages = build_messages(data.messages, model.can_reason());
        let tools = data.functions.filter(|v| !v.is_empty());
        if tools.is_none() {
            // About the tools of the request: refused without any.
            params.tool_choice = None;
            params.parallel_tool_calls = None;
        }
        Ok(Request {
            model: model.real_name().to_string(),
            prompt_cache_key: cache_key(&messages)?,
            messages,
            max_tokens: model.max_tokens_param(),
            temperature: data.temperature,
            top_p: data.top_p,
            reasoning: read_reasoning(model)?,
            params,
            tools: tools.map(|v| v.into_iter().map(Tool::new).collect()),
            stream: data.stream.then_some(true),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let Some(choice) = response.choices.into_iter().next() else {
            bail!("No answer in the reply");
        };
        let is_cut = is_cut(choice.finish_reason)?;
        let (mut thinking, mut text) = (String::new(), String::new());
        for piece in read_content(choice.message.content) {
            match piece {
                Piece::Thinking(v) => thinking.push_str(&v),
                Piece::Text(v) => text.push_str(&v),
            }
        }
        let calls = choice.message.tool_calls.into_iter().map(PartialCall::new);
        let usage = response.usage.unwrap_or_default();
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.trim()).filter(|v| !v.is_empty()), &text),
            tool_calls: calls.map(|v| v.finish(is_cut)).collect::<Result<_>>()?,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            cached_tokens: usage.prompt_tokens_details.cached_tokens,
            cache_write_extra: 0,
            is_cut,
        })
    }

    fn on_event(
        &self,
        state: &mut StreamState,
        event: Response,
        out: &mut StreamWriter,
    ) -> Result<()> {
        if let Some(usage) = event.usage {
            out.usage(
                usage.prompt_tokens.unwrap_or_default(),
                usage
                    .prompt_tokens_details
                    .cached_tokens
                    .unwrap_or_default(),
                usage.completion_tokens.unwrap_or_default(),
            );
        }
        let Some(choice) = event.choices.into_iter().next() else {
            return Ok(());
        };
        for piece in read_content(choice.message.content) {
            match piece {
                Piece::Thinking(v) => out.thinking(&v)?,
                Piece::Text(v) => out.text(&v)?,
            }
        }
        for piece in choice.message.tool_calls {
            state.push(piece);
        }
        if is_cut(choice.finish_reason)? {
            state.is_cut = true;
            out.cut();
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        for call in std::mem::take(&mut state.calls) {
            out.tool_call(call.finish(state.is_cut)?)?;
        }
        Ok(())
    }
}

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    random_seed: Option<u64>,
    /// One sequence or several.
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<Stop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repetition_penalty: Option<f64>,
    /// `auto`, `none`, `any`, `required` or one function.
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    /// `{type: json_object}`, or `json_schema` with its schema.
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Map<String, Value>>,
    /// Prepends Mistral's safety prompt.
    #[serde(skip_serializing_if = "Option::is_none")]
    safe_prompt: Option<bool>,
    /// Moderation of what is sent and received.
    #[serde(skip_serializing_if = "Option::is_none")]
    guardrails: Option<Vec<Map<String, Value>>>,
    /// `auto`, `priority`, `fast` or `standard_only`.
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    watermarking: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Stop {
    One(String),
    Many(Vec<String>),
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    messages: Vec<RequestMessage>,
    prompt_cache_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(flatten)]
    reasoning: Reasoning,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

/// The `reasoning` of a model: an effort alone, or these fields.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reasoning {
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    /// `reasoning`, for Mistral's system prompt for reasoning models.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_mode: Option<String>,
}

fn read_reasoning(model: &Model) -> Result<Reasoning> {
    match model.reasoning() {
        None | Some(Value::Null) => Ok(Reasoning::default()),
        Some(Value::String(effort)) => Ok(Reasoning {
            reasoning_effort: Some(effort.clone()),
            prompt_mode: None,
        }),
        Some(fields) => Reasoning::deserialize(fields).with_context(|| {
            format!(
                "Invalid `reasoning` for '{}': give an effort, such as `high`",
                model.id()
            )
        }),
    }
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum RequestMessage {
    System {
        content: String,
    },
    User {
        content: RequestContent,
    },
    /// Without content nor calls, it is refused.
    Assistant {
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<RequestContent>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<RequestToolCall>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        content: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum RequestContent {
    Text(String),
    Chunks(Vec<RequestChunk>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RequestChunk {
    Text { text: String },
    ImageUrl { image_url: String },
    Thinking { thinking: Vec<RequestChunk> },
}

#[derive(Serialize)]
struct RequestToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: RequestFunction,
}

#[derive(Serialize)]
struct RequestFunction {
    name: String,
    /// JSON, as a string.
    arguments: String,
}

#[derive(Serialize)]
struct Tool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: Function,
}

#[derive(Serialize)]
struct Function {
    name: String,
    description: String,
    parameters: JsonSchema,
}

impl Tool {
    fn new(declaration: FunctionDeclaration) -> Self {
        Self {
            kind: "function",
            function: Function {
                name: declaration.name,
                description: declaration.description,
                parameters: declaration.parameters,
            },
        }
    }
}

/// The same for all the requests of a conversation, which start with the same messages:
/// Mistral then finds what it has in its cache more often.
fn cache_key(messages: &[RequestMessage]) -> Result<String> {
    let first_user = messages
        .iter()
        .position(|v| matches!(v, RequestMessage::User { .. }));
    let start = &messages[..first_user.map_or(messages.len(), |v| v + 1)];
    let mut key = sha256(&serde_json::to_string(start)?);
    key.truncate(32);
    Ok(key)
}

fn build_messages(messages: Vec<Message>, with_thinking: bool) -> Vec<RequestMessage> {
    let mut built = vec![];
    let mut generated_ids = 0;
    for Message { role, content } in messages {
        match (role, content) {
            (_, MessageContent::ToolCalls(calls)) => {
                built.extend(build_tool_exchange(
                    calls,
                    with_thinking,
                    &mut generated_ids,
                ));
            }
            (MessageRole::System, content) => {
                let content = content.to_text();
                if !content.is_empty() {
                    built.push(RequestMessage::System { content });
                }
            }
            (MessageRole::Assistant, content) => {
                let content = assistant_content(&content.to_text(), with_thinking);
                if content.is_some() {
                    built.push(RequestMessage::Assistant {
                        content,
                        tool_calls: vec![],
                    });
                }
            }
            (_, MessageContent::Text(text)) => built.push(RequestMessage::User {
                content: RequestContent::Text(text),
            }),
            (_, MessageContent::Array(parts)) => built.push(RequestMessage::User {
                content: RequestContent::Chunks(parts.into_iter().map(build_part).collect()),
            }),
        }
    }
    built
}

fn build_part(part: MessageContentPart) -> RequestChunk {
    match part {
        MessageContentPart::Text { text } => RequestChunk::Text { text },
        MessageContentPart::ImageUrl { image_url } => RequestChunk::ImageUrl {
            image_url: image_url.url,
        },
    }
}

/// Mistral wants the reasoning of its models back: they go on from it, above all between
/// tool calls. The other models could refuse it.
fn assistant_content(text: &str, with_thinking: bool) -> Option<RequestContent> {
    let (thinking, answer) = split_thinking(text);
    let answer = Some(answer).filter(|v| !v.trim().is_empty());
    let text = |v: &str| RequestChunk::Text {
        text: v.to_string(),
    };
    let Some(thinking) = thinking.filter(|_| with_thinking) else {
        return answer.map(|v| RequestContent::Text(v.to_string()));
    };
    let mut chunks = vec![RequestChunk::Thinking {
        thinking: vec![text(thinking)],
    }];
    chunks.extend(answer.map(text));
    Some(RequestContent::Chunks(chunks))
}

fn build_tool_exchange(
    calls: MessageContentToolCalls,
    with_thinking: bool,
    generated_ids: &mut usize,
) -> Vec<RequestMessage> {
    let mut tool_calls = vec![];
    let mut results = vec![];
    for ToolResult { call, output } in calls.tool_results {
        // Required, even for the calls of another provider that came without one.
        let id = call.id.unwrap_or_else(|| {
            *generated_ids += 1;
            format!("call{generated_ids:05}")
        });
        results.push(RequestMessage::Tool {
            tool_call_id: id.clone(),
            name: call.name.clone(),
            content: output.to_string(),
        });
        tool_calls.push(RequestToolCall {
            id,
            kind: "function",
            function: RequestFunction {
                name: call.name,
                arguments: call.arguments.to_string(),
            },
        });
    }
    let mut messages = vec![RequestMessage::Assistant {
        content: assistant_content(&calls.text, with_thinking),
        tool_calls,
    }];
    messages.extend(results);
    messages
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    choices: Vec<Choice>,
    /// In the last event only of a stream.
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(alias = "delta")]
    message: ReplyMessage,
    finish_reason: Option<FinishReason>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FinishReason {
    /// The limit of the answer.
    Length,
    /// The limit of the context.
    ModelLength,
    Error,
    /// It said all it had to.
    #[serde(other)]
    Done,
}

#[derive(Deserialize)]
struct ReplyMessage {
    #[serde(default, deserialize_with = "nullable")]
    content: Content,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<ReplyToolCall>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Chunks(Vec<Chunk>),
}

impl Default for Content {
    fn default() -> Self {
        Self::Chunks(vec![])
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Chunk {
    Text {
        text: String,
    },
    Thinking {
        thinking: Vec<Chunk>,
    },
    /// The sources of what comes before, as the ids the tool results gave them.
    Reference {
        reference_ids: Vec<Value>,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    #[serde(default, deserialize_with = "nullable")]
    prompt_tokens_details: TokenDetails,
}

#[derive(Default, Deserialize)]
struct TokenDetails {
    cached_tokens: Option<u64>,
}

enum Piece {
    Thinking(String),
    Text(String),
}

fn read_content(content: Content) -> Vec<Piece> {
    match content {
        Content::Text(text) => vec![Piece::Text(text)],
        Content::Chunks(chunks) => chunks.into_iter().map(read_chunk).collect(),
    }
}

fn read_chunk(chunk: Chunk) -> Piece {
    match chunk {
        Chunk::Thinking { thinking } => {
            let texts = thinking.into_iter().filter_map(|v| match v {
                Chunk::Text { text } => Some(text),
                _ => None,
            });
            Piece::Thinking(texts.collect())
        }
        Chunk::Text { text } => Piece::Text(text),
        Chunk::Reference { reference_ids } => {
            let ids = reference_ids.iter().map(|v| match v {
                Value::String(id) => id.clone(),
                id => id.to_string(),
            });
            Piece::Text(format!("[{}]", ids.collect::<Vec<_>>().join(", ")))
        }
        Chunk::Other => Piece::Text(String::new()),
    }
}

/// Whether the answer stopped at a limit.
fn is_cut(reason: Option<FinishReason>) -> Result<bool> {
    match reason {
        Some(FinishReason::Error) => bail!("Mistral failed in the middle of the answer"),
        Some(FinishReason::Length | FinishReason::ModelLength) => Ok(true),
        Some(FinishReason::Done) | None => Ok(false),
    }
}

// ---- Tool calls ----------------------------------------------------------------

/// A tool call, or a piece of one in a stream.
#[derive(Deserialize)]
struct ReplyToolCall {
    #[serde(default)]
    index: u64,
    id: Option<String>,
    function: ReplyFunction,
}

#[derive(Deserialize)]
struct ReplyFunction {
    #[serde(default, deserialize_with = "nullable")]
    name: String,
    /// JSON as a string, which can be cut in pieces, or an object.
    #[serde(default)]
    arguments: Value,
}

struct PartialCall {
    index: u64,
    id: Option<String>,
    name: String,
    arguments: String,
}

impl PartialCall {
    fn new(piece: ReplyToolCall) -> Self {
        let mut call = Self {
            index: piece.index,
            id: piece.id.clone().filter(|v| !v.is_empty()),
            name: String::new(),
            arguments: String::new(),
        };
        call.push(piece.function);
        call
    }

    fn push(&mut self, function: ReplyFunction) {
        if self.name.is_empty() {
            self.name = function.name;
        }
        match function.arguments {
            Value::Null => {}
            Value::String(arguments) => self.arguments.push_str(&arguments),
            arguments => self.arguments.push_str(&arguments.to_string()),
        }
    }

    fn finish(self, is_cut: bool) -> Result<ToolCall> {
        let arguments = read_arguments(&self.name, &self.arguments, is_cut)?;
        Ok(ToolCall::new(self.name, arguments, self.id))
    }
}

#[derive(Default)]
pub struct StreamState {
    calls: Vec<PartialCall>,
    is_cut: bool,
}

impl StreamState {
    /// A piece goes on with the last call, unless it is of another one. The index is
    /// optional, so calls can also differ by their id alone.
    fn push(&mut self, piece: ReplyToolCall) {
        let id = piece.id.as_ref().filter(|v| !v.is_empty());
        let same = self
            .calls
            .iter_mut()
            .rfind(|call| call.index == piece.index && (id.is_none() || call.id.as_ref() == id));
        match same {
            Some(call) => call.push(piece.function),
            None => self.calls.push(PartialCall::new(piece)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MistralFormat;
    use crate::base::create_abort_signal;
    use crate::domain::client::{
        ChatCompletionsData, ChatCompletionsOutput, Message, MessageContent,
        MessageContentToolCalls, MessageRole, Model, ToolCall, ToolResult,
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

    fn round(text: &str, id: Option<&str>) -> Message {
        let call = ToolCall::new("read".into(), json!({"path": "a"}), id.map(|v| v.into()));
        let results = vec![ToolResult::new(call, json!("content"))];
        let calls = MessageContentToolCalls::new(results, text.into());
        Message::new(MessageRole::Assistant, MessageContent::ToolCalls(calls))
    }

    fn body(messages: Vec<Message>, model: &Model, params: Value) -> Result<Value> {
        let data = ChatCompletionsData {
            messages,
            temperature: None,
            top_p: None,
            functions: None,
            stream: false,
        };
        let params: Map<String, Value> = serde_json::from_value(params)?;
        MistralFormat.build_body(data, &params, model)
    }

    fn model(reasoning: Value) -> Model {
        let mut model = Model::new("mistral", "large");
        model.data_mut().reasoning = Some(reasoning).filter(|v| !v.is_null());
        model
    }

    fn stream(events: Vec<Value>) -> Result<ChatCompletionsOutput> {
        let (tx, _rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut parser = MistralFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        for event in events {
            parser.on_event(&event, &mut writer)?;
        }
        parser.on_end(&mut writer)?;
        writer.finish()?;
        Ok(handler.into_output())
    }

    fn delta(delta: Value) -> Value {
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]})
    }

    #[test]
    fn reasoning_goes_back_to_the_models_that_reason() {
        let chat = || {
            vec![
                text(MessageRole::User, "go"),
                round("<think>\nhm\n</think>\n\n", Some("a")),
                round("<think>\nso\n</think>\n\nLet me see.", Some("b")),
                text(MessageRole::Assistant, "<think>\nwell\n</think>\n\nDone."),
            ]
        };
        let contents = |model: &Model| -> Value {
            let body = body(chat(), model, json!({})).unwrap();
            let messages = body["messages"].as_array().unwrap().iter();
            let assistant = messages.filter(|v| v["role"] == "assistant");
            assistant.map(|v| v["content"].clone()).collect()
        };
        let text = |v: &str| json!({"type": "text", "text": v});
        let thinking = |v: &str| json!({"type": "thinking", "thinking": [text(v)]});
        let with_thinking = json!([
            [thinking("hm")],
            [thinking("so"), text("Let me see.")],
            [thinking("well"), text("Done.")],
        ]);
        assert_eq!(contents(&model(json!("high"))), with_thinking);
        let mut capable = model(json!(null));
        capable.data_mut().supports_reasoning = true;
        assert_eq!(contents(&capable), with_thinking);
        // A null `content` is a missing one here.
        let without = json!([null, "Let me see.", "Done."]);
        assert_eq!(contents(&model(json!(null))), without);
    }

    #[test]
    fn messages_without_anything_are_left_out() {
        let messages = vec![
            text(MessageRole::System, ""),
            text(MessageRole::User, "go"),
            round("", None),
            text(MessageRole::Assistant, "<think>\nhm\n</think>\n\n"),
            text(MessageRole::User, "on"),
        ];
        let body = body(messages, &model(json!(null)), json!({})).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let roles: Vec<_> = messages.iter().map(|v| v["role"].clone()).collect();
        assert_eq!(roles, ["user", "assistant", "tool", "user"]);
        assert!(messages[1].get("content").is_none());
        assert_eq!(messages[1]["tool_calls"][0]["id"], "call00001");
        assert_eq!(messages[2]["tool_call_id"], "call00001");
    }

    #[test]
    fn a_conversation_keeps_its_cache_key() {
        let key = |messages: Vec<Message>| {
            let body = body(messages, &model(json!(null)), json!({})).unwrap();
            body["prompt_cache_key"].as_str().unwrap().to_string()
        };
        let start = |question: &str| {
            vec![
                text(MessageRole::System, "Be brief."),
                text(MessageRole::User, question),
            ]
        };
        let mut longer = start("one");
        longer.push(text(MessageRole::Assistant, "1"));
        longer.push(text(MessageRole::User, "more"));
        assert_eq!(key(start("one")), key(longer));
        assert_ne!(key(start("one")), key(start("two")));
    }

    #[test]
    fn reasoning_is_an_effort_or_its_fields() {
        let sent = |reasoning: Value| {
            let body = body(
                vec![text(MessageRole::User, "go")],
                &model(reasoning),
                json!({}),
            );
            body.map(|v| json!([v["reasoning_effort"], v["prompt_mode"]]))
        };
        assert_eq!(sent(json!("high")).unwrap(), json!(["high", null]));
        let fields = json!({"reasoning_effort": "low", "prompt_mode": "reasoning"});
        assert_eq!(sent(fields).unwrap(), json!(["low", "reasoning"]));
        let error = format!("{:#}", sent(json!({"budget_tokens": 5})).unwrap_err());
        assert!(error.contains("mistral:large") && error.contains("budget_tokens"));
    }

    #[test]
    fn the_settings_of_tools_need_tools() {
        let params = json!({"tool_choice": "any", "parallel_tool_calls": false, "top_k": 3});
        let body = body(
            vec![text(MessageRole::User, "go")],
            &model(json!(null)),
            params,
        );
        let body = body.unwrap();
        assert!(body.get("tool_choice").is_none() && body.get("parallel_tool_calls").is_none());
        assert_eq!(body["top_k"], 3);
    }

    #[test]
    fn calls_are_put_back_together_by_index_or_id() {
        let call = |index: Value, id: Value, name: &str, arguments: Value| {
            let mut call = json!({"function": {"name": name, "arguments": arguments}});
            for (key, value) in [("index", index), ("id", id)] {
                if !value.is_null() {
                    call[key] = value;
                }
            }
            delta(json!({"content": "", "tool_calls": [call]}))
        };
        let output = stream(vec![
            call(json!(null), json!("a"), "one", json!("{\"x\":1}")),
            call(json!(null), json!("b"), "two", json!({"y": 2})),
            call(json!(1), json!("c"), "three", json!("{\"z\"")),
            call(json!(1), json!(null), "", json!(":3}")),
        ]);
        let calls = output.unwrap().tool_calls;
        let calls: Value = calls.iter().map(|v| json!([v.name, v.arguments])).collect();
        assert_eq!(
            calls,
            json!([["one", {"x": 1}], ["two", {"y": 2}], ["three", {"z": 3}]])
        );
    }

    #[test]
    fn an_answer_that_stops_too_early_is_known() {
        let end = |reason: &str| json!({"choices": [{"index": 0, "delta": {"content": ""}, "finish_reason": reason}]});
        let answer = || delta(json!({"content": "Once"}));
        for (reason, is_cut) in [("stop", false), ("length", true), ("model_length", true)] {
            let output = stream(vec![answer(), end(reason)]).unwrap();
            assert_eq!((output.text.as_str(), output.is_cut), ("Once", is_cut));
            let reply =
                json!({"choices": [{"message": {"content": "Once"}, "finish_reason": reason}]});
            assert_eq!(MistralFormat.parse_reply(&reply).unwrap().is_cut, is_cut);
        }
        assert!(stream(vec![answer(), end("error")]).is_err());

        let call =
            json!([{"id": "a", "function": {"name": "write", "arguments": "{\"text\": \"On"}}]);
        let error = stream(vec![delta(json!({"tool_calls": call})), end("length")]).unwrap_err();
        assert!(error.to_string().contains("limit"), "{error}");
    }

    #[test]
    fn an_event_of_another_kind_is_an_error() {
        let error = stream(vec![json!({"object": "error", "message": "overloaded"})]).unwrap_err();
        assert!(error.to_string().contains("overloaded"), "{error}");
    }
}

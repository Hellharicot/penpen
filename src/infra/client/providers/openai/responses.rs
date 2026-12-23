//! OpenAI's Responses API: https://developers.openai.com/api/reference/resources/responses
//!
//! Its models cannot call tools and reason in the older chat API, which `chat.rs` speaks to the
//! other servers.
use super::chat::ChatFormat;
use super::models;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, FunctionDeclaration, JsonSchema, Message,
    MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolCall,
};
use crate::infra::client::providers::helpers::nullable;
use crate::infra::client::providers::provider::{
    API_KEY_PROMPT, ApiKeyProvider, Auth, SetupPrompt,
};
use crate::infra::client::providers::received::Received;
use crate::infra::client::providers::stream_writer::{
    StreamWriter, read_arguments, split_thinking, with_thinking,
};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const OPENAI: ApiKeyProvider = ApiKeyProvider {
    // Global first: the EU one only takes the keys of a project created in Europe, which OpenAI
    // grants on request.
    endpoints: &[
        ("global", "https://api.openai.com/v1"),
        ("eu", "https://eu.api.openai.com/v1"),
    ],
    models: Some(&models::MODELS),
    setting_headers: &[("OpenAI-Organization", "organization_id")],
    chat_path: "/responses",
    elsewhere: Some((&ChatFormat, "/chat/completions")),
    ..ApiKeyProvider::new("openai", &ResponsesFormat)
};

pub const AZURE_OPENAI: ApiKeyProvider = ApiKeyProvider {
    auth: Auth::Header("api-key"),
    chat_path: "/openai/v1/responses",
    setup_prompts: &[
        SetupPrompt {
            key: "api_base",
            label: "API Base",
            help: Some("e.g. https://{RESOURCE}.openai.azure.com"),
        },
        API_KEY_PROMPT,
    ],
    ..ApiKeyProvider::new("azure-openai", &ResponsesFormat)
};

static RECEIVED: Received = Received::new();

#[derive(Clone)]
pub struct ResponsesFormat;

impl WireFormat for ResponsesFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = StreamState;
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let tools = data.functions.filter(|v| !v.is_empty());
        if tools.is_none() {
            // About the tools of the request.
            params.tool_choice = None;
            params.parallel_tool_calls = None;
        }
        let reasoning = read_reasoning(model)?;
        let effort = reasoning.as_ref().and_then(|v| v["effort"].as_str());
        let reasons = match effort {
            Some(effort) => effort != "none",
            None => reasoning.is_some() || model.data().supports_reasoning,
        };
        // Not for the models that reason.
        let sampling = |value: Option<f64>| value.filter(|_| !reasons);
        let mut generated_ids = 0;
        let messages = data.messages.into_iter();
        Ok(Request {
            model: model.real_name().to_string(),
            input: messages
                .flat_map(|v| build_items(v, &mut generated_ids))
                .collect(),
            // OpenAI keeps nothing: PenPen sends the conversation each time, with the reasoning,
            // which is then encrypted.
            store: false,
            include: ["reasoning.encrypted_content"],
            max_output_tokens: model.max_tokens_param(),
            temperature: sampling(data.temperature),
            top_p: sampling(data.top_p),
            reasoning,
            params,
            tools: tools.map(|v| v.into_iter().map(Tool::from).collect()),
            stream: data.stream.then_some(true),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let is_cut = response.is_cut()?;
        let summaries = response.output.iter().filter(|v| v["type"] == "reasoning");
        let summaries = summaries.flat_map(|v| texts(&v["summary"]));
        let thinking = summaries.collect::<Vec<_>>().join("\n\n");
        let text = answer(&response.output);
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.as_str()).filter(|v| !v.is_empty()), &text),
            tool_calls: finish(response.output, is_cut)?,
            input_tokens: Some(usage.input_tokens),
            output_tokens: Some(usage.output_tokens),
            cached_tokens: Some(usage.input_tokens_details.cached_tokens),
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
            Event::Text {
                delta,
                output_index,
            } => {
                // A reply can have several messages.
                if state
                    .message
                    .replace(output_index)
                    .is_some_and(|v| v != output_index)
                {
                    out.text("\n\n")?;
                }
                out.text(&delta)?;
            }
            Event::SummaryPart if std::mem::replace(&mut state.has_summary, true) => {
                state.needs_blank_line = true;
            }
            Event::SummaryPart => {}
            Event::Summary { delta } => {
                if !delta.is_empty() && std::mem::take(&mut state.needs_blank_line) {
                    out.thinking("\n\n")?;
                }
                out.thinking(&delta)?;
            }
            Event::ItemDone { item } => state.output.push(item),
            Event::End { response } => {
                let usage = &response.usage;
                out.usage(
                    usage.input_tokens,
                    usage.input_tokens_details.cached_tokens,
                    usage.output_tokens,
                );
                out.cache_write(usage.cache_write_extra());
                state.is_ended = true;
                state.is_cut = response.is_cut()?;
                if state.is_cut {
                    out.cut();
                }
            }
            Event::Error(error) => return Err(error.describe()),
            Event::Other => {}
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        if !state.is_ended {
            bail!("OpenAI stopped in the middle of its reply");
        }
        for call in finish(std::mem::take(&mut state.output), state.is_cut)? {
            out.tool_call(call)?;
        }
        Ok(())
    }
}

/// What users can set under `params:` in `clients.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    /// `auto`, `none`, `required` or one function.
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    /// `{verbosity: low, format: {type: json_schema, ...}}`
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Map<String, Value>>,
    /// `auto`, `default`, `flex`, `fast`...
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    /// `{ttl: 12h}` keeps the cache for longer than 30 minutes, and costs more to write.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_options: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    safety_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Map<String, Value>>,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
pub struct Request {
    model: String,
    input: Vec<InputItem>,
    store: bool,
    include: [&'static str; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Value>,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

/// The `reasoning` of a model: an effort alone, or the fields of the API. A summary of the
/// reasoning must be asked for, `{effort: high, summary: auto}`, as OpenAI only gives it to the
/// organizations it has verified.
fn read_reasoning(model: &Model) -> Result<Option<Value>> {
    match model.reasoning() {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(effort)) => Ok(Some(serde_json::json!({ "effort": effort }))),
        Some(fields @ Value::Object(_)) => Ok(Some(fields.clone())),
        Some(_) => bail!(
            "Invalid `reasoning` for '{}': give an effort, such as `high`",
            model.id()
        ),
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum InputItem {
    Message {
        role: &'static str,
        content: InputContent,
    },
    Call(CallItem),
    /// Of a reply, unchanged.
    Received(Value),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CallItem {
    FunctionCall {
        call_id: String,
        name: String,
        /// JSON, as a string.
        arguments: String,
    },
    FunctionCallOutput {
        call_id: String,
        output: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum InputContent {
    Text(String),
    Parts(Vec<InputPart>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum InputPart {
    InputText {
        text: String,
    },
    InputImage {
        image_url: String,
        detail: &'static str,
    },
}

#[derive(Serialize)]
struct Tool {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    description: String,
    parameters: JsonSchema,
    /// On by default, it would make all the parameters required.
    strict: bool,
}

impl From<FunctionDeclaration> for Tool {
    fn from(function: FunctionDeclaration) -> Self {
        Self {
            kind: "function",
            name: function.name,
            description: function.description,
            parameters: function.parameters,
            strict: false,
        }
    }
}

fn build_items(message: Message, generated_ids: &mut usize) -> Vec<InputItem> {
    let Message { role, content } = message;
    let message = |role: &'static str, content: InputContent| InputItem::Message { role, content };
    match content {
        MessageContent::ToolCalls(calls) => build_tool_exchange(calls, generated_ids),
        // Not in `instructions`: the latest models never cache those.
        content if role == MessageRole::System => match content.to_text() {
            text if text.is_empty() => vec![],
            text => vec![message("developer", InputContent::Text(text))],
        },
        MessageContent::Text(text) if role == MessageRole::Assistant => {
            let (_, answer) = split_thinking(&text);
            build_answer(answer, RECEIVED.find(&[], answer))
        }
        MessageContent::Text(text) => vec![message("user", InputContent::Text(text))],
        MessageContent::Array(parts) => {
            let parts = parts.into_iter().map(build_part).collect();
            vec![message("user", InputContent::Parts(parts))]
        }
    }
}

fn build_answer(text: &str, received: Option<Vec<Value>>) -> Vec<InputItem> {
    match received {
        Some(items) => items.into_iter().map(InputItem::Received).collect(),
        None if text.trim().is_empty() => vec![],
        None => vec![InputItem::Message {
            role: "assistant",
            content: InputContent::Text(text.to_string()),
        }],
    }
}

fn build_tool_exchange(
    calls: MessageContentToolCalls,
    generated_ids: &mut usize,
) -> Vec<InputItem> {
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
    let has_calls = received.is_some();
    let mut items = build_answer(split_thinking(&text).1, received);
    let mut outputs = vec![];
    for (result, call_id) in tool_results.into_iter().zip(ids) {
        outputs.push(InputItem::Call(CallItem::FunctionCallOutput {
            call_id: call_id.clone(),
            output: result.output.to_string(),
        }));
        if !has_calls {
            items.push(InputItem::Call(CallItem::FunctionCall {
                call_id,
                name: result.call.name,
                arguments: result.call.arguments.to_string(),
            }));
        }
    }
    items.extend(outputs);
    items
}

fn build_part(part: MessageContentPart) -> InputPart {
    match part {
        MessageContentPart::Text { text } => InputPart::InputText { text },
        MessageContentPart::ImageUrl { image_url } => InputPart::InputImage {
            image_url: image_url.url,
            detail: "auto",
        },
    }
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Response {
    status: Option<String>,
    error: Option<ResponseError>,
    incomplete_details: Option<IncompleteDetails>,
    /// Kept as it is, to be sent back.
    #[serde(default)]
    output: Vec<Value>,
    #[serde(default, deserialize_with = "nullable")]
    usage: Usage,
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
    fn describe(&self) -> anyhow::Error {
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
    fn is_cut(&self) -> Result<bool> {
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
struct Usage {
    /// All of them.
    input_tokens: u64,
    #[serde(deserialize_with = "nullable")]
    input_tokens_details: InputDetails,
    /// With the reasoning.
    output_tokens: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct InputDetails {
    cached_tokens: u64,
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
    fn cache_write_extra(&self) -> u64 {
        let details = &self.input_tokens_details;
        let long = details.cache_write_tokens_details.ttl_12h_tokens;
        long * 3 / 2 + details.cache_write_tokens.saturating_sub(long) / 4
    }
}

/// Those of a list of parts. A refusal is an answer too.
fn texts(parts: &Value) -> impl Iterator<Item = &str> {
    let parts = parts.as_array().into_iter().flatten();
    let texts = parts.filter_map(|v| v["text"].as_str().or(v["refusal"].as_str()));
    texts.filter(|v| !v.is_empty())
}

fn answer(output: &[Value]) -> String {
    let messages = output.iter().filter(|v| v["type"] == "message");
    let messages = messages.map(|v| texts(&v["content"]).collect::<String>());
    let messages: Vec<_> = messages.filter(|v| !v.is_empty()).collect();
    messages.join("\n\n")
}

/// The calls of a whole reply, which is kept to be sent back.
fn finish(mut output: Vec<Value>, is_cut: bool) -> Result<Vec<ToolCall>> {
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
    output: Vec<Value>,
    /// The index of the message that is coming.
    message: Option<u64>,
    has_summary: bool,
    /// Between two parts of the summary.
    needs_blank_line: bool,
    is_ended: bool,
    is_cut: bool,
}

#[cfg(test)]
mod tests {
    use super::ResponsesFormat;
    use crate::base::create_abort_signal;
    use crate::domain::client::{
        ChatCompletionsData, ChatCompletionsOutput, Message, MessageContent,
        MessageContentToolCalls, MessageRole, Model, StreamCollector, ToolCall, ToolResult,
    };
    use crate::infra::client::providers::stream_writer::StreamWriter;
    use crate::infra::client::providers::wire_format::ChatFormat;

    use anyhow::Result;
    use pretty_assertions::assert_eq;
    use serde_json::{Map, Value, json};

    fn text(role: MessageRole, text: &str) -> Message {
        Message::new(role, MessageContent::Text(text.into()))
    }

    fn body(messages: Vec<Message>, reasoning: Value, supports_reasoning: bool) -> Result<Value> {
        let data = ChatCompletionsData {
            messages,
            temperature: Some(0.5),
            top_p: None,
            functions: None,
            stream: false,
        };
        let mut model = Model::new("openai", "gpt");
        model.data_mut().reasoning = Some(reasoning).filter(|v| !v.is_null());
        model.data_mut().supports_reasoning = supports_reasoning;
        ResponsesFormat.build_body(data, &Map::new(), &model)
    }

    fn stream(events: Vec<Value>) -> Result<ChatCompletionsOutput> {
        let mut handler = StreamCollector::new(|_| Ok(()), create_abort_signal());
        let mut parser = ResponsesFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        for event in events {
            parser.on_event(&event, &mut writer)?;
        }
        parser.on_end(&mut writer)?;
        writer.finish()?;
        Ok(handler.into_output())
    }

    /// The same reply at once and as a stream.
    fn both(response: Value) -> [Result<ChatCompletionsOutput>; 2] {
        let mut events = vec![json!({"type": "response.created", "response": {}})];
        let output = response["output"].as_array().cloned().unwrap_or_default();
        for (i, item) in output.into_iter().enumerate() {
            for part in item["summary"].as_array().into_iter().flatten() {
                events.push(json!({"type": "response.reasoning_summary_part.added"}));
                events.push(json!({
                    "type": "response.reasoning_summary_text.delta", "delta": part["text"],
                }));
            }
            for part in item["content"].as_array().into_iter().flatten() {
                let (kind, delta) = match part["type"].as_str() {
                    Some("refusal") => ("response.refusal.delta", &part["refusal"]),
                    _ => ("response.output_text.delta", &part["text"]),
                };
                events.push(json!({"type": kind, "delta": delta, "output_index": i}));
            }
            events.push(json!({"type": "response.output_item.done", "item": item}));
        }
        let kind = format!("response.{}", response["status"].as_str().unwrap());
        events.push(json!({"type": kind, "response": response}));
        [ResponsesFormat.parse_reply(&response), stream(events)]
    }

    fn message(text: &str) -> Value {
        json!({
            "type": "message", "id": "msg", "role": "assistant", "status": "completed",
            "phase": "commentary", "content": [{"type": "output_text", "text": text}],
        })
    }

    fn call(id: &str, arguments: &str, status: &str) -> Value {
        json!({
            "type": "function_call", "id": "fc", "call_id": id, "name": "read",
            "arguments": arguments, "status": status,
        })
    }

    #[test]
    fn replies_go_back_as_they_came() {
        let reasoning = json!({
            "type": "reasoning", "id": "rs", "encrypted_content": "secret",
            "summary": [{"type": "summary_text", "text": "hm"}, {"type": "summary_text", "text": "so"}],
        });
        let output = json!([
            reasoning,
            message("Let me see."),
            call("oai-1", "{\"path\":\"a\"}", "completed")
        ]);
        let last = json!([reasoning, message("First."), message("All is fine.")]);
        for reply in both(json!({"status": "completed", "output": output})) {
            let reply = reply.unwrap();
            assert_eq!(reply.text, "<think>\nhm\n\nso\n</think>\n\nLet me see.");
            assert_eq!(reply.tool_calls[0].arguments, json!({"path": "a"}));
            let results = reply.tool_calls.into_iter();
            let results = results
                .map(|v| ToolResult::new(v, json!("content")))
                .collect();
            let calls = MessageContentToolCalls::new(results, reply.text);
            for answer in both(json!({"status": "completed", "output": last})) {
                let answer = answer.unwrap().text;
                assert_eq!(
                    answer,
                    "<think>\nhm\n\nso\n</think>\n\nFirst.\n\nAll is fine."
                );
                let messages = vec![
                    text(MessageRole::System, "Be brief."),
                    text(MessageRole::User, "go"),
                    Message::new(MessageRole::Tool, MessageContent::ToolCalls(calls.clone())),
                    text(MessageRole::Assistant, &answer),
                ];
                let body = body(messages, json!(null), true).unwrap();
                assert_eq!(
                    body["input"],
                    json!([
                        {"role": "developer", "content": "Be brief."},
                        {"role": "user", "content": "go"},
                        output[0], output[1], output[2],
                        {"type": "function_call_output", "call_id": "oai-1", "output": "\"content\""},
                        last[0], last[1], last[2],
                    ])
                );
            }
        }
    }

    #[test]
    fn arguments_that_are_not_json_do_not_go_back() {
        let broken = "{\"path\": \"a\" oops";
        let output = json!([call("broken", broken, "completed")]);
        for reply in both(json!({"status": "completed", "output": output})) {
            let mut called = reply.unwrap().tool_calls.remove(0);
            assert_eq!(called.arguments, json!(broken));
            called.arguments = json!({});
            let results = vec![ToolResult::new(called, json!({"error": "not JSON"}))];
            let calls = MessageContentToolCalls::new(results, String::new());
            let message = Message::new(MessageRole::Tool, MessageContent::ToolCalls(calls));
            let body = body(vec![message], json!(null), true).unwrap();
            assert_eq!(body["input"][0]["arguments"], "{}", "{body}");
        }
    }

    #[test]
    fn what_others_said_goes_without_its_reasoning() {
        let call = ToolCall::new("read".into(), json!({"path": "a"}), None);
        let results = vec![ToolResult::new(call, json!("text"))];
        let calls = MessageContentToolCalls::new(results, "<think>\nhm\n</think>\n\n".into());
        let messages = vec![
            text(MessageRole::User, "go"),
            Message::new(MessageRole::Tool, MessageContent::ToolCalls(calls)),
            text(
                MessageRole::Assistant,
                "<think>\nso\n</think>\n\nNever said by OpenAI.",
            ),
            text(MessageRole::Assistant, "<think>\nonly\n</think>\n\n"),
        ];
        let body = body(messages, json!(null), true).unwrap();
        assert_eq!(
            body["input"],
            json!([
                {"role": "user", "content": "go"},
                {"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a\"}"},
                {"type": "function_call_output", "call_id": "call_1", "output": "\"text\""},
                {"role": "assistant", "content": "Never said by OpenAI."},
            ])
        );
    }

    #[test]
    fn the_temperature_is_for_the_models_that_do_not_reason() {
        let sent = |reasoning: Value, supports_reasoning: bool| {
            let body = body(
                vec![text(MessageRole::User, "go")],
                reasoning,
                supports_reasoning,
            );
            let body = body.unwrap();
            json!([body["reasoning"], body["temperature"]])
        };
        assert_eq!(sent(json!(null), false), json!([null, 0.5]));
        assert_eq!(sent(json!(null), true), json!([null, null]));
        assert_eq!(sent(json!("none"), true), json!([{"effort": "none"}, 0.5]));
        assert_eq!(
            sent(json!("high"), false),
            json!([{"effort": "high"}, null])
        );
        let fields = json!({"effort": "low", "summary": "auto"});
        assert_eq!(sent(fields.clone(), true), json!([fields, null]));
        assert!(body(vec![], json!(5), true).is_err());
    }

    #[test]
    fn an_answer_that_stops_too_early_is_known() {
        let cut = |output: Value, reason: &str| {
            json!({
                "status": "incomplete", "incomplete_details": {"reason": reason}, "output": output,
            })
        };
        for output in both(cut(json!([message("Once")]), "max_output_tokens")) {
            assert!(output.unwrap().is_cut);
        }
        let half = json!([call("oai-cut", "{}", "incomplete")]);
        let failed = json!({
            "status": "failed", "error": {"code": "server_error", "message": "Oops"}, "output": [],
        });
        for (response, expected) in [
            (cut(half, "max_output_tokens"), "limit while calling"),
            (cut(json!([]), "content_filter"), "content_filter"),
            (failed, "Oops (code: server_error) (status: 500)"),
        ] {
            for output in both(response) {
                let error = format!("{:#}", output.unwrap_err());
                assert!(error.contains(expected), "{error}");
            }
        }
        let error = json!({"type": "error", "code": "rate_limit_exceeded", "message": "Slow down"});
        let error = stream(vec![error]).unwrap_err().to_string();
        assert_eq!(error, "Slow down (code: rate_limit_exceeded)");
        assert!(stream(vec![]).is_err(), "it never ended");
    }

    #[test]
    fn writing_to_the_cache_has_its_price() {
        let response = json!({
            "status": "completed", "output": [{
                "type": "message", "content": [{"type": "refusal", "refusal": "I can't."}],
            }],
            "usage": {
                "input_tokens": 1000, "output_tokens": 9,
                "input_tokens_details": {
                    "cached_tokens": 300, "cache_write_tokens": 600,
                    "cache_write_tokens_details": {"ttl_30m_tokens": 400, "ttl_12h_tokens": 200},
                },
            },
        });
        for output in both(response) {
            let output = output.unwrap();
            assert_eq!(output.text, "I can't.");
            assert_eq!(
                (output.input_tokens, output.cached_tokens),
                (Some(1000), Some(300))
            );
            assert_eq!(output.cache_write_extra, 400);
        }
    }
}

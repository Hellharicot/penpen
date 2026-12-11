//! Mistral's chat API: close to OpenAI's, with structured content, references and
//! reasoning.
use crate::client::providers::helpers::nullable;
use crate::client::providers::openai_dialect::{
    DeltaToolCall, INCLUDE_USAGE, ReplyToolCall, RequestToolCall, Stop, StreamOptions, Tool,
    ToolCallDeltas, Usage, batch_size, read_tool_calls, text, tools,
};
use crate::client::providers::stream_writer::StreamWriter;
use crate::client::providers::stream_writer::{Sink, ThinkingBlock};
use crate::client::providers::wire_format::WireFormat;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, Message, MessageContent, MessageContentToolCalls,
    MessageRole, Model, ToolResult,
};
use crate::utils::strip_think_tag;

use anyhow::{Result, bail};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone)]
pub struct MistralFormat;

impl WireFormat for MistralFormat {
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
        let mut call_ids = CallIds::default();
        let messages = data.messages.into_iter();
        let messages = messages
            .flat_map(|v| build_messages(v, &mut call_ids))
            .collect();
        let mut request = Request {
            model: model.real_name().to_string(),
            messages,
            max_tokens: model.max_tokens_param(),
            temperature: data.temperature,
            top_p: data.top_p,
            reasoning_effort: None,
            reasoning: None,
            reasoning_fields: Map::new(),
            params,
            tools: data.functions.filter(|v| !v.is_empty()).map(tools),
            stream: data.stream.then_some(true),
            stream_options: data.stream.then_some(INCLUDE_USAGE),
        };
        // `reasoning` is an effort, or an object whose fields go straight into the body.
        match model.reasoning() {
            Some(Value::String(effort)) => request.reasoning_effort = Some(effort.clone()),
            Some(Value::Object(fields)) => request.reasoning_fields = fields.clone(),
            other => request.reasoning = other.cloned(),
        }
        Ok(request)
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let choice = response.choices.into_iter().next();
        let message = choice.map(|v| v.message).unwrap_or_default();
        let mut text = String::new();
        let mut out = |v: &str| -> Result<()> {
            text.push_str(v);
            Ok(())
        };
        let mut renderer = OutputRenderer::default();
        let reasoning = reasoning_text(&message.reasoning_content, &message.reasoning);
        renderer.thinking.thinking(reasoning, &mut out)?;
        renderer.content(&message.content, &mut out)?;
        renderer.finish(&mut out)?;
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text,
            tool_calls: read_tool_calls(message.tool_calls)?,
            id: response.id,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            cached_tokens: usage.cached_tokens(),
        })
    }

    fn on_event(
        &self,
        state: &mut StreamState,
        event: Event,
        out: &mut StreamWriter,
    ) -> Result<()> {
        if let Some(message) = event.error.as_ref().and_then(|v| v["message"].as_str()) {
            bail!("{message}");
        }
        if let Some(usage) = event.usage {
            usage.write(out);
        }
        let delta = event.choices.into_iter().next().map(|v| v.delta);
        let delta = delta.unwrap_or_default();
        // The renderer handles the reasoning block itself.
        let renderer = &mut state.renderer;
        renderer.content(&delta.content, &mut |v| out.raw_text(v))?;
        let reasoning = reasoning_text(&delta.reasoning_content, &delta.reasoning);
        renderer
            .thinking
            .thinking(reasoning, &mut |v| out.raw_text(v))?;
        for piece in delta.tool_calls {
            state.calls.push(piece);
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        state.renderer.finish(&mut |v| out.raw_text(v))?;
        state.calls.finish(out)
    }
}

#[derive(Default)]
pub struct StreamState {
    renderer: OutputRenderer,
    calls: ToolCallDeltas,
}

/// What users can set under `params:` in `config.yaml`.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    random_seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<Stop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    /// Prepends Mistral's safety prompt.
    #[serde(skip_serializing_if = "Option::is_none")]
    safe_prompt: Option<bool>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Value>,
    #[serde(flatten)]
    reasoning_fields: Map<String, Value>,
    #[serde(flatten)]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum RequestMessage {
    Content {
        role: MessageRole,
        content: MessageContent,
    },
    ToolCalls {
        role: MessageRole,
        tool_calls: Vec<RequestToolCall>,
        /// Mistral rejects an empty content beside tool calls.
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
    ToolResult {
        role: MessageRole,
        tool_call_id: String,
        name: String,
        content: String,
    },
}

/// Mistral requires an id for every call, even those that came without one.
#[derive(Default)]
struct CallIds {
    generated: usize,
}

impl CallIds {
    fn get_or_generate(&mut self, id: &Option<String>) -> String {
        id.clone().unwrap_or_else(|| {
            self.generated += 1;
            format!("call{:05}", self.generated)
        })
    }
}

fn build_messages(message: Message, call_ids: &mut CallIds) -> Vec<RequestMessage> {
    let Message { role, content } = message;
    let text = |text: String| MessageContent::Text(text);
    let content = match (role, content) {
        (_, MessageContent::ToolCalls(calls)) => return build_tool_exchanges(calls, call_ids),
        (MessageRole::System, content) => match content.to_text() {
            system if system.is_empty() => return vec![],
            system => text(system),
        },
        // Past reasoning is not sent back.
        (MessageRole::Assistant, content) => text(strip_think_tag(&content.to_text()).into_owned()),
        (_, content) => content,
    };
    let role = match role {
        MessageRole::System | MessageRole::Assistant => role,
        _ => MessageRole::User,
    };
    vec![RequestMessage::Content { role, content }]
}

/// Calls made one after the other become one exchange each, and calls made together
/// share one. The text goes with the first.
fn build_tool_exchanges(
    calls: MessageContentToolCalls,
    call_ids: &mut CallIds,
) -> Vec<RequestMessage> {
    let text = strip_think_tag(&calls.text);
    let text = Some(text.trim()).filter(|v| !v.is_empty());
    let batch_size = batch_size(calls.sequence, calls.tool_results.len());
    let mut messages = vec![];
    for (i, results) in calls.tool_results.chunks(batch_size).enumerate() {
        let text = text.filter(|_| i == 0).map(|v| v.to_string());
        messages.extend(build_tool_exchange(results, text, call_ids));
    }
    messages
}

fn build_tool_exchange(
    results: &[ToolResult],
    text: Option<String>,
    call_ids: &mut CallIds,
) -> Vec<RequestMessage> {
    let mut tool_calls = vec![];
    let mut tool_messages = vec![];
    for ToolResult { call, output } in results {
        let id = call_ids.get_or_generate(&call.id);
        tool_calls.push(RequestToolCall::new(call, Some(id.clone())));
        tool_messages.push(RequestMessage::ToolResult {
            role: MessageRole::Tool,
            tool_call_id: id,
            name: call.name.clone(),
            content: output.to_string(),
        });
    }
    let assistant = RequestMessage::ToolCalls {
        role: MessageRole::Assistant,
        tool_calls,
        content: text,
    };
    tool_messages.insert(0, assistant);
    tool_messages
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
    #[serde(default, deserialize_with = "nullable")]
    content: Content,
    reasoning_content: Option<Value>,
    reasoning: Option<Value>,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<ReplyToolCall>,
}

/// Plain text, or chunks of several kinds.
#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Chunks(Vec<Chunk>),
    Chunk(Chunk),
    #[default]
    None,
    /// Ignored.
    Other(IgnoredAny),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Chunk {
    Text {
        #[serde(default, deserialize_with = "nullable")]
        text: String,
    },
    Thinking {
        #[serde(default, deserialize_with = "nullable")]
        thinking: Thinking,
    },
    ToolReference {
        #[serde(default, deserialize_with = "nullable")]
        title: String,
        #[serde(default, deserialize_with = "nullable")]
        url: String,
    },
    ToolFile {
        #[serde(default, deserialize_with = "nullable")]
        file_id: String,
        file_name: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Thinking {
    Text(String),
    Parts(Vec<TextPart>),
    #[default]
    None,
    /// Ignored.
    Other(IgnoredAny),
}

#[derive(Deserialize)]
struct TextPart {
    text: Option<String>,
}

/// Reasoning sent beside the content, whose field name varies. Empty when absent.
fn reasoning_text<'a>(
    reasoning_content: &'a Option<Value>,
    reasoning: &'a Option<Value>,
) -> &'a str {
    [text(reasoning_content), text(reasoning)]
        .into_iter()
        .flatten()
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

// ---- Stream --------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Event {
    error: Option<Value>,
    usage: Option<Usage>,
    #[serde(default, deserialize_with = "nullable")]
    choices: Vec<StreamChoice>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default, deserialize_with = "nullable")]
    delta: Delta,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default, deserialize_with = "nullable")]
    content: Content,
    reasoning_content: Option<Value>,
    reasoning: Option<Value>,
    #[serde(default, deserialize_with = "nullable")]
    tool_calls: Vec<DeltaToolCall>,
}

// ---- Rendering -----------------------------------------------------------------

/// Renders the content as text: references become `[n]` with a list of sources at
/// the end, and reasoning goes in a `<think>` block.
#[derive(Debug, Default)]
struct OutputRenderer {
    thinking: ThinkingBlock,
    references: Vec<(String, String)>,
}

impl OutputRenderer {
    fn content(&mut self, content: &Content, out: Sink) -> Result<()> {
        match content {
            Content::Text(text) => self.thinking.text(text, out),
            Content::Chunks(chunks) => chunks.iter().try_for_each(|v| self.chunk(v, out)),
            Content::Chunk(chunk) => self.chunk(chunk, out),
            Content::None | Content::Other(_) => Ok(()),
        }
    }

    fn chunk(&mut self, chunk: &Chunk, out: Sink) -> Result<()> {
        match chunk {
            Chunk::Text { text } => self.thinking.text(text, out),
            Chunk::Thinking { thinking } => self.thinking_chunk(thinking, out),
            Chunk::ToolReference { title, url } => {
                let index = self.add_reference(title, url);
                self.thinking.text(&format!("[{index}]"), out)
            }
            Chunk::ToolFile { file_id, file_name } => {
                let file_name = file_name.as_deref().unwrap_or(file_id);
                let text = format!("[file: {file_name} ({file_id})]");
                self.thinking.text(&text, out)
            }
            Chunk::Other => Ok(()),
        }
    }

    fn thinking_chunk(&mut self, thinking: &Thinking, out: Sink) -> Result<()> {
        match thinking {
            Thinking::Text(text) => self.thinking.thinking(text, out),
            Thinking::Parts(parts) => parts
                .iter()
                .filter_map(|v| v.text.as_deref())
                .try_for_each(|v| self.thinking.thinking(v, out)),
            Thinking::None | Thinking::Other(_) => Ok(()),
        }
    }

    fn add_reference(&mut self, title: &str, url: &str) -> usize {
        let key = if url.is_empty() { title } else { url };
        if let Some(index) = self.references.iter().position(|(k, _)| k == key) {
            return index + 1;
        }
        let display = match (title.is_empty(), url.is_empty()) {
            (false, false) => format!("[{title}]({url})"),
            (true, false) => url.to_string(),
            _ => title.to_string(),
        };
        self.references.push((key.to_string(), display));
        self.references.len()
    }

    fn finish(&mut self, out: Sink) -> Result<()> {
        self.thinking.close(out)?;
        if self.references.is_empty() {
            return Ok(());
        }
        let references = std::mem::take(&mut self.references);
        let lines: Vec<String> = references
            .iter()
            .enumerate()
            .map(|(i, (_, display))| format!("- [{}] {display}", i + 1))
            .collect();
        out(&format!("\n\nSources:\n{}\n", lines.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::MistralFormat;
    use crate::client::FunctionDeclaration;
    use crate::client::ToolResult;
    use crate::client::providers::stream_writer::StreamWriter;
    use crate::client::providers::wire_format::ChatFormat;
    use crate::client::{
        ChatCompletionsData, ImageUrl, Message, MessageContent, MessageContentPart,
        MessageContentToolCalls, MessageRole, Model, SseHandler, ToolCall,
    };
    use crate::utils::create_abort_signal;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tokio::sync::mpsc::unbounded_channel;

    fn model() -> Model {
        Model::new("mistral", "mistral-large-latest")
    }

    fn build_body(data: ChatCompletionsData, model: &Model) -> serde_json::Value {
        MistralFormat
            .build_body(data, &serde_json::Map::new(), model)
            .unwrap()
    }

    fn data(messages: Vec<Message>, stream: bool) -> ChatCompletionsData {
        ChatCompletionsData {
            messages,
            temperature: Some(0.3),
            top_p: None,
            functions: None,
            stream,
        }
    }

    #[test]
    fn test_build_body() {
        let call = ToolCall::new(
            "get_weather".into(),
            json!({"city": "Paris"}),
            Some("abc123XYZ".into()),
        );
        let messages = vec![
            Message::new(MessageRole::System, MessageContent::Text("Be brief".into())),
            Message::new(MessageRole::User, MessageContent::Text("Hi".into())),
            Message::new(
                MessageRole::Assistant,
                MessageContent::Text("<think>\nhmm\n</think>\n\nHello".into()),
            ),
            Message::new(
                MessageRole::User,
                MessageContent::Array(vec![
                    MessageContentPart::Text {
                        text: "What is this?".into(),
                    },
                    MessageContentPart::ImageUrl {
                        image_url: ImageUrl {
                            url: "data:image/png;base64,AAA".into(),
                        },
                    },
                ]),
            ),
            Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(MessageContentToolCalls::new(
                    vec![ToolResult::new(call, json!({"temp": 20}))],
                    String::new(),
                )),
            ),
        ];
        let mut data = data(messages, true);
        data.functions = Some(vec![
            serde_json::from_value::<FunctionDeclaration>(json!({
                "name": "get_weather",
                "description": "Get weather",
                "parameters": {"type": "object", "properties": {}}
            }))
            .unwrap(),
        ]);
        let body = build_body(data, &model());
        assert_eq!(body["model"], "mistral-large-latest");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"], json!({"include_usage": true}));
        assert_eq!(body["temperature"], 0.3);
        assert!(body.get("store").is_none());
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "get_weather");
        assert_eq!(
            body["messages"],
            json!([
                {"role": "system", "content": "Be brief"},
                {"role": "user", "content": "Hi"},
                {"role": "assistant", "content": "Hello"},
                {"role": "user", "content": [
                    {"type": "text", "text": "What is this?"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
                ]},
                {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "abc123XYZ",
                        "type": "function",
                        "function": {
                            "name": "get_weather",
                            "arguments": "{\"city\":\"Paris\"}"
                        }
                    }]
                },
                {
                    "role": "tool",
                    "tool_call_id": "abc123XYZ",
                    "name": "get_weather",
                    "content": "{\"temp\":20}"
                }
            ])
        );
    }

    #[test]
    fn assistant_toolcalls_without_text_is_valid() {
        // Bug C8 : un message assistant ToolCalls avec tool_results non vide et
        // texte vide doit produire `tool_calls: [...]` non vide et AUCUN content,
        // sinon l'API Mistral rejette le message ("must have either content or
        // tool_calls, but not none").
        let call = ToolCall {
            id: Some("call00001".into()),
            name: "read_spec".into(),
            arguments: json!({"path": "BACKLOG.md"}),
        };
        let messages = vec![
            Message::new(MessageRole::System, MessageContent::Text("sys".into())),
            Message::new(MessageRole::User, MessageContent::Text("go".into())),
            Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(MessageContentToolCalls::new(
                    vec![ToolResult::new(call, json!({"content": "..."}))],
                    String::new(),
                )),
            ),
        ];
        let body = build_body(data(messages, true), &model());
        let assistant = &body["messages"][2];
        assert_eq!(assistant["role"], "assistant");
        assert!(
            assistant.get("content").is_none(),
            "pas de content quand le texte est vide"
        );
        let calls = assistant["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1, "tool_calls ne doit jamais être vide ici");
        assert_eq!(calls[0]["function"]["name"], "read_spec");
    }

    #[test]
    fn test_extract_chat_completion() {
        let data = json!({
            "id": "chatcmpl_1",
            "object": "chat.completion",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": [{"type": "text", "text": "Let me think."}]},
                        {"type": "text", "text": "Done."}
                    ],
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": {"name": "notify", "arguments": "{\"x\":1}"}
                    }]
                }
            }],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 25,
                "prompt_tokens_details": {"cached_tokens": 80}
            }
        });
        let output = MistralFormat.parse_reply(&data).unwrap();
        assert_eq!(output.text, "<think>\nLet me think.\n</think>\n\nDone.");
        assert_eq!(output.id.as_deref(), Some("chatcmpl_1"));
        assert_eq!(output.input_tokens, Some(100));
        assert_eq!(output.output_tokens, Some(25));
        assert_eq!(output.cached_tokens, Some(80));
        assert_eq!(output.tool_calls.len(), 1);
    }

    #[test]
    fn test_extract_chat_completion_with_reasoning_content() {
        // Non-streaming : le reasoning renvoyé dans message["reasoning_content"]
        // (ou message["reasoning"]) doit être rendu en <think> AVANT le content.
        let data = json!({
            "id": "chatcmpl_2",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "reasoning_content": "je réfléchis étape par étape",
                    "content": "Réponse."
                }
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5}
        });
        let output = MistralFormat.parse_reply(&data).unwrap();
        assert_eq!(
            output.text,
            "<think>\nje réfléchis étape par étape\n</think>\n\nRéponse."
        );
        assert!(output.tool_calls.is_empty());

        // Variante avec le champ "reasoning".
        let data = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "reasoning": "autre think",
                    "content": "OK."
                }
            }]
        });
        let output = MistralFormat.parse_reply(&data).unwrap();
        assert_eq!(output.text, "<think>\nautre think\n</think>\n\nOK.");

        // Sans reasoning : inchangé.
        let data = json!({
            "choices": [{
                "message": {"role": "assistant", "content": "Hello."}
            }]
        });
        let output = MistralFormat.parse_reply(&data).unwrap();
        assert_eq!(output.text, "Hello.");
    }

    #[test]
    fn test_stream_events_with_usage() {
        let (tx, mut rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut parser = MistralFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        let events = [
            json!({"choices": [{"delta": {"content": [{"type": "thinking", "thinking": [{"type": "text", "text": "ponder"}]}]}}]}),
            json!({"choices": [{"delta": {"content": "Hel"}}]}),
            json!({
                "choices": [{"delta": {"content": "lo"}, "finish_reason": "stop"}],
                "usage": {
                    "prompt_tokens": 120,
                    "completion_tokens": 15,
                    "prompt_tokens_details": {"cached_tokens": 90}
                }
            }),
        ];
        for event in events {
            parser.on_event("", &event, &mut writer).unwrap();
        }
        parser.on_end(&mut writer).unwrap();
        writer.finish().unwrap();
        rx.close();
        let (text, calls, usage) = handler.take_with_usage();
        assert_eq!(text, "<think>\nponder\n</think>\n\nHello");
        assert!(calls.is_empty());
        assert_eq!(usage, Some((120, 90, 15)));
    }

    #[test]
    fn test_build_body_reasoning_object() {
        let mut m = model();
        m.data_mut().reasoning = Some(json!({"reasoning_effort": "medium"}));
        let body = build_body(
            data(
                vec![Message::new(
                    MessageRole::User,
                    MessageContent::Text("Hi".into()),
                )],
                false,
            ),
            &m,
        );
        assert_eq!(body["reasoning_effort"], "medium");
        assert!(body.get("reasoning").is_none());
    }

    #[test]
    fn test_build_body_reasoning_string() {
        let mut m = model();
        m.data_mut().reasoning = Some(json!("none"));
        let body = build_body(
            data(
                vec![Message::new(
                    MessageRole::User,
                    MessageContent::Text("Hi".into()),
                )],
                false,
            ),
            &m,
        );
        assert_eq!(body["reasoning_effort"], "none");
        assert!(body.get("reasoning").is_none());
    }

    #[test]
    fn test_build_body_without_reasoning() {
        let body = build_body(
            data(
                vec![Message::new(
                    MessageRole::User,
                    MessageContent::Text("Hi".into()),
                )],
                false,
            ),
            &model(),
        );
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("reasoning").is_none());
    }

    #[test]
    fn test_stream_reasoning_content_delta() {
        let (tx, mut rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut parser = MistralFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        let events = [
            json!({"choices": [{"delta": {"reasoning_content": "let me "}}]}),
            json!({"choices": [{"delta": {"reasoning": "think"}}]}),
            json!({"choices": [{"delta": {"content": "Done."}}]}),
        ];
        for event in events {
            parser.on_event("", &event, &mut writer).unwrap();
        }
        parser.on_end(&mut writer).unwrap();
        writer.finish().unwrap();
        rx.close();
        let (text, calls, usage) = handler.take_with_usage();
        assert_eq!(text, "<think>\nlet me think\n</think>\n\nDone.");
        assert!(calls.is_empty());
        assert!(usage.is_none());
    }
}

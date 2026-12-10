use super::body::set_some;
use super::format::{ChatFormat, StreamParser};
use super::openai::{build_tool_call, build_tools, write_usage};
use crate::client::stream_writer::{StreamWriter, parse_arguments};
use crate::client::thinking::{Sink, ThinkingBlock};
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, Message, MessageContent, MessageContentToolCalls,
    Model, ToolCall, ToolResult,
};
use crate::utils::strip_think_tag;

use anyhow::{Result, bail};
use serde_json::{Value, json};

/// Close to OpenAI's format, with structured content, references and reasoning.
pub struct MistralFormat;

impl ChatFormat for MistralFormat {
    fn build_body(&self, data: ChatCompletionsData, model: &Model) -> Result<Value> {
        let mut call_ids = CallIds::default();
        let messages: Vec<Value> = data
            .messages
            .into_iter()
            .flat_map(|message| build_message(message, &mut call_ids))
            .collect();

        let mut body = json!({
            "model": model.real_name(),
            "messages": messages,
        });
        set_some(&mut body, "max_tokens", model.max_tokens_param());
        set_some(&mut body, "temperature", data.temperature);
        set_some(&mut body, "top_p", data.top_p);
        if let Some(reasoning) = model.reasoning() {
            set_reasoning(&mut body, reasoning);
        }
        let functions = data.functions.filter(|v| !v.is_empty());
        set_some(&mut body, "tools", functions.as_deref().map(build_tools));
        if data.stream {
            body["stream"] = true.into();
            body["stream_options"] = json!({ "include_usage": true });
        }
        Ok(body)
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let message = &reply["choices"][0]["message"];
        let text = render_message(message)?;
        let tool_calls = parse_tool_calls(&message["tool_calls"])?;
        if text.is_empty() && tool_calls.is_empty() {
            bail!("Invalid response data: {reply}");
        }
        Ok(ChatCompletionsOutput {
            text,
            tool_calls,
            id: reply["id"].as_str().map(|v| v.to_string()),
            input_tokens: reply["usage"]["prompt_tokens"].as_u64(),
            output_tokens: reply["usage"]["completion_tokens"].as_u64(),
            cached_tokens: reply["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64(),
        })
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(MistralStream::default())
    }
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

fn build_message(message: Message, call_ids: &mut CallIds) -> Vec<Value> {
    let Message { role, content } = message;
    if let MessageContent::ToolCalls(calls) = content {
        return build_tool_exchanges(calls, call_ids);
    }
    if role.is_system() {
        let text = content.to_text();
        return match text.is_empty() {
            true => vec![],
            false => vec![json!({ "role": "system", "content": text })],
        };
    }
    if role.is_assistant() {
        return vec![
            json!({ "role": "assistant", "content": strip_think_tag(&content.to_text()) }),
        ];
    }
    vec![json!({ "role": "user", "content": content })]
}

/// Calls made one after the other become one exchange each, and calls made together
/// share one. The text goes with the first.
fn build_tool_exchanges(calls: MessageContentToolCalls, call_ids: &mut CallIds) -> Vec<Value> {
    let text = strip_think_tag(&calls.text);
    let text = Some(text.trim()).filter(|v| !v.is_empty());
    let batch_size = match calls.sequence {
        true => 1,
        false => calls.tool_results.len().max(1),
    };
    let mut messages = vec![];
    for (i, results) in calls.tool_results.chunks(batch_size).enumerate() {
        let text = text.filter(|_| i == 0);
        messages.extend(build_tool_exchange(results, text, call_ids));
    }
    messages
}

fn build_tool_exchange(
    results: &[ToolResult],
    text: Option<&str>,
    call_ids: &mut CallIds,
) -> Vec<Value> {
    let mut tool_calls = vec![];
    let mut tool_messages = vec![];
    for ToolResult { call, output } in results {
        let id = call_ids.get_or_generate(&call.id);
        tool_calls.push(build_tool_call(call, &json!(id)));
        tool_messages.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "name": call.name,
            "content": output.to_string(),
        }));
    }
    let mut assistant_message = json!({ "role": "assistant", "tool_calls": tool_calls });
    set_some(&mut assistant_message, "content", text);
    tool_messages.insert(0, assistant_message);
    tool_messages
}

/// `reasoning` is an effort, or an object whose fields go straight into the body.
fn set_reasoning(body: &mut Value, reasoning: &Value) {
    match reasoning {
        Value::String(effort) => body["reasoning_effort"] = effort.clone().into(),
        Value::Object(fields) => {
            for (key, value) in fields {
                body[key] = value.clone();
            }
        }
        other => body["reasoning"] = other.clone(),
    }
}

fn render_message(message: &Value) -> Result<String> {
    let mut text = String::new();
    let mut out = |v: &str| -> Result<()> {
        text.push_str(v);
        Ok(())
    };
    let mut renderer = OutputRenderer::default();
    renderer
        .thinking
        .thinking(reasoning_text(message), &mut out)?;
    renderer.content(&message["content"], &mut out)?;
    renderer.finish(&mut out)?;
    Ok(text)
}

/// Reasoning sent beside the content, whose field name varies. Empty when absent.
fn reasoning_text(message: &Value) -> &str {
    ["reasoning_content", "reasoning"]
        .into_iter()
        .filter_map(|field| message[field].as_str())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

fn parse_tool_calls(calls: &Value) -> Result<Vec<ToolCall>> {
    let mut tool_calls = vec![];
    for call in calls.as_array().into_iter().flatten() {
        let name = call["function"]["name"].as_str().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let arguments = parse_call_arguments(name, &call["function"]["arguments"])?;
        let id = call["id"].as_str().map(|v| v.to_string());
        tool_calls.push(ToolCall::new(name.to_string(), arguments, id));
    }
    Ok(tool_calls)
}

#[derive(Default)]
struct MistralStream {
    renderer: OutputRenderer,
}

impl StreamParser for MistralStream {
    fn on_event(&mut self, _event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        if let Some(err_msg) = data["error"]["message"].as_str() {
            bail!("{err_msg}");
        }
        write_usage(data, out);
        let delta = &data["choices"][0]["delta"];
        self.renderer
            .content(&delta["content"], &mut |v| out.raw_text(v))?;
        self.renderer
            .thinking
            .thinking(reasoning_text(delta), &mut |v| out.raw_text(v))?;
        for item in delta["tool_calls"].as_array().into_iter().flatten() {
            out.tool_call_delta(item)?;
        }
        Ok(())
    }

    fn on_end(&mut self, out: &mut StreamWriter) -> Result<()> {
        self.renderer.finish(&mut |v| out.raw_text(v))
    }
}

fn parse_call_arguments(name: &str, arguments: &Value) -> Result<Value> {
    match arguments {
        Value::String(arguments) => parse_arguments(name, arguments),
        Value::Null => Ok(json!({})),
        arguments => Ok(arguments.clone()),
    }
}

#[derive(Debug, Default)]
struct OutputRenderer {
    thinking: ThinkingBlock,
    references: Vec<(String, String)>,
}

impl OutputRenderer {
    fn content(&mut self, content: &Value, out: Sink) -> Result<()> {
        match content {
            Value::String(text) => self.thinking.text(text, out),
            Value::Array(chunks) => chunks.iter().try_for_each(|v| self.chunk(v, out)),
            Value::Object(_) => self.chunk(content, out),
            _ => Ok(()),
        }
    }

    fn chunk(&mut self, chunk: &Value, out: Sink) -> Result<()> {
        match chunk["type"].as_str() {
            Some("text") => {
                let text = chunk["text"].as_str().unwrap_or_default();
                self.thinking.text(text, out)
            }
            Some("thinking") => self.thinking_chunk(&chunk["thinking"], out),
            Some("tool_reference") => {
                let index = self.add_reference(chunk);
                self.thinking.text(&format!("[{index}]"), out)
            }
            Some("tool_file") => {
                let file_id = chunk["file_id"].as_str().unwrap_or_default();
                let file_name = chunk["file_name"].as_str().unwrap_or(file_id);
                let text = format!("[file: {file_name} ({file_id})]");
                self.thinking.text(&text, out)
            }
            _ => Ok(()),
        }
    }

    fn thinking_chunk(&mut self, thinking: &Value, out: Sink) -> Result<()> {
        if let Some(text) = thinking.as_str() {
            return self.thinking.thinking(text, out);
        }
        let parts = thinking.as_array().into_iter().flatten();
        parts
            .filter_map(|v| v["text"].as_str())
            .try_for_each(|v| self.thinking.thinking(v, out))
    }

    fn add_reference(&mut self, chunk: &Value) -> usize {
        let title = chunk["title"].as_str().unwrap_or_default();
        let url = chunk["url"].as_str().unwrap_or_default();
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
    use super::{ChatFormat, MistralFormat, json};
    use crate::client::FunctionDeclaration;
    use crate::client::ToolResult;
    use crate::client::stream_writer::StreamWriter;
    use crate::client::{
        ChatCompletionsData, ImageUrl, Message, MessageContent, MessageContentPart,
        MessageContentToolCalls, MessageRole, Model, SseHandler, ToolCall,
    };
    use crate::utils::create_abort_signal;
    use pretty_assertions::assert_eq;
    use tokio::sync::mpsc::unbounded_channel;

    fn model() -> Model {
        Model::new("mistral", "mistral-large-latest")
    }

    fn build_body(data: ChatCompletionsData, model: &Model) -> serde_json::Value {
        MistralFormat.build_body(data, model).unwrap()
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

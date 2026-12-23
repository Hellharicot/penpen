//! Snapshots of every provider's wire traffic: the exact request PenPen sends, and
//! what it makes of canned responses. One JSON file per provider in `tests/provider_traffic/`.
//!
//! After an intended change, run the tests with `UPDATE_SNAPSHOTS=1` and review the
//! diff of those files.
use super::known_models::ALL_PROVIDER_MODELS;
use super::pipeline::{fetch_models, init_client};
use super::providers::{find_provider, list_client_types};
use crate::base::create_abort_signal;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, FunctionDeclaration, ImageUrl, Message,
    MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole, Model, SseEvent,
    StreamCollector, ToolCall, ToolResult,
};
use crate::domain::client::{Client, StreamSink};
use crate::domain::config::providers::{ModelData, ProviderEntry};
use crate::domain::config::settings::{ProviderSettings, Shared};

use anyhow::Result;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;
use std::thread::JoinHandle;

static SERVER: Mutex<Option<String>> = Mutex::new(None);

/// Sends a request to the local server instead, keeping the real URL in its path.
pub fn redirect(url: String) -> String {
    match &*SERVER.lock() {
        Some(server) => format!("{server}/{url}"),
        None => url,
    }
}

struct Reply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn json(body: Value) -> Self {
        Self {
            status: 200,
            content_type: "application/json",
            body: body.to_string().into_bytes(),
        }
    }

    fn sse(events: &[Value], done: bool) -> Self {
        let mut body: String = events.iter().map(|v| format!("data: {v}\n\n")).collect();
        if done {
            body.push_str("data: [DONE]\n\n");
        }
        Self {
            status: 200,
            content_type: "text/event-stream",
            body: body.into_bytes(),
        }
    }
}

/// Serves one request and returns it, with volatile headers removed.
fn serve_once(reply: Reply) -> JoinHandle<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    *SERVER.lock() = Some(format!("http://{}", listener.local_addr().unwrap()));
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let url = line.split(' ').nth(1).unwrap()[1..].to_string();
        let mut headers = Map::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let Some((name, value)) = line.trim_end().split_once(": ") else {
                break;
            };
            let name = name.to_ascii_lowercase();
            match name.as_str() {
                "content-length" => length = value.parse().unwrap(),
                "host" if value.starts_with("127.0.0.1") => {}
                "accept" => {}
                _ => {
                    headers.insert(name, value.into());
                }
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let head = format!(
            "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            reply.status,
            reply.content_type,
            reply.body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(&reply.body).unwrap();
        json!({
            "url": url,
            "headers": headers,
            "body": serde_json::from_slice::<Value>(&body).unwrap_or_default(),
        })
    })
}

fn make_client(entry: &Value, model: ModelData) -> Box<dyn Client> {
    let name = entry["name"].as_str().unwrap();
    let settings = Shared::<ProviderSettings>::default();
    settings.write().clients = vec![serde_json::from_value(entry.clone()).unwrap()];
    let model = Model::from_config(name, &[model]).remove(0);
    init_client(&settings, model).unwrap()
}

async fn send_chat(
    client: &dyn Client,
    data: ChatCompletionsData,
) -> Result<ChatCompletionsOutput> {
    client.chat_completions(data).await
}

async fn send_chat_streaming(
    client: &dyn Client,
    handler: &mut dyn StreamSink,
    data: ChatCompletionsData,
) -> Result<()> {
    client.chat_completions_streaming(handler, data).await
}

fn outcome(result: Result<Value>) -> Value {
    result.unwrap_or_else(|err| json!({"error": format!("{err:#}")}))
}

fn chat_model() -> ModelData {
    serde_json::from_value(json!({
        "name": "test-model",
        "max_output_tokens": 1000,
        "require_max_tokens": true,
    }))
    .unwrap()
}

fn user(text: &str) -> Message {
    Message::new(MessageRole::User, MessageContent::Text(text.into()))
}

/// One of everything a conversation can hold.
fn rich_chat(stream: bool) -> ChatCompletionsData {
    let call = |id: &str, city: &str| {
        let call = ToolCall::new("weather".into(), json!({"city": city}), Some(id.into()))
            .with_thought_signature(Some(format!("sig-{id}")));
        ToolResult::new(call, json!({"sky": "clear"}))
    };
    let calls = |results| {
        let text = "<think>\nso\n</think>\n\nLet me check.";
        let calls = MessageContentToolCalls::new(results, text.into());
        Message::new(MessageRole::Assistant, MessageContent::ToolCalls(calls))
    };
    let functions: Vec<FunctionDeclaration> = serde_json::from_value(json!([
        {
            "name": "weather",
            "description": "Current weather",
            "parameters": {
                "type": "object",
                "properties": {"city": {"type": "string"}},
                "required": ["city"],
            },
        },
        {
            "name": "now",
            "description": "Current time",
            "parameters": {"type": "object", "properties": {}},
        },
    ]))
    .unwrap();
    ChatCompletionsData {
        messages: vec![
            Message::new(
                MessageRole::System,
                MessageContent::Text("Be brief.".into()),
            ),
            user("Hello"),
            Message::new(
                MessageRole::Assistant,
                MessageContent::Text("<think>\nhm\n</think>\n\nHi!".into()),
            ),
            Message::new(
                MessageRole::User,
                MessageContent::Array(vec![
                    MessageContentPart::Text {
                        text: "Weather here?".into(),
                    },
                    MessageContentPart::ImageUrl {
                        image_url: ImageUrl {
                            url: "data:image/png;base64,QUJD".into(),
                        },
                    },
                ]),
            ),
            calls(vec![call("call-1", "Paris"), call("call-2", "Oslo")]),
            user("And twice in a row?"),
            calls(vec![call("call-3", "Rome")]),
            calls(vec![call("call-4", "Bern")]),
        ],
        temperature: Some(0.5),
        top_p: Some(0.25),
        functions: Some(functions),
        stream,
    }
}

fn simple_chat() -> ChatCompletionsData {
    ChatCompletionsData {
        messages: vec![user("Hello")],
        temperature: Some(0.5),
        top_p: Some(0.25),
        functions: None,
        stream: false,
    }
}

fn usage(output: &ChatCompletionsOutput) -> [Option<u64>; 3] {
    [
        output.input_tokens,
        output.cached_tokens,
        output.output_tokens,
    ]
}

async fn chat_case(client: &dyn Client, data: ChatCompletionsData, reply: Reply) -> Value {
    let server = serve_once(reply);
    let result = send_chat(client, data).await.map(|v| {
        json!({
            "text": v.text,
            "tool_calls": v.tool_calls,
            "usage": usage(&v),
        })
    });
    json!({"request": server.join().unwrap(), "result": outcome(result)})
}

async fn stream_case(client: &dyn Client, reply: Reply) -> Value {
    let server = serve_once(reply);
    let mut events = Vec::new();
    let mut handler = StreamCollector::new(
        |event| {
            events.push(event);
            Ok(())
        },
        create_abort_signal(),
    );
    let sent = send_chat_streaming(client, &mut handler, rich_chat(true)).await;
    let output = handler.into_output();
    let mut shown = String::new();
    for event in events {
        if let SseEvent::Text(v) | SseEvent::Thinking(v) = event {
            shown.push_str(&v);
        }
    }
    assert_eq!(shown, output.text);
    let usage = output.input_tokens.map(|_| usage(&output));
    let result = sent.map(|_| {
        json!({
            "text": output.text,
            "tool_calls": ToolCall::dedup(output.tool_calls),
            "usage": usage,
        })
    });
    json!({"request": server.join().unwrap(), "result": outcome(result)})
}

async fn models_case(entry: &Value, reply: Value) -> Value {
    let server = serve_once(Reply::json(reply));
    let entry = serde_json::from_value(entry.clone()).unwrap();
    let result = fetch_models(&entry, None).await.map(|v| json!(v));
    json!({"request": server.join().unwrap(), "result": outcome(result)})
}

fn check(name: &str, cases: Vec<(&str, Value)>) {
    *SERVER.lock() = None;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/provider_traffic")
        .join(format!("{name}.json"));
    let cases: Map<String, Value> = cases.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let actual = serde_json::to_string_pretty(&cases).unwrap() + "\n";
    if std::env::var("UPDATE_SNAPSHOTS").is_ok() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    pretty_assertions::assert_eq!(expected.replace("\r\n", "\n"), actual, "{name}");
}

fn api_error() -> Reply {
    Reply {
        status: 401,
        ..Reply::json(json!({"error": {"type": "auth", "message": "bad key"}}))
    }
}

fn openai_reply() -> Reply {
    Reply::json(json!({
        "id": "r1",
        "choices": [{"message": {
            "content": "Sunny.",
            "reasoning_content": "thinking",
            "tool_calls": [
                {"id": "c1", "function": {"name": "weather", "arguments": "{\"city\":\"Nice\"}"}},
                {"id": "c2", "function": {"name": "now", "arguments": "{}"}},
            ],
        }}],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "prompt_tokens_details": {"cached_tokens": 40},
        },
    }))
}

fn openai_events() -> Reply {
    let delta = |v: Value| json!({"choices": [{"delta": v}]});
    Reply::sse(
        &[
            delta(json!({"reasoning_content": "thin"})),
            delta(json!({"reasoning_content": "king"})),
            delta(json!({"content": "Sun"})),
            delta(json!({"content": "ny."})),
            delta(json!({"tool_calls": [
                {"index": 0, "id": "c1", "function": {"name": "weather", "arguments": ""}},
            ]})),
            delta(json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"city\":"}}]})),
            delta(json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"Nice\"}"}}]})),
            delta(json!({"tool_calls": [
                {"index": 1, "id": "c2", "function": {"name": "now", "arguments": ""}},
            ]})),
            json!({"choices": [], "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 20,
                "prompt_tokens_details": {"cached_tokens": 40},
            }}),
        ],
        true,
    )
}

fn claude_usage(output_tokens: u64) -> Value {
    json!({
        "input_tokens": 10, "cache_creation_input_tokens": 50, "cache_read_input_tokens": 40,
        "output_tokens": output_tokens,
    })
}

fn claude_reply() -> Reply {
    Reply::json(json!({
        "id": "r1", "type": "message", "role": "assistant",
        "content": [
            {"type": "thinking", "thinking": "thinking", "signature": "sig"},
            {"type": "text", "text": "Sunny."},
            {"type": "tool_use", "id": "c1", "name": "weather", "input": {"city": "Nice"}},
            {"type": "tool_use", "id": "c2", "name": "now", "input": {}},
        ],
        "stop_reason": "tool_use",
        "usage": claude_usage(20),
    }))
}

fn claude_events() -> Reply {
    let start = |index: u64, block: Value| json!({"type": "content_block_start", "index": index, "content_block": block});
    let delta =
        |index: u64, v: Value| json!({"type": "content_block_delta", "index": index, "delta": v});
    let stop = |index: u64| json!({"type": "content_block_stop", "index": index});
    let thinking = |v: &str| json!({"type": "thinking_delta", "thinking": v});
    let arguments = |v: &str| json!({"type": "input_json_delta", "partial_json": v});
    let call =
        |id: &str, name: &str| json!({"type": "tool_use", "id": id, "name": name, "input": {}});
    Reply::sse(
        &[
            json!({"type": "message_start", "message": {"content": [], "usage": claude_usage(1)}}),
            start(
                0,
                json!({"type": "thinking", "thinking": "", "signature": ""}),
            ),
            json!({"type": "ping"}),
            delta(0, thinking("thin")),
            delta(0, thinking("king")),
            delta(0, json!({"type": "signature_delta", "signature": "sig"})),
            stop(0),
            start(1, json!({"type": "text", "text": ""})),
            delta(1, json!({"type": "text_delta", "text": "Sunny."})),
            stop(1),
            start(2, call("c1", "weather")),
            delta(2, arguments("{\"city\":")),
            delta(2, arguments("\"Nice\"}")),
            stop(2),
            start(3, call("c2", "now")),
            delta(3, arguments("")),
            stop(3),
            json!({
                "type": "message_delta", "delta": {"stop_reason": "tool_use"},
                "usage": {"output_tokens": 20},
            }),
            json!({"type": "message_stop"}),
        ],
        false,
    )
}

fn gemini_reply() -> Reply {
    Reply::json(json!({
        "candidates": [{"content": {"parts": [
            {"text": "Sunny.", "thought": true},
            {"text": "Warm."},
            {"functionCall": {"id": "c1", "name": "weather", "args": {"city": "Nice"}}, "thoughtSignature": "sig-nice=="},
        ]}}],
        "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 20},
    }))
}

fn gemini_events() -> Reply {
    Reply::sse(
        &[
            json!({
                "candidates": [{"content": {"parts": [{"text": "Sun", "thought": true}]}}],
                "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 1},
            }),
            json!({
                "candidates": [{"content": {"parts": [
                    {"text": "ny."},
                    {"functionCall": {"id": "c1", "name": "weather", "args": {"city": "Nice"}}, "thoughtSignature": "sig-nice=="},
                ]}}],
                "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 20, "thoughtsTokenCount": 30},
            }),
        ],
        false,
    )
}

fn mistral_usage() -> Value {
    json!({
        "prompt_tokens": 100,
        "completion_tokens": 20,
        "total_tokens": 120,
        "prompt_tokens_details": {"cached_tokens": 40},
    })
}

fn mistral_reply() -> Reply {
    let text = |v: &str| json!({"type": "text", "text": v});
    Reply::json(json!({
        "id": "r1", "object": "chat.completion", "model": "m",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": [text("thin"), text("king")], "closed": true},
                text("Sunny"),
                {"type": "reference", "reference_ids": [1, "b"]},
                text("."),
            ],
            "tool_calls": [
                {"id": "c1", "index": 0, "type": "function",
                    "function": {"name": "weather", "arguments": "{\"city\":\"Nice\"}"}},
                {"id": "c2", "index": 1, "type": "function",
                    "function": {"name": "now", "arguments": "{}"}},
            ],
        }}],
        "usage": mistral_usage(),
    }))
}

fn mistral_events() -> Reply {
    let event = |delta: Value, finish_reason: Value| {
        json!({
            "id": "r1", "object": "chat.completion.chunk", "model": "m",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}],
        })
    };
    let delta = |content: Value| event(json!({"content": content}), json!(null));
    let text = |v: &str| json!({"type": "text", "text": v});
    let thinking = |v: &[Value]| json!({"type": "thinking", "thinking": v});
    let calls = json!({"content": "", "tool_calls": [
        {"id": "c1", "index": 0, "function": {"name": "weather", "arguments": "{\"city\":\"Nice\"}"}},
        {"id": "c2", "index": 1, "function": {"name": "now", "arguments": "{}"}},
    ]});
    let mut last = event(calls, json!("tool_calls"));
    last["usage"] = mistral_usage();
    Reply::sse(
        &[
            event(json!({"role": "assistant", "content": ""}), json!(null)),
            delta(json!([thinking(&[text("thin")])])),
            delta(json!([thinking(&[text("king")])])),
            delta(json!([thinking(&[]), text("Sun")])),
            delta(json!("ny.")),
            last,
        ],
        true,
    )
}

fn responses_output() -> Value {
    json!([
        {
            "type": "reasoning", "id": "rs1", "encrypted_content": "secret",
            "summary": [{"type": "summary_text", "text": "thinking"}],
        },
        {
            "type": "message", "id": "m1", "role": "assistant", "status": "completed",
            "phase": "commentary", "content": [{"type": "output_text", "text": "Sunny."}],
        },
        {
            "type": "function_call", "id": "f1", "call_id": "c1", "name": "weather",
            "arguments": "{\"city\":\"Nice\"}", "status": "completed",
        },
        {
            "type": "function_call", "id": "f2", "call_id": "c2", "name": "now",
            "arguments": "{}", "status": "completed",
        },
    ])
}

fn responses_end() -> Value {
    json!({
        "id": "r1", "object": "response", "status": "completed", "error": null,
        "incomplete_details": null, "output": responses_output(),
        "usage": {
            "input_tokens": 100, "output_tokens": 20, "total_tokens": 120,
            "input_tokens_details": {"cached_tokens": 40, "cache_write_tokens": 50},
            "output_tokens_details": {"reasoning_tokens": 5},
        },
    })
}

fn responses_events() -> Reply {
    let output = responses_output();
    let delta = |kind: &str, delta: &str, index: u64| json!({"type": format!("response.{kind}.delta"), "delta": delta, "output_index": index});
    let done = |index: usize| {
        let item = &output[index];
        json!({"type": "response.output_item.done", "output_index": index, "item": item})
    };
    Reply::sse(
        &[
            json!({"type": "response.created", "response": {"status": "in_progress"}}),
            json!({"type": "response.reasoning_summary_part.added", "summary_index": 0}),
            delta("reasoning_summary_text", "thin", 0),
            delta("reasoning_summary_text", "king", 0),
            done(0),
            delta("output_text", "Sun", 1),
            delta("output_text", "ny.", 1),
            done(1),
            delta("function_call_arguments", "{}", 2),
            done(2),
            done(3),
            json!({"type": "response.completed", "response": responses_end()}),
        ],
        false,
    )
}

async fn chat_cases(entry: &Value, reply: Reply, events: Reply) -> Vec<(&'static str, Value)> {
    let client = make_client(entry, chat_model());
    let client = client.as_ref();
    vec![
        ("chat", chat_case(client, rich_chat(false), reply).await),
        ("chat_stream", stream_case(client, events).await),
        (
            "chat_error",
            chat_case(client, simple_chat(), api_error()).await,
        ),
        ("stream_error", stream_case(client, api_error()).await),
    ]
}

#[tokio::test]
async fn openai() {
    let entry = json!({"type": "openai", "name": "snap-openai", "api_key": "key", "organization_id": "org"});
    let mut cases = chat_cases(&entry, Reply::json(responses_end()), responses_events()).await;
    let params = json!({"service_tier": "flex", "text": {"verbosity": "low"}});
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"data": [{"id": "gpt-b"}, {"id": "gpt-a"}, {"id": "whisper-1"}]});
    cases.push(("models", models_case(&entry, reply).await));
    check("openai", cases);
}

/// With the chat API, and without a key.
#[tokio::test]
async fn other_servers() {
    let entry =
        json!({"type": "openai", "name": "snap-local", "api_base": "http://local.test/v1/"});
    let mut cases = chat_cases(&entry, openai_reply(), openai_events()).await;
    let params = json!({"seed": 7, "stop": ["END"]});
    cases.push(("chat_params", params_case(&entry, params).await));
    check("other-servers", cases);
    // The address of OpenAI is not another server.
    let entry = json!({"type": "openai", "name": "o", "api_key": "key",
        "api_base": "https://eu.api.openai.com/v1/", "params": {"safety_identifier": "me"}});
    assert_eq!(init_error(entry, json!({"name": "m"})), "accepted");
}

#[tokio::test]
async fn azure_openai() {
    let entry = json!({"type": "azure-openai", "name": "snap-azure", "api_key": "key", "api_base": "https://res.openai.azure.test"});
    let cases = chat_cases(&entry, Reply::json(responses_end()), responses_events()).await;
    check("azure-openai", cases);
}

#[tokio::test]
async fn mistral() {
    let entry = json!({"type": "mistral", "name": "snap-mistral", "api_key": "key"});
    let mut cases = chat_cases(&entry, mistral_reply(), mistral_events()).await;
    let mut model = chat_model();
    model.reasoning = Some(json!("high"));
    let client = make_client(&entry, model);
    let case = chat_case(client.as_ref(), rich_chat(false), mistral_reply()).await;
    cases.push(("chat_reasoning", case["request"]["body"].clone()));
    let params = json!({
        "random_seed": 7, "stop": "END", "safe_prompt": true, "service_tier": "auto",
        "response_format": {"type": "json_object"},
    });
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"object": "list", "data": [
        {
            "id": "large-2611", "aliases": ["large-latest"], "max_context_length": 262144,
            "capabilities": {"completion_chat": true, "function_calling": true, "vision": true, "reasoning": true},
        },
        {
            "id": "large-latest", "aliases": ["large-2611"], "max_context_length": 262144,
            "capabilities": {"completion_chat": true, "function_calling": true, "vision": true},
        },
        {"id": "embed", "max_context_length": 8192, "capabilities": {"embedding": true}},
        {"id": "ocr", "max_context_length": 8192, "capabilities": {"ocr": true}},
    ]});
    cases.push(("models", models_case(&entry, reply).await));
    check("mistral", cases);
}

#[tokio::test]
async fn claude() {
    let entry = json!({"type": "claude", "name": "snap-claude", "api_key": "key"});
    let mut cases = chat_cases(&entry, claude_reply(), claude_events()).await;
    let mut providers = ALL_PROVIDER_MODELS.iter();
    let bundled = providers.find(|v| v.provider == "claude").unwrap();
    let opus = bundled.models.iter().find(|v| v.name == "claude-opus-5-5");
    let client = make_client(&entry, opus.unwrap().clone());
    let case = chat_case(client.as_ref(), simple_chat(), api_error()).await;
    cases.push(("chat_bundled_model", case["request"]["body"].clone()));
    // The model's `params` go over the client's.
    let entry = json!({"type": "claude", "name": "snap-claude", "api_key": "key",
        "params": {"service_tier": "auto", "stop_sequences": ["STOP"]}});
    let params = json!({"stop_sequences": ["END"]});
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"has_more": false, "data": [
        {
            "id": "claude-a", "max_input_tokens": 1000000, "max_tokens": 128000,
            "capabilities": {
                "image_input": {"supported": false},
                "thinking": {"types": {"adaptive": {"supported": true}}},
            },
        },
        {"id": "claude-b", "max_input_tokens": null, "max_tokens": null, "capabilities": null},
    ]});
    cases.push(("models", models_case(&entry, reply).await));
    check("claude", cases);
}

/// The request body sent for a model with these `params`.
async fn params_case(entry: &Value, params: Value) -> Value {
    let mut model = chat_model();
    model.params = json_map(params);
    let client = make_client(entry, model);
    let case = chat_case(client.as_ref(), simple_chat(), api_error()).await;
    case["request"]["body"].clone()
}

fn json_map(value: Value) -> Map<String, Value> {
    serde_json::from_value(value).unwrap()
}

/// Why `init_client` refuses this client and model.
fn init_error(entry: Value, model: Value) -> String {
    let settings = Shared::<ProviderSettings>::default();
    let name = entry["name"].as_str().unwrap().to_string();
    settings.write().clients = vec![serde_json::from_value(entry).unwrap()];
    let model = Model::from_config(&name, &[serde_json::from_value(model).unwrap()]).remove(0);
    match init_client(&settings, model) {
        Ok(_) => "accepted".into(),
        Err(err) => format!("{err:#}"),
    }
}

#[test]
fn params_are_checked_when_the_client_is_created() {
    let claude = json!({"type": "claude", "name": "c", "api_key": "key"});
    let gemini = json!({"type": "gemini", "name": "g", "api_key": "key"});
    let openai = json!({"type": "openai", "name": "o", "api_key": "key", "params": {"service_tier": "auto"}});
    for (entry, model, expected) in [
        (
            claude.clone(),
            json!({"name": "m", "params": {"top_kk": 5}}),
            "Invalid `params` for 'c:m': unknown field `top_kk`, expected one of `stop_sequences`, `tool_choice`, `output_config`, `cache_control`, `service_tier`, `inference_geo`, `metadata`",
        ),
        (
            claude,
            json!({"name": "m", "params": {"service_tier": 5}}),
            "Invalid `params` for 'c:m': invalid type: integer `5`, expected a string",
        ),
        // Named as in the vendor's API.
        (
            gemini,
            json!({"name": "m", "params": {"top_k": 5}}),
            "Invalid `params` for 'g:m': unknown field `top_k`, expected one of `topK`, `stopSequences`, `seed`, `presencePenalty`, `frequencyPenalty`, `mediaResolution`, `responseFormat`, `toolConfig`, `safetySettings`, `serviceTier`, `store`",
        ),
        (openai, json!({"name": "m"}), "accepted"),
    ] {
        assert_eq!(init_error(entry, model), expected);
    }
}

#[tokio::test]
async fn gemini() {
    let entry = json!({"type": "gemini", "name": "snap-gemini", "api_key": "key"});
    let client = make_client(&entry, chat_model());
    let client = client.as_ref();
    let blocked = Reply::json(json!({"promptFeedback": {"blockReason": "SAFETY"}}));
    let cases = vec![
        (
            "chat",
            chat_case(client, rich_chat(false), gemini_reply()).await,
        ),
        ("chat_stream", stream_case(client, gemini_events()).await),
        (
            "chat_error",
            chat_case(client, simple_chat(), api_error()).await,
        ),
        (
            "chat_blocked",
            chat_case(client, simple_chat(), blocked).await,
        ),
    ];
    let mut cases = cases;
    let params = json!({"topK": 40, "stopSequences": ["END"]});
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"models": [
        {
            "name": "models/gemini-a", "inputTokenLimit": 1048576, "outputTokenLimit": 65536,
            "thinking": true,
            "supportedGenerationMethods": ["generateContent", "countTokens"],
        },
        {
            "name": "models/gemini-embedding", "inputTokenLimit": 2048,
            "supportedGenerationMethods": ["embedContent"],
        },
        {"name": "models/veo", "supportedGenerationMethods": ["predictLongRunning"]},
    ]});
    cases.push(("models", models_case(&entry, reply).await));
    check("gemini", cases);
}

/// Providers only cache the start that a request shares with an earlier one: what was sent
/// must never change, nor move, when the conversation goes on.
#[test]
fn a_request_starts_with_all_of_the_previous_one() {
    let mut entries: Vec<_> = list_client_types()
        .into_iter()
        .map(ProviderEntry::named)
        .collect();
    let local = json!({"type": "openai", "name": "local", "api_base": "http://local.test"});
    entries.push(serde_json::from_value(local).unwrap());
    for entry in &entries {
        let kind = entry.kind.as_str();
        let format = find_provider(kind).unwrap().chat_format(entry);
        let mut model = chat_model();
        if kind == "mistral" {
            model.reasoning = Some(json!("high"));
        }
        let model = Model::from_config(kind, &[model]).remove(0);
        let build = |data| format.build_body(data, &Map::new(), &model).unwrap();
        let split = |mut body: Value| {
            let mut names = ["messages", "contents", "input"].into_iter();
            let name = names.find(|v| body.get(v).is_some()).unwrap();
            let messages = body[name].take().as_array().unwrap().clone();
            (messages, body)
        };
        let mut whole = rich_chat(false);
        // As the session keeps them, once the turn is over.
        for message in &mut whole.messages {
            if matches!(message.content, MessageContent::ToolCalls(_)) {
                message.role = MessageRole::Tool;
            }
        }
        let (messages, rest) = split(build(whole));
        let mut shorter = rich_chat(false);
        // Down to the first question. The model never answers its own answers.
        while shorter.messages.len() > 2 {
            shorter.messages.pop();
            let last = shorter.messages.last().unwrap();
            if matches!(last.content, MessageContent::Text(_)) && last.role.is_assistant() {
                continue;
            }
            let (start, start_rest) = split(build(shorter.clone()));
            assert_eq!(start[..], messages[..start.len()], "{kind}");
            assert_eq!(start_rest, rest, "{kind}");
        }
    }
}

/// A provider without snapshots could change what it sends without anyone noticing.
#[test]
fn every_provider_has_traffic_snapshots() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/provider_traffic");
    let missing: Vec<_> = list_client_types()
        .into_iter()
        .filter(|kind| !dir.join(format!("{kind}.json")).exists())
        .collect();
    assert!(
        missing.is_empty(),
        "no traffic snapshots for {missing:?}: add a test in provider_traffic_tests.rs"
    );
}

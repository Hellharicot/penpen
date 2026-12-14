//! Snapshots of every provider's wire traffic: the exact request PenPen sends, and
//! what it makes of canned responses. One JSON file per provider in `tests/provider_traffic/`.
//!
//! After an intended change, run the tests with `UPDATE_SNAPSHOTS=1` and review the
//! diff of those files.
use super::known_models::ALL_PROVIDER_MODELS;
use super::pipeline::fetch_models;
use super::providers::kinds;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, Client, EmbeddingsData, FunctionDeclaration,
    ImageUrl, Message, MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole,
    Model, RerankData, SseEvent, SseHandler, ToolCall, ToolResult, init_client,
};
use crate::config::providers::ModelData;
use crate::config::settings::{ProviderSettings, Shared};
use crate::utils::create_abort_signal;

use anyhow::Result;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::unbounded_channel;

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
    handler: &mut SseHandler,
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
    let calls = |results, sequence| {
        let mut calls = MessageContentToolCalls::new(results, "Let me check.".into());
        calls.sequence = sequence;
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
            calls(vec![call("call-1", "Paris"), call("call-2", "Oslo")], false),
            user("And twice in a row?"),
            calls(vec![call("call-3", "Rome"), call("call-4", "Bern")], true),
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

async fn chat_case(client: &dyn Client, data: ChatCompletionsData, reply: Reply) -> Value {
    let server = serve_once(reply);
    let result = send_chat(client, data).await.map(|v| {
        json!({
            "text": v.text,
            "tool_calls": v.tool_calls,
            "usage": [v.input_tokens, v.cached_tokens, v.output_tokens],
        })
    });
    json!({"request": server.join().unwrap(), "result": outcome(result)})
}

async fn stream_case(client: &dyn Client, reply: Reply) -> Value {
    let server = serve_once(reply);
    let (tx, mut rx) = unbounded_channel();
    let mut handler = SseHandler::new(tx, create_abort_signal());
    let sent = send_chat_streaming(client, &mut handler, rich_chat(true)).await;
    let (text, tool_calls, usage) = handler.take_with_usage();
    let mut shown = String::new();
    while let Ok(SseEvent::Text(v)) = rx.try_recv() {
        shown.push_str(&v);
    }
    assert_eq!(shown, text);
    let result = sent.map(|_| {
        json!({
            "text": text,
            "tool_calls": ToolCall::dedup(tool_calls),
            "usage": usage.map(|(input, cached, output)| [input, cached, output]),
        })
    });
    json!({"request": server.join().unwrap(), "result": outcome(result)})
}

async fn embeddings_case(client: &dyn Client, reply: Reply) -> Value {
    let server = serve_once(reply);
    let data = EmbeddingsData::new(vec!["one".into(), "two".into()], true);
    let result = client.embeddings(&data).await.map(|v| json!(v));
    json!({"request": server.join().unwrap(), "result": outcome(result)})
}

async fn rerank_case(client: &dyn Client, reply: Reply) -> Value {
    let server = serve_once(reply);
    let data = RerankData::new("q".into(), vec!["a".into(), "b".into()], 1);
    let result = client
        .rerank(&data)
        .await
        .map(|v| v.iter().map(|v| json!(v.index)).collect());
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

fn openai_vectors() -> Reply {
    Reply::json(json!({"data": [{"embedding": [0.5, 1.0]}, {"embedding": [2.0, 4.0]}]}))
}

fn claude_reply() -> Reply {
    Reply::json(json!({
        "id": "r1",
        "content": [
            {"type": "thinking", "thinking": "thinking"},
            {"type": "text", "text": "Sunny."},
            {"type": "text", "text": "Warm."},
            {"type": "tool_use", "id": "c1", "name": "weather", "input": {"city": "Nice"}},
            {"type": "tool_use", "id": "c2", "name": "now", "input": {}},
        ],
        "usage": {"input_tokens": 100, "output_tokens": 20},
    }))
}

fn claude_events() -> Reply {
    let start = |block: Value| json!({"type": "content_block_start", "content_block": block});
    let delta = |v: Value| json!({"type": "content_block_delta", "delta": v});
    let stop = || json!({"type": "content_block_stop"});
    Reply::sse(
        &[
            json!({"type": "message_start", "message": {
                "usage": {"input_tokens": 100, "output_tokens": 1},
            }}),
            start(json!({"type": "thinking"})),
            delta(json!({"thinking": "thin"})),
            delta(json!({"thinking": "king"})),
            stop(),
            start(json!({"type": "text"})),
            delta(json!({"text": "Sunny."})),
            stop(),
            start(json!({"type": "tool_use", "id": "c1", "name": "weather"})),
            delta(json!({"partial_json": "{\"city\":"})),
            delta(json!({"partial_json": "\"Nice\"}"})),
            stop(),
            start(json!({"type": "tool_use", "id": "c2", "name": "now"})),
            delta(json!({"partial_json": "{}"})),
            stop(),
            json!({"type": "message_delta", "usage": {"output_tokens": 20}}),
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
            {"functionCall": {"name": "weather", "args": {"city": "Nice"}}, "thoughtSignature": "sig-nice=="},
        ]}}],
        "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 20},
    }))
}

fn gemini_events() -> Reply {
    Reply::json(json!([
        {
            "candidates": [{"content": {"parts": [{"text": "Sun", "thought": true}]}}],
            "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 1},
        },
        {
            "candidates": [{"content": {"parts": [
                {"text": "ny."},
                {"functionCall": {"name": "weather", "args": {"city": "Nice"}}, "thoughtSignature": "sig-nice=="},
            ]}}],
            "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 20},
        },
    ]))
}

async fn openai_like(entry: Value) -> Vec<(&'static str, Value)> {
    let client = make_client(&entry, chat_model());
    let client = client.as_ref();
    vec![
        (
            "chat",
            chat_case(client, rich_chat(false), openai_reply()).await,
        ),
        ("chat_stream", stream_case(client, openai_events()).await),
        (
            "chat_error",
            chat_case(client, simple_chat(), api_error()).await,
        ),
        ("stream_error", stream_case(client, api_error()).await),
        (
            "embeddings",
            embeddings_case(client, openai_vectors()).await,
        ),
    ]
}

#[tokio::test]
async fn openai() {
    let entry = json!({"type": "openai", "name": "snap-openai", "api_key": "key", "organization_id": "org"});
    let mut cases = openai_like(entry.clone()).await;
    let params = json!({"seed": 7, "stop": ["END"], "reasoning_effort": "low"});
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"data": [{"id": "gpt-b"}, {"id": "gpt-a"}, {"id": "whisper-1"}]});
    cases.push(("models", models_case(&entry, reply).await));
    check("openai", cases);
}

#[tokio::test]
async fn openai_compatible() {
    let entry = |name: &str| json!({"type": "openai-compatible", "name": name, "api_key": "key", "api_base": "https://compat.test/v1/"});
    let scores = || Reply::json(json!({"results": [{"index": 1, "relevance_score": 0.5}]}));
    let mut cases = openai_like(entry("snap-compat")).await;
    let client = make_client(&entry("snap-compat"), chat_model());
    cases.push(("rerank", rerank_case(client.as_ref(), scores()).await));
    let client = make_client(&entry("ernie-snap"), chat_model());
    cases.push(("rerank_ernie", rerank_case(client.as_ref(), scores()).await));
    let client = make_client(&entry("voyageai-snap"), chat_model());
    let reply = Reply::json(json!({"data": [{"index": 0, "relevance_score": 1.0}]}));
    cases.push(("rerank_voyageai", rerank_case(client.as_ref(), reply).await));
    let entry = json!({"type": "openai-compatible", "name": "deepseek"});
    let client = make_client(&entry, chat_model());
    let case = chat_case(client.as_ref(), simple_chat(), openai_reply()).await;
    cases.push(("known_name_without_key_or_base", case));
    check("openai-compatible", cases);
}

#[tokio::test]
async fn azure_openai() {
    let entry = json!({"type": "azure-openai", "name": "snap-azure", "api_key": "key", "api_base": "https://res.openai.azure.test"});
    check("azure-openai", openai_like(entry).await);
}

#[tokio::test]
async fn mistral() {
    let entry = json!({"type": "mistral", "name": "snap-mistral", "api_key": "key"});
    let mut cases = openai_like(entry.clone()).await;
    let mut model = chat_model();
    model.reasoning = Some(json!("high"));
    let client = make_client(&entry, model);
    let case = chat_case(client.as_ref(), simple_chat(), openai_reply()).await;
    cases.push(("chat_reasoning", case));
    let params = json!({"random_seed": 7, "stop": "END", "safe_prompt": true});
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"object": "list", "data": [
        {
            "id": "large-2611", "aliases": ["large-latest"], "max_context_length": 262144,
            "capabilities": {"completion_chat": true, "function_calling": true, "vision": true},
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
    let client = make_client(&entry, chat_model());
    let client = client.as_ref();
    let cases = vec![
        (
            "chat",
            chat_case(client, rich_chat(false), claude_reply()).await,
        ),
        ("chat_stream", stream_case(client, claude_events()).await),
        (
            "chat_error",
            chat_case(client, simple_chat(), api_error()).await,
        ),
    ];
    let mut cases = cases;
    // The model's `params` go over the client's.
    let entry = json!({"type": "claude", "name": "snap-claude", "api_key": "key",
        "params": {"top_k": 5, "stop_sequences": ["STOP"]}});
    let mut model = chat_model();
    model.params = json_map(json!({"stop_sequences": ["END"]}));
    let client = make_client(&entry, model.clone());
    let case = chat_case(client.as_ref(), simple_chat(), claude_reply()).await;
    cases.push(("chat_params", case));
    model.reasoning = Some(json!({"budget_tokens": 2000}));
    let client = make_client(&entry, model);
    // Refused before anything is sent.
    let result = send_chat(client.as_ref(), simple_chat()).await;
    let case = outcome(result.map(|_| json!("sent")));
    cases.push(("chat_params_with_thinking", case));
    let reply = json!({"has_more": false, "data": [
        {
            "id": "claude-a", "max_input_tokens": 1000000, "max_tokens": 128000,
            "capabilities": {"image_input": {"supported": false}},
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
    let openai = json!({"type": "openai", "name": "o", "api_key": "key", "params": {"seed": 1}});
    for (entry, model, expected) in [
        (
            claude.clone(),
            json!({"name": "m", "params": {"top_kk": 5}}),
            "Invalid `params` for 'c:m': unknown field `top_kk`, expected `top_k` or `stop_sequences`",
        ),
        (
            claude,
            json!({"name": "m", "params": {"top_k": "five"}}),
            "Invalid `params` for 'c:m': invalid type: string \"five\", expected u32",
        ),
        // Named as in the vendor's API.
        (
            gemini,
            json!({"name": "m", "params": {"top_k": 5}}),
            "Invalid `params` for 'g:m': unknown field `top_k`, expected one of `topK`, `stopSequences`, `seed`, `presencePenalty`, `frequencyPenalty`",
        ),
        (openai.clone(), json!({"name": "m"}), "accepted"),
        (
            openai.clone(),
            json!({"name": "e", "type": "embedding", "params": {"seed": 1}}),
            "Invalid `params` for 'o:e': only chat models take `params`",
        ),
        // The client's `params` are for its chat models only.
        (
            openai,
            json!({"name": "e", "type": "embedding"}),
            "accepted",
        ),
    ] {
        assert_eq!(init_error(entry, model), expected);
    }
}

#[tokio::test]
async fn gemini() {
    let entry = json!({"type": "gemini", "name": "snap-gemini", "api_key": "key"});
    let client = make_client(&entry, chat_model());
    let client = client.as_ref();
    let vectors = Reply::json(json!({"embeddings": [{"values": [0.5]}, {"values": [1.0]}]}));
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
        ("embeddings", embeddings_case(client, vectors).await),
    ];
    let mut cases = cases;
    let params = json!({"topK": 40, "stopSequences": ["END"]});
    cases.push(("chat_params", params_case(&entry, params).await));
    let reply = json!({"models": [
        {
            "name": "models/gemini-a", "inputTokenLimit": 1048576, "outputTokenLimit": 65536,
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

/// Bundled models that change the request body, e.g. to turn thinking on.
#[tokio::test]
async fn bundled_models_with_special_bodies() {
    let mut cases = vec![];
    for (kind, model) in [
        ("claude", "claude-opus-4-6:thinking"),
        ("qianwen", "qwen3.5-plus"),
        ("qianwen", "qwen3-max:thinking"),
        ("zhipuai", "glm-5:instruct"),
        ("openrouter", "perplexity/sonar-deep-research"),
    ] {
        let provider = ALL_PROVIDER_MODELS.iter().find(|v| v.provider == kind);
        let models = &provider.unwrap().models;
        let data = models.iter().find(|v| v.name == model).unwrap().clone();
        let entry_type = match kind {
            "claude" => kind,
            _ => "openai-compatible",
        };
        let entry = json!({
            "type": entry_type, "name": format!("snap-{kind}"), "api_key": "key", "api_base": "https://host.test",
        });
        let client = make_client(&entry, data);
        let case = chat_case(client.as_ref(), simple_chat(), api_error()).await;
        cases.push((format!("{kind}:{model}"), case["request"]["body"].clone()));
    }
    let cases = cases.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    check("bundled-models", cases);
}

/// A provider without snapshots could change what it sends without anyone noticing.
#[test]
fn every_provider_has_traffic_snapshots() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/provider_traffic");
    let missing: Vec<_> = kinds()
        .filter(|kind| !dir.join(format!("{kind}.json")).exists())
        .collect();
    assert!(
        missing.is_empty(),
        "no traffic snapshots for {missing:?}: add a test in provider_traffic_tests.rs"
    );
}

use super::format::ResponsesFormat;
use crate::base::create_abort_signal;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, Message, MessageContent, MessageContentToolCalls,
    MessageRole, Model, StreamCollector, ToolCall, ToolResult,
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

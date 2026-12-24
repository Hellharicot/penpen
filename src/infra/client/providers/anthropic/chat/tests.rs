use super::format::ClaudeFormat;
use crate::base::create_abort_signal;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, ImageUrl, Message, MessageContent,
    MessageContentPart, MessageContentToolCalls, MessageRole, Model, StreamCollector, ToolCall,
    ToolResult,
};
use crate::infra::client::providers::stream_writer::StreamWriter;
use crate::infra::client::providers::wire_format::ChatFormat;

use anyhow::Result;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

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
    let mut handler = StreamCollector::new(|_| Ok(()), create_abort_signal());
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
    let error = json!({"type": "error", "error": {"type": "overloaded_error", "message": "Busy"}});
    let error = stream(vec![error]).unwrap_err().to_string();
    assert_eq!(error, "Busy (type: overloaded_error) (status: 529)");
}

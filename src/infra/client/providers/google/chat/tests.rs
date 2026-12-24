use super::format::GeminiFormat;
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

fn body(messages: Vec<Message>, reasoning: Value, params: Value) -> Result<Value> {
    let data = ChatCompletionsData {
        messages,
        temperature: None,
        top_p: None,
        functions: None,
        stream: false,
    };
    let mut model = Model::new("gemini", "flash");
    model.data_mut().reasoning = Some(reasoning).filter(|v| !v.is_null());
    let params: Map<String, Value> = serde_json::from_value(params)?;
    GeminiFormat.build_body(data, &params, &model)
}

fn stream(events: &[Value]) -> Result<ChatCompletionsOutput> {
    let mut handler = StreamCollector::new(|_| Ok(()), create_abort_signal());
    let mut parser = GeminiFormat.stream_parser();
    let mut writer = StreamWriter::new(&mut handler);
    for event in events {
        parser.on_event(event, &mut writer)?;
    }
    parser.on_end(&mut writer)?;
    writer.finish()?;
    Ok(handler.into_output())
}

/// The same reply at once and as a stream.
fn both(reply: Value) -> [Result<ChatCompletionsOutput>; 2] {
    [
        GeminiFormat.parse_reply(&reply),
        stream(std::slice::from_ref(&reply)),
    ]
}

fn reply(parts: Value, finish_reason: &str) -> Value {
    json!({"candidates": [{"content": {"parts": parts}, "finishReason": finish_reason}]})
}

#[test]
fn calls_go_before_their_results_with_ids_and_signatures() {
    let call = |id: Option<&str>, signature: Option<&str>| {
        ToolCall::new("read".into(), json!({"path": "a"}), id.map(|v| v.into()))
            .with_thought_signature(signature.map(|v| v.into()))
    };
    let results = vec![
        ToolResult::new(call(Some("1"), Some("sig")), json!({"ok": true})),
        ToolResult::new(call(None, None), json!("text")),
    ];
    let calls = MessageContentToolCalls::new(results, "<think>\nhm\n</think>\n\nSee.".into());
    let messages = vec![
        text(MessageRole::User, "go"),
        Message::new(MessageRole::Assistant, MessageContent::ToolCalls(calls)),
    ];
    let body = body(messages, json!(null), json!({})).unwrap();
    assert_eq!(
        body["contents"],
        json!([
            {"role": "user", "parts": [{"text": "go"}]},
            {"role": "model", "parts": [
                {"text": "See."},
                {
                    "functionCall": {"id": "1", "name": "read", "args": {"path": "a"}},
                    "thoughtSignature": "sig",
                },
                {"functionCall": {"name": "read", "args": {"path": "a"}}},
            ]},
            {"role": "user", "parts": [
                {"functionResponse": {"id": "1", "name": "read", "response": {"ok": true}}},
                {"functionResponse": {"name": "read", "response": {"result": "text"}}},
            ]},
        ])
    );
}

#[test]
fn past_reasoning_is_not_sent_as_an_answer() {
    let messages = vec![
        text(MessageRole::User, "<think> is a tag"),
        text(MessageRole::Assistant, "<think>\nhm\n</think>\n\nYes."),
        text(MessageRole::Assistant, "<think>\nonly\n</think>\n\n"),
    ];
    let body = body(messages, json!(null), json!({})).unwrap();
    assert_eq!(
        body["contents"],
        json!([
            {"role": "user", "parts": [{"text": "<think> is a tag"}]},
            {"role": "model", "parts": [{"text": "Yes."}]},
        ])
    );
}

#[test]
fn reasoning_is_a_level_a_budget_or_its_fields() {
    let sent = |reasoning: Value| {
        let body = body(vec![text(MessageRole::User, "go")], reasoning, json!({}));
        body.map(|v| v["generationConfig"]["thinkingConfig"].clone())
    };
    assert_eq!(sent(json!(null)).unwrap(), json!(null));
    let level = json!({"thinkingLevel": "HIGH", "includeThoughts": true});
    assert_eq!(sent(json!("high")).unwrap(), level);
    let budget = json!({"thinkingBudget": 2000, "includeThoughts": true});
    assert_eq!(sent(json!(2000)).unwrap(), budget);
    let fields = json!({"thinkingLevel": "low"});
    assert_eq!(sent(fields.clone()).unwrap(), fields);
    let error = format!("{:#}", sent(json!({"budget_tokens": 5})).unwrap_err());
    assert!(error.contains("gemini:flash") && error.contains("budget_tokens"));
}

#[test]
fn params_go_where_the_api_wants_them() {
    let params = json!({
        "topK": 5, "store": false, "serviceTier": "flex",
        "toolConfig": {"functionCallingConfig": {"mode": "ANY"}},
    });
    let body = body(vec![text(MessageRole::User, "go")], json!(null), params).unwrap();
    assert_eq!(body["generationConfig"], json!({"topK": 5}));
    assert_eq!(body["store"], false);
    assert_eq!(body["serviceTier"], "flex");
    assert!(body.get("toolConfig").is_none(), "there are no tools");
}

#[test]
fn parts_are_put_back_together() {
    let parts = json!([
        {"text": "Let", "thought": true},
        {"text": " me", "thought": true},
        {"text": "So"},
        {"text": "me"},
        {"functionCall": {"id": "1", "name": "now"}, "thoughtSignature": "sig"},
        {"text": "", "thoughtSignature": "other"},
    ]);
    for output in both(reply(parts, "STOP")) {
        let output = output.unwrap();
        assert_eq!(output.text.trim_end(), "<think>\nLet me\n</think>\n\nSome");
        assert!(!output.is_cut);
        assert_eq!(
            json!(output.tool_calls),
            json!([{"id": "1", "name": "now", "arguments": {}, "thoughtSignature": "sig"}])
        );
    }
}

#[test]
fn reasoning_counts_as_output() {
    let mut reply = reply(json!([{"text": "Hi"}]), "STOP");
    reply["usageMetadata"] = json!({
        "promptTokenCount": 10, "candidatesTokenCount": 5, "thoughtsTokenCount": 100,
        "cachedContentTokenCount": 7,
    });
    for output in both(reply) {
        let output = output.unwrap();
        assert_eq!(output.input_tokens, Some(10));
        assert_eq!(output.output_tokens, Some(105));
        assert_eq!(output.cached_tokens, Some(7));
    }
}

#[test]
fn an_answer_that_stops_too_early_is_known() {
    let answer = || json!([{"text": "Once"}]);
    for reason in ["MAX_TOKENS", "CONTINUATION"] {
        for output in both(reply(answer(), reason)) {
            assert!(output.unwrap().is_cut);
        }
    }
    let mut malformed = reply(json!([]), "MALFORMED_FUNCTION_CALL");
    malformed["candidates"][0]["finishMessage"] = "no such function".into();
    let failed = json!({"error": {"code": 503, "message": "overloaded"}});
    for (reply, expected) in [
        (reply(answer(), "SAFETY"), "SAFETY"),
        (malformed, "no such function"),
        (json!({"promptFeedback": {"blockReason": "OTHER"}}), "OTHER"),
        (failed, "overloaded (status: 503)"),
    ] {
        for output in both(reply) {
            let error = output.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }
}

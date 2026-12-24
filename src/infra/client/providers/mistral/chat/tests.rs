use super::format::MistralFormat;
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
    let mut handler = StreamCollector::new(|_| Ok(()), create_abort_signal());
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
        for (key, value) in [("index", index), ("id", id)]
            .into_iter()
            .filter(|(_, v)| !v.is_null())
        {
            call[key] = value;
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
        let reply = json!({"choices": [{"message": {"content": "Once"}, "finish_reason": reason}]});
        assert_eq!(MistralFormat.parse_reply(&reply).unwrap().is_cut, is_cut);
    }
    assert!(stream(vec![answer(), end("error")]).is_err());

    let call = json!([{"id": "a", "function": {"name": "write", "arguments": "{\"text\": \"On"}}]);
    let error = stream(vec![delta(json!({"tool_calls": call})), end("length")]).unwrap_err();
    assert!(error.to_string().contains("limit"), "{error}");
}

#[test]
fn an_event_of_another_kind_is_an_error() {
    let error = stream(vec![json!({"object": "error", "message": "overloaded"})]).unwrap_err();
    assert!(error.to_string().contains("overloaded"), "{error}");
}

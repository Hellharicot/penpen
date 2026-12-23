//! Gemini's `generateContent` API: https://ai.google.dev/api/generate-content
use super::models;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, FunctionDeclaration, JsonSchema, Message,
    MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolCall,
    extract_system_message,
};
use crate::infra::client::providers::helpers::{nullable, reject_network_images, split_data_url};
use crate::infra::client::providers::provider::{ApiKeyProvider, Auth};
use crate::infra::client::providers::stream_writer::{StreamWriter, split_thinking, with_thinking};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const GEMINI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
    auth: Auth::Header("x-goog-api-key"),
    chat_path: "/models/{model}:generateContent",
    stream_path: Some("/models/{model}:streamGenerateContent?alt=sse"),
    models: Some(&models::MODELS),
    ..ApiKeyProvider::new("gemini", &GeminiFormat)
};

#[derive(Clone)]
pub struct GeminiFormat;

impl WireFormat for GeminiFormat {
    type Request = Request;
    type Response = Response;
    /// Every event of the stream is a partial reply.
    type Event = Response;
    type StreamState = ();
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let mut messages = data.messages;
        reject_network_images(&messages)?;
        let system = extract_system_message(&mut messages);
        let functions = data.functions.filter(|v| !v.is_empty());
        Ok(Request {
            contents: messages.into_iter().flat_map(build_contents).collect(),
            system_instruction: system.map(|text| SystemInstruction {
                parts: vec![Part::text(text)],
            }),
            // About the functions of the request.
            tool_config: params.tool_config.take().filter(|_| functions.is_some()),
            tools: functions.map(|functions| {
                vec![Tools {
                    function_declarations: functions.into_iter().map(Declaration::from).collect(),
                }]
            }),
            safety_settings: params.safety_settings.take(),
            service_tier: params.service_tier.take(),
            store: params.store.take(),
            generation_config: GenerationConfig {
                max_output_tokens: model.max_tokens_param(),
                temperature: data.temperature,
                top_p: data.top_p,
                thinking_config: read_reasoning(model)?,
                params,
            },
        })
    }

    fn read_response(&self, mut response: Response) -> Result<ChatCompletionsOutput> {
        let is_cut = response.check()?;
        let (mut thinking, mut text) = (String::new(), String::new());
        let mut tool_calls = vec![];
        for part in response.take_parts() {
            match part.text {
                Some(v) if part.thought => thinking.push_str(&v),
                Some(v) => text.push_str(&v),
                None => {}
            }
            let call = part.function_call;
            tool_calls.extend(call.map(|v| v.into_tool_call(part.thought_signature)));
        }
        let usage = response.usage_metadata;
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.trim()).filter(|v| !v.is_empty()), &text),
            tool_calls,
            input_tokens: usage.prompt_token_count,
            output_tokens: usage.output_tokens(),
            cached_tokens: usage.cached_content_token_count,
            // The API does not tell what it wrote.
            cache_write_extra: 0,
            is_cut,
        })
    }

    fn on_event(&self, _state: &mut (), mut event: Response, out: &mut StreamWriter) -> Result<()> {
        // Every event carries the totals so far.
        let usage = &event.usage_metadata;
        if let Some(input_tokens) = usage.prompt_token_count {
            out.usage(
                input_tokens,
                usage.cached_content_token_count.unwrap_or_default(),
                usage.output_tokens().unwrap_or_default(),
            );
        }
        for part in event.take_parts() {
            match part.text {
                Some(v) if part.thought => out.thinking(&v)?,
                Some(v) => out.text(&v)?,
                None => {}
            }
            if let Some(call) = part.function_call {
                out.tool_call(call.into_tool_call(part.thought_signature))?;
            }
        }
        if event.check()? {
            out.cut();
        }
        Ok(())
    }
}

/// What users can set under `params:` in `clients.yaml`. They go in `generationConfig`, but
/// those that have their own place in the request.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Params {
    /// Only sample from the k most likely tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency_penalty: Option<f64>,
    /// How many tokens an image takes: `MEDIA_RESOLUTION_LOW`, `_MEDIUM` or `_HIGH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    media_resolution: Option<String>,
    /// `{text: {mimeType: APPLICATION_JSON, schema: ...}}`
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Map<String, Value>>,
    /// `{functionCallingConfig: {mode: ANY}}`
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_config: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    safety_settings: Option<Vec<Map<String, Value>>>,
    /// `standard`, `flex` or `priority`.
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    /// Whether Google logs the requests, over the choice of the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
}

// ---- Request -------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    contents: Vec<Content>,
    generation_config: GenerationConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_instruction: Option<SystemInstruction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tools>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_config: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    safety_settings: Option<Vec<Map<String, Value>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_config: Option<ThinkingConfig>,
    #[serde(flatten)]
    params: Params,
}

/// The API refuses a level and a budget together.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ThinkingConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_level: Option<String>,
    /// In tokens, for Gemini 2.5.
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_budget: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_thoughts: Option<bool>,
}

/// The `reasoning` of a model: a level, a budget, or the fields of the API.
fn read_reasoning(model: &Model) -> Result<Option<ThinkingConfig>> {
    let mut config = ThinkingConfig {
        include_thoughts: Some(true),
        ..Default::default()
    };
    match model.reasoning() {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(level)) => config.thinking_level = Some(level.to_uppercase()),
        Some(Value::Number(budget)) => config.thinking_budget = budget.as_i64(),
        Some(fields) => {
            config = ThinkingConfig::deserialize(fields).with_context(|| {
                format!(
                    "Invalid `reasoning` for '{}': give a level, such as `high`, or a number of \
                     tokens for Gemini 2.5",
                    model.id()
                )
            })?;
        }
    }
    Ok(Some(config))
}

#[derive(Serialize)]
struct SystemInstruction {
    parts: Vec<Part>,
}

#[derive(Serialize)]
struct Content {
    role: &'static str,
    parts: Vec<Part>,
}

/// Only one of the fields is set, with the signature beside it.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inline_data: Option<InlineData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    function_call: Option<FunctionCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    function_response: Option<FunctionResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thought_signature: Option<String>,
}

impl Part {
    fn text(text: String) -> Self {
        Self {
            text: Some(text),
            ..Default::default()
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InlineData {
    mime_type: String,
    data: String,
}

#[derive(Serialize)]
struct FunctionResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    /// An object.
    response: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tools {
    function_declarations: Vec<Declaration>,
}

#[derive(Serialize)]
struct Declaration {
    name: String,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameters: Option<JsonSchema>,
}

/// Gemini rejects parameters whose `properties` are empty.
impl From<FunctionDeclaration> for Declaration {
    fn from(function: FunctionDeclaration) -> Self {
        let has_properties = !function.parameters.is_empty_properties();
        Self {
            name: function.name,
            description: function.description,
            parameters: has_properties.then_some(function.parameters),
        }
    }
}

fn build_contents(message: Message) -> Vec<Content> {
    let Message { role, content } = message;
    let role = match role {
        MessageRole::User | MessageRole::Tool => "user",
        _ => "model",
    };
    let parts = match content {
        MessageContent::ToolCalls(calls) => return build_tool_exchange(calls),
        MessageContent::Text(text) if role == "model" => answer_part(&text).into_iter().collect(),
        MessageContent::Text(text) => vec![Part::text(text)],
        MessageContent::Array(parts) => parts.into_iter().map(build_part).collect(),
    };
    // Without parts, it is refused.
    match parts.is_empty() {
        true => vec![],
        false => vec![Content { role, parts }],
    }
}

/// Without the reasoning: it is a summary, and the signatures hold the real one.
fn answer_part(text: &str) -> Option<Part> {
    let (_, answer) = split_thinking(text);
    (!answer.trim().is_empty()).then(|| Part::text(answer.to_string()))
}

/// All the calls, then all the results: Gemini refuses them mixed.
fn build_tool_exchange(calls: MessageContentToolCalls) -> Vec<Content> {
    let mut call_parts: Vec<_> = answer_part(&calls.text).into_iter().collect();
    let mut responses = vec![];
    for result in calls.tool_results {
        let call = result.call;
        responses.push(Part {
            function_response: Some(FunctionResponse {
                id: call.id.clone(),
                name: call.name.clone(),
                response: match result.output {
                    output @ Value::Object(_) => output,
                    output => json!({ "result": output }),
                },
            }),
            ..Default::default()
        });
        call_parts.push(Part {
            function_call: Some(FunctionCall {
                id: call.id,
                name: call.name,
                args: call.arguments,
            }),
            thought_signature: call.thought_signature,
            ..Default::default()
        });
    }
    vec![
        Content {
            role: "model",
            parts: call_parts,
        },
        Content {
            role: "user",
            parts: responses,
        },
    ]
}

fn build_part(part: MessageContentPart) -> Part {
    match part {
        MessageContentPart::Text { text } => Part::text(text),
        MessageContentPart::ImageUrl { image_url } => {
            let (mime_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            Part {
                inline_data: Some(InlineData {
                    mime_type: mime_type.to_string(),
                    data: data.to_string(),
                }),
                ..Default::default()
            }
        }
    }
}

// ---- Request and response ------------------------------------------------------

#[derive(Deserialize, Serialize)]
struct FunctionCall {
    /// Gemini 3 and later give one, and want it back with the result.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    /// An object, left out when the function takes nothing.
    #[serde(default)]
    args: Value,
}

impl FunctionCall {
    fn into_tool_call(self, thought_signature: Option<String>) -> ToolCall {
        let args = match self.args {
            Value::Null => json!({}),
            args => args,
        };
        ToolCall::new(self.name, args, self.id).with_thought_signature(thought_signature)
    }
}

// ---- Response ------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    #[serde(default, deserialize_with = "nullable")]
    candidates: Vec<Candidate>,
    #[serde(default, deserialize_with = "nullable")]
    usage_metadata: UsageMetadata,
    #[serde(default, deserialize_with = "nullable")]
    prompt_feedback: PromptFeedback,
    /// Instead of the rest, when a stream fails after its start.
    error: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    #[serde(default, deserialize_with = "nullable")]
    content: CandidateContent,
    finish_reason: Option<String>,
    finish_message: Option<String>,
}

#[derive(Default, Deserialize)]
struct CandidateContent {
    #[serde(default, deserialize_with = "nullable")]
    parts: Vec<ReplyPart>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyPart {
    text: Option<String>,
    /// Whether the text is reasoning.
    #[serde(default)]
    thought: bool,
    function_call: Option<FunctionCall>,
    thought_signature: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageMetadata {
    prompt_token_count: Option<u64>,
    /// Without the reasoning.
    candidates_token_count: Option<u64>,
    thoughts_token_count: Option<u64>,
    cached_content_token_count: Option<u64>,
}

impl UsageMetadata {
    /// Reasoning is paid as output.
    fn output_tokens(&self) -> Option<u64> {
        let thoughts = self.thoughts_token_count;
        match self.candidates_token_count {
            Some(answer) => Some(answer + thoughts.unwrap_or_default()),
            None => thoughts,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptFeedback {
    block_reason: Option<String>,
}

impl Response {
    fn take_parts(&mut self) -> Vec<ReplyPart> {
        let candidate = self.candidates.first_mut();
        candidate.map_or_else(Vec::new, |v| std::mem::take(&mut v.content.parts))
    }

    /// Whether the answer stopped at a limit. Fails if something else stopped it.
    fn check(&self) -> Result<bool> {
        if let Some(error) = &self.error {
            let message = error["message"].as_str().unwrap_or("Gemini failed");
            bail!("{message} (status: {})", error["code"]);
        }
        if let Some(reason) = &self.prompt_feedback.block_reason {
            bail!("Gemini refused the message ({reason})");
        }
        let Some(candidate) = self.candidates.first() else {
            return Ok(false);
        };
        match candidate.finish_reason.as_deref() {
            None | Some("STOP" | "FINISH_REASON_UNSPECIFIED") => Ok(false),
            // The second one could go on with another request.
            Some("MAX_TOKENS" | "CONTINUATION") => Ok(true),
            Some(reason) => match &candidate.finish_message {
                Some(message) => bail!("Gemini stopped its answer: {message} ({reason})"),
                None => bail!("Gemini stopped its answer ({reason})"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GeminiFormat;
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
        let (tx, _rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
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
}

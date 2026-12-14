//! Google's Gemini API.
use crate::client::providers::helpers::{
    nullable, parse_embeddings, reject_network_images, split_data_url,
};
use crate::client::providers::stream_writer::StreamWriter;
use crate::client::providers::wire_format::WireFormat;
use crate::client::providers::wire_format::{EmbeddingsFormat, Framing};
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput,
    FunctionDeclaration, JsonSchema, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, MessageRole, Model, ToolCall, extract_system_message,
};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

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
        params: Params,
        model: &Model,
    ) -> Result<Request> {
        let ChatCompletionsData {
            mut messages,
            temperature,
            top_p,
            functions,
            stream: _,
        } = data;
        reject_network_images(&messages)?;
        let system = extract_system_message(&mut messages);
        Ok(Request {
            contents: messages.into_iter().flat_map(build_contents).collect(),
            generation_config: GenerationConfig {
                max_output_tokens: model.max_tokens_param(),
                temperature,
                top_p,
                params,
            },
            system_instruction: system.map(|text| SystemInstruction {
                parts: vec![Part::Text(text)],
            }),
            tools: functions.map(|functions| {
                let declarations = functions.into_iter().map(Declaration::from).collect();
                vec![Tools {
                    function_declarations: declarations,
                }]
            }),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let mut texts = vec![];
        let mut tool_calls = vec![];
        for part in response.parts() {
            match part.text.as_deref() {
                Some(text) if part.thought == Some(true) => {
                    texts.push(format!("<think>{text}</think>"));
                }
                Some(text) => texts.push(text.to_string()),
                None => {}
            }
            tool_calls.extend(part.tool_call());
        }
        let text = texts.join("\n\n");
        if text.is_empty() && tool_calls.is_empty() {
            response.reject_blocked()?;
        }
        let usage = &response.usage_metadata;
        Ok(ChatCompletionsOutput {
            text,
            tool_calls,
            input_tokens: usage.prompt_token_count,
            output_tokens: usage.candidates_token_count,
            cached_tokens: usage.cached_content_token_count,
        })
    }

    fn on_event(&self, _state: &mut (), event: Response, out: &mut StreamWriter) -> Result<()> {
        // Every event carries the totals so far.
        let usage = &event.usage_metadata;
        if let Some(input_tokens) = usage.prompt_token_count {
            let output_tokens = usage.candidates_token_count.unwrap_or_default();
            let cached_tokens = usage.cached_content_token_count.unwrap_or(0);
            out.usage(input_tokens, cached_tokens, output_tokens);
        }
        if event.parts().is_empty() {
            return event.reject_blocked();
        }
        for (i, part) in event.parts().iter().enumerate() {
            if let Some(text) = &part.text {
                let thought = part.thought == Some(true);
                if i > 0 {
                    if thought {
                        out.thinking("\n\n")?;
                    } else {
                        out.text("\n\n")?;
                    }
                }
                if thought {
                    out.thinking(text)?;
                } else {
                    out.text(text)?;
                }
            } else if let Some(call) = part.tool_call() {
                out.tool_call(call)?;
            }
        }
        Ok(())
    }

    fn framing(&self) -> Framing {
        Framing::JsonArray
    }
}

/// What users can set under `params:` in `clients.yaml`. They go in `generationConfig`.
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
    #[serde(flatten)]
    params: Params,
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

/// Each part is an object with a single field, named after its kind.
///
/// `thoughtSignature` is a sibling of the part (not nested inside
/// `functionCall`): the API rejects it at `functionCall.thoughtSignature`.
enum Part {
    Text(String),
    InlineData {
        mime_type: String,
        data: String,
    },
    FunctionCall {
        name: String,
        args: Value,
        thought_signature: Option<String>,
    },
    FunctionResponse {
        name: String,
        response: FunctionResult,
    },
}

#[derive(Serialize)]
struct InlineDataBody<'a> {
    mime_type: &'a str,
    data: &'a str,
}

#[derive(Serialize)]
struct FunctionCallBody<'a> {
    name: &'a str,
    args: &'a Value,
}

#[derive(Serialize)]
struct FunctionResponseBody<'a> {
    name: &'a str,
    response: &'a FunctionResult,
}

impl Serialize for Part {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        match self {
            Part::Text(text) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("text", text)?;
                map.end()
            }
            Part::InlineData { mime_type, data } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("inline_data", &InlineDataBody { mime_type, data })?;
                map.end()
            }
            Part::FunctionCall {
                name,
                args,
                thought_signature,
            } => {
                let mut map = serializer.serialize_map(Some(if thought_signature.is_some() {
                    2
                } else {
                    1
                }))?;
                map.serialize_entry("functionCall", &FunctionCallBody { name, args })?;
                if let Some(signature) = thought_signature {
                    map.serialize_entry("thoughtSignature", signature)?;
                }
                map.end()
            }
            Part::FunctionResponse { name, response } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("functionResponse", &FunctionResponseBody { name, response })?;
                map.end()
            }
        }
    }
}

#[derive(Serialize)]
struct FunctionResult {
    name: String,
    content: Value,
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

/// One PenPen message as Gemini contents: a tool exchange becomes the model's calls
/// followed by the functions' responses.
fn build_contents(message: Message) -> Vec<Content> {
    let role = match message.role {
        MessageRole::User | MessageRole::Tool => "user",
        _ => "model",
    };
    let parts = match message.content {
        MessageContent::Text(text) => vec![Part::Text(text)],
        MessageContent::Array(parts) => parts.into_iter().map(build_part).collect(),
        MessageContent::ToolCalls(calls) => return build_tool_exchange(calls),
    };
    vec![Content { role, parts }]
}

fn build_tool_exchange(calls: MessageContentToolCalls) -> Vec<Content> {
    let mut calls_parts = vec![];
    let mut responses = vec![];
    for result in calls.tool_results {
        let name = result.call.name;
        calls_parts.push(Part::FunctionCall {
            name: name.clone(),
            args: result.call.arguments,
            thought_signature: result.call.thought_signature,
        });
        // `functionResponse.response` must be a JSON object: wrap scalar outputs.
        let content = match result.output {
            Value::Object(_) => result.output,
            other => json!({ "result": other }),
        };
        responses.push(Part::FunctionResponse {
            name: name.clone(),
            response: FunctionResult { name, content },
        });
    }
    vec![
        Content {
            role: "model",
            parts: calls_parts,
        },
        Content {
            role: "user",
            parts: responses,
        },
    ]
}

fn build_part(part: MessageContentPart) -> Part {
    match part {
        MessageContentPart::Text { text } => Part::Text(text),
        MessageContentPart::ImageUrl { image_url } => {
            let (mime_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            Part::InlineData {
                mime_type: mime_type.to_string(),
                data: data.to_string(),
            }
        }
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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    #[serde(default, deserialize_with = "nullable")]
    content: CandidateContent,
    finish_reason: Option<String>,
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
    function_call: Option<FunctionCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thought_signature: Option<String>,
    thought: Option<bool>,
}

#[derive(Deserialize)]
struct FunctionCall {
    name: String,
    args: Option<Map<String, Value>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageMetadata {
    prompt_token_count: Option<u64>,
    candidates_token_count: Option<u64>,
    cached_content_token_count: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptFeedback {
    block_reason: Option<String>,
}

impl Response {
    fn parts(&self) -> &[ReplyPart] {
        let candidate = self.candidates.first();
        candidate.map_or(&[], |v| v.content.parts.as_slice())
    }

    fn reject_blocked(&self) -> Result<()> {
        let finish_reason = self
            .candidates
            .first()
            .and_then(|v| v.finish_reason.as_deref());
        let reason = self
            .prompt_feedback
            .block_reason
            .as_deref()
            .or(finish_reason);
        if reason == Some("SAFETY") {
            bail!("Blocked due to safety")
        }
        Ok(())
    }
}

impl ReplyPart {
    fn tool_call(&self) -> Option<ToolCall> {
        let call = self.function_call.as_ref()?;
        let args = call.args.as_ref()?;
        Some(
            ToolCall::new(call.name.clone(), json!(args), None)
                .with_thought_signature(self.thought_signature.clone()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn usage_metadata_parses_cached_content_token_count() {
        let payload = json!({
            "candidates": [{
                "content": { "parts": [{ "text": "hi" }] },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5,
                "cachedContentTokenCount": 7
            }
        });
        let response: Response = serde_json::from_value(payload).unwrap();
        assert_eq!(response.usage_metadata.cached_content_token_count, Some(7));

        let output = GeminiFormat.read_response(response).unwrap();
        assert_eq!(output.input_tokens, Some(10));
        assert_eq!(output.output_tokens, Some(5));
        assert_eq!(output.cached_tokens, Some(7));
    }

    #[test]
    fn tool_exchange_uses_valid_gemini_roles() {
        use crate::client::ToolResult;

        let call = ToolCall::new("get_weather".to_string(), json!({ "city": "Paris" }), None);
        let calls = MessageContentToolCalls::new(
            vec![ToolResult::new(call, json!({ "temp": "20C" }))],
            String::new(),
        );

        let contents = build_tool_exchange(calls);
        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0].role, "model");
        assert!(matches!(contents[0].parts[0], Part::FunctionCall { .. }));
        assert_eq!(contents[1].role, "user");
        assert!(matches!(
            contents[1].parts[0],
            Part::FunctionResponse { .. }
        ));
    }

    #[test]
    fn tool_exchange_serializes_thought_signature_when_present() {
        use crate::client::ToolResult;

        let call = ToolCall::new(
            "load_toolkit".to_string(),
            json!({ "toolkit": "git" }),
            None,
        )
        .with_thought_signature(Some("sig-abc123==".to_string()));
        let calls = MessageContentToolCalls::new(
            vec![ToolResult::new(call, json!({ "ok": true }))],
            String::new(),
        );

        let contents = build_tool_exchange(calls);
        let serialized = serde_json::to_value(&contents).unwrap();
        assert_eq!(
            serialized,
            json!([
                {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "name": "load_toolkit",
                            "args": { "toolkit": "git" }
                        },
                        "thoughtSignature": "sig-abc123=="
                    }]
                },
                {
                    "role": "user",
                    "parts": [{
                        "functionResponse": {
                            "name": "load_toolkit",
                            "response": {
                                "name": "load_toolkit",
                                "content": { "ok": true }
                            }
                        }
                    }]
                }
            ])
        );
    }

    #[test]
    fn tool_exchange_omits_thought_signature_when_absent() {
        use crate::client::ToolResult;

        let call = ToolCall::new("get_weather".to_string(), json!({ "city": "Paris" }), None);
        let calls = MessageContentToolCalls::new(
            vec![ToolResult::new(call, json!({ "temp": "20C" }))],
            String::new(),
        );

        let contents = build_tool_exchange(calls);
        let serialized = serde_json::to_value(&contents).unwrap();
        let part = &serialized[0]["parts"][0];
        let function_call = &part["functionCall"];
        assert_eq!(
            function_call,
            &json!({ "name": "get_weather", "args": { "city": "Paris" } })
        );
        assert!(
            part.get("thoughtSignature").is_none(),
            "thoughtSignature must be absent (not null), got: {part}"
        );
    }

    #[test]
    fn lone_tool_message_maps_to_user_role() {
        let message = Message::new(
            MessageRole::Tool,
            MessageContent::Text("tool output".to_string()),
        );

        let contents = build_contents(message);
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0].role, "user");
        assert!(matches!(contents[0].parts[0], Part::Text(_)));
    }

    #[test]
    fn tool_exchange_serializes_full_model_then_user_contents() {
        use crate::client::ToolResult;

        let call = ToolCall::new(
            "get_weather".to_string(),
            json!({ "city": "Paris", "unit": "celsius" }),
            None,
        );
        let calls = MessageContentToolCalls::new(
            vec![ToolResult::new(call, json!({ "temp": 20, "sky": "sunny" }))],
            String::new(),
        );

        let contents = build_tool_exchange(calls);
        let serialized = serde_json::to_value(&contents).unwrap();
        assert_eq!(
            serialized,
            json!([
                {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "name": "get_weather",
                            "args": { "city": "Paris", "unit": "celsius" }
                        }
                    }]
                },
                {
                    "role": "user",
                    "parts": [{
                        "functionResponse": {
                            "name": "get_weather",
                            "response": {
                                "name": "get_weather",
                                "content": { "temp": 20, "sky": "sunny" }
                            }
                        }
                    }]
                }
            ])
        );
    }

    #[test]
    fn parallel_tool_calls_produce_multiple_function_parts() {
        use crate::client::ToolResult;

        let calls = MessageContentToolCalls::new(
            vec![
                ToolResult::new(
                    ToolCall::new("get_weather".to_string(), json!({ "city": "Paris" }), None),
                    json!({ "temp": "20C" }),
                ),
                ToolResult::new(
                    ToolCall::new("get_time".to_string(), json!({ "tz": "UTC" }), None),
                    json!(1_700_000_000),
                ),
            ],
            String::new(),
        );

        let contents = build_tool_exchange(calls);
        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0].role, "model");
        assert_eq!(contents[1].role, "user");
        assert_eq!(contents[0].parts.len(), 2);
        assert_eq!(contents[1].parts.len(), 2);

        let serialized = serde_json::to_value(&contents).unwrap();
        assert_eq!(
            serialized,
            json!([
                {
                    "role": "model",
                    "parts": [
                        { "functionCall": { "name": "get_weather", "args": { "city": "Paris" } } },
                        { "functionCall": { "name": "get_time", "args": { "tz": "UTC" } } }
                    ]
                },
                {
                    "role": "user",
                    "parts": [
                        {
                            "functionResponse": {
                                "name": "get_weather",
                                "response": {
                                    "name": "get_weather",
                                    "content": { "temp": "20C" }
                                }
                            }
                        },
                        {
                            "functionResponse": {
                                "name": "get_time",
                                "response": {
                                    "name": "get_time",
                                    "content": { "result": 1_700_000_000 }
                                }
                            }
                        }
                    ]
                }
            ])
        );
    }

    #[test]
    fn read_response_parses_function_call_into_tool_call() {
        let payload = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "name": "get_weather",
                            "args": { "city": "Paris", "unit": "celsius" }
                        }
                    }]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 12,
                "candidatesTokenCount": 3
            }
        });
        let response: Response = serde_json::from_value(payload).unwrap();

        let output = GeminiFormat.read_response(response).unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        let call = &output.tool_calls[0];
        assert_eq!(call.name, "get_weather");
        assert_eq!(
            call.arguments,
            json!({ "city": "Paris", "unit": "celsius" })
        );
        assert!(output.text.is_empty());
    }

    #[test]
    fn read_response_propagates_thought_signature_to_tool_call() {
        let payload = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "name": "load_toolkit",
                            "args": { "toolkit": "git" }
                        },
                        "thoughtSignature": "sig-abc123=="
                    }]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 12,
                "candidatesTokenCount": 3
            }
        });
        let response: Response = serde_json::from_value(payload).unwrap();

        let output = GeminiFormat.read_response(response).unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        let call = &output.tool_calls[0];
        assert_eq!(call.name, "load_toolkit");
        assert_eq!(call.thought_signature.as_deref(), Some("sig-abc123=="));
    }

    #[test]
    fn read_response_without_thought_signature_leaves_tool_call_none() {
        let payload = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "name": "get_weather",
                            "args": { "city": "Paris" }
                        }
                    }]
                },
                "finishReason": "STOP"
            }]
        });
        let response: Response = serde_json::from_value(payload).unwrap();

        let output = GeminiFormat.read_response(response).unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].thought_signature, None);
    }

    #[test]
    fn stream_event_propagates_thought_signature_to_tool_call() {
        use crate::client::SseHandler;
        use crate::client::providers::wire_format::ChatFormat;
        use crate::utils::create_abort_signal;
        use tokio::sync::mpsc::unbounded_channel;

        let (tx, mut rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut parser = GeminiFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        let event = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "name": "load_toolkit",
                            "args": { "toolkit": "git" }
                        },
                        "thoughtSignature": "sig-abc123=="
                    }]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 12,
                "candidatesTokenCount": 3
            }
        });
        parser.on_event(&event, &mut writer).unwrap();
        parser.on_end(&mut writer).unwrap();
        writer.finish().unwrap();
        rx.close();
        let (_text, calls, _usage) = handler.take_with_usage();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "load_toolkit");
        assert_eq!(calls[0].thought_signature.as_deref(), Some("sig-abc123=="));
    }

    #[test]
    fn tool_exchange_wraps_scalar_output_in_json_object() {
        use crate::client::ToolResult;

        let call = ToolCall::new("get_weather".to_string(), json!({ "city": "Paris" }), None);
        let calls = MessageContentToolCalls::new(
            vec![ToolResult::new(call, json!("sunny"))],
            String::new(),
        );

        let contents = build_tool_exchange(calls);

        let Part::FunctionResponse { response, .. } = &contents[1].parts[0] else {
            panic!("expected a functionResponse part");
        };
        let serialized = serde_json::to_value(response).unwrap();
        assert!(
            serialized.is_object(),
            "response must be a JSON object, got: {serialized}"
        );
        assert_eq!(
            serialized,
            json!({ "name": "get_weather", "content": { "result": "sunny" } })
        );
    }

    #[test]
    fn read_response_wraps_thought_parts_in_think_tags() {
        let payload = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        { "text": "raisonnement", "thought": true },
                        { "text": "réponse" }
                    ]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5
            }
        });
        let response: Response = serde_json::from_value(payload).unwrap();
        let output = GeminiFormat.read_response(response).unwrap();
        assert_eq!(output.text, "<think>raisonnement</think>\n\nréponse");
    }

    #[test]
    fn stream_event_routes_thought_parts_through_thinking() {
        use crate::client::SseHandler;
        use crate::client::providers::wire_format::ChatFormat;
        use crate::utils::create_abort_signal;
        use tokio::sync::mpsc::unbounded_channel;

        let (tx, mut rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut parser = GeminiFormat.stream_parser();
        let mut writer = StreamWriter::new(&mut handler);
        let event = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        { "text": "raisonnement", "thought": true },
                        { "text": "réponse" }
                    ]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 12,
                "candidatesTokenCount": 3
            }
        });
        parser.on_event(&event, &mut writer).unwrap();
        parser.on_end(&mut writer).unwrap();
        writer.finish().unwrap();
        rx.close();
        let (text, _calls, _usage) = handler.take_with_usage();
        assert!(
            text.contains("<think>"),
            "streamed text should contain <think>: {text:?}"
        );
        assert!(
            text.contains("</think>"),
            "streamed text should close the think block: {text:?}"
        );
        assert!(
            text.contains("raisonnement"),
            "streamed text should contain the thought: {text:?}"
        );
        // After the thought block, normal text resumes outside the tags.
        let after_close = text.split("</think>").nth(1).unwrap_or("");
        assert!(
            after_close.contains("réponse"),
            "text after </think> should contain the answer: {text:?}"
        );
    }
}

// ---- Embeddings ----------------------------------------------------------------

#[derive(Deserialize)]
struct Vector {
    values: Vec<f32>,
}

pub struct GeminiEmbeddings;

impl EmbeddingsFormat for GeminiEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        let model = format!("models/{}", model.real_name());
        let requests: Vec<Value> = data
            .texts
            .iter()
            .map(|text| json!({ "model": model, "content": { "parts": [{ "text": text }] } }))
            .collect();
        json!({ "requests": requests })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: Vec<Vector>,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings.into_iter().map(|v| v.values).collect())
    }
}

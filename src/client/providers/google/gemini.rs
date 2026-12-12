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
            texts.extend(part.text.as_deref());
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
            id: None,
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
                if i > 0 {
                    out.text("\n\n")?;
                }
                out.text(text)?;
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

/// What users can set under `params:` in `config.yaml`. They go in `generationConfig`.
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
#[derive(Serialize)]
enum Part {
    #[serde(rename = "text")]
    Text(String),
    #[serde(rename = "inline_data")]
    InlineData { mime_type: String, data: String },
    #[serde(rename = "functionCall")]
    FunctionCall { name: String, args: Value },
    #[serde(rename = "functionResponse")]
    FunctionResponse {
        name: String,
        response: FunctionResult,
    },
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
        MessageRole::User => "user",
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
        });
        responses.push(Part::FunctionResponse {
            name: name.clone(),
            response: FunctionResult {
                name,
                content: result.output,
            },
        });
    }
    vec![
        Content {
            role: "model",
            parts: calls_parts,
        },
        Content {
            role: "function",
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
        Some(ToolCall::new(call.name.clone(), json!(args), None))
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
        assert_eq!(
            response.usage_metadata.cached_content_token_count,
            Some(7)
        );

        let output = GeminiFormat.read_response(response).unwrap();
        assert_eq!(output.input_tokens, Some(10));
        assert_eq!(output.output_tokens, Some(5));
        assert_eq!(output.cached_tokens, Some(7));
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

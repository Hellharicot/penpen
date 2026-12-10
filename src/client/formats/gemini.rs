use super::{
    ChatFormat, EmbeddingsFormat, Framing, StreamParser, parse_embeddings, reject_network_images,
    set_some, split_data_url,
};
use crate::client::stream_writer::StreamWriter;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput,
    FunctionDeclaration, Message, MessageContent, MessageContentPart, MessageContentToolCalls,
    MessageRole, Model, ToolCall, extract_system_message,
};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

pub struct GeminiFormat;

impl ChatFormat for GeminiFormat {
    fn build_body(&self, data: ChatCompletionsData, model: &Model) -> Result<Value> {
        let ChatCompletionsData {
            mut messages,
            temperature,
            top_p,
            functions,
            stream: _,
        } = data;
        reject_network_images(&messages)?;
        let system_message = extract_system_message(&mut messages);
        let contents: Vec<Value> = messages.into_iter().flat_map(build_message).collect();

        let mut body = json!({ "contents": contents, "generationConfig": {} });
        if let Some(text) = system_message {
            body["systemInstruction"] = json!({ "parts": [{ "text": text }] });
        }
        let config = &mut body["generationConfig"];
        set_some(config, "maxOutputTokens", model.max_tokens_param());
        set_some(config, "temperature", temperature);
        set_some(config, "topP", top_p);
        if let Some(functions) = functions {
            let declarations: Vec<Value> = functions.into_iter().map(build_function).collect();
            body["tools"] = json!([{ "functionDeclarations": declarations }]);
        }
        Ok(body)
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let mut texts = vec![];
        let mut tool_calls = vec![];
        for part in parts(reply) {
            texts.extend(part["text"].as_str());
            tool_calls.extend(parse_function_call(part));
        }
        let text = texts.join("\n\n");
        if text.is_empty() && tool_calls.is_empty() {
            reject_blocked(reply)?;
            bail!("Invalid response data: {reply}");
        }
        let usage = &reply["usageMetadata"];
        Ok(ChatCompletionsOutput {
            text,
            tool_calls,
            id: None,
            input_tokens: usage["promptTokenCount"].as_u64(),
            output_tokens: usage["candidatesTokenCount"].as_u64(),
            cached_tokens: None,
        })
    }

    fn framing(&self) -> Framing {
        Framing::JsonArray
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(GeminiStream)
    }
}

struct GeminiStream;

impl StreamParser for GeminiStream {
    fn on_event(&mut self, _event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        // Every event carries the totals so far.
        let usage = &data["usageMetadata"];
        if let Some(input_tokens) = usage["promptTokenCount"].as_u64() {
            let output_tokens = usage["candidatesTokenCount"].as_u64().unwrap_or_default();
            out.usage(input_tokens, 0, output_tokens);
        }
        if parts(data).is_empty() {
            return reject_blocked(data);
        }
        for (i, part) in parts(data).iter().enumerate() {
            if let Some(text) = part["text"].as_str() {
                if i > 0 {
                    out.text("\n\n")?;
                }
                out.text(text)?;
            } else if let Some(call) = parse_function_call(part) {
                out.tool_call(call)?;
            }
        }
        Ok(())
    }
}

fn parts(reply: &Value) -> &[Value] {
    reply["candidates"][0]["content"]["parts"]
        .as_array()
        .map_or(&[], |v| v.as_slice())
}

fn parse_function_call(part: &Value) -> Option<ToolCall> {
    let call = &part["functionCall"];
    let name = call["name"].as_str()?;
    let args = call["args"].as_object()?;
    Some(ToolCall::new(name.to_string(), json!(args), None))
}

fn reject_blocked(reply: &Value) -> Result<()> {
    let reason = reply["promptFeedback"]["blockReason"]
        .as_str()
        .or_else(|| reply["candidates"][0]["finishReason"].as_str());
    if reason == Some("SAFETY") {
        bail!("Blocked due to safety")
    }
    Ok(())
}

fn build_message(message: Message) -> Vec<Value> {
    let role = match message.role {
        MessageRole::User => "user",
        _ => "model",
    };
    match message.content {
        MessageContent::Text(text) => vec![json!({ "role": role, "parts": [{ "text": text }] })],
        MessageContent::Array(parts) => {
            let parts: Vec<Value> = parts.into_iter().map(build_part).collect();
            vec![json!({ "role": role, "parts": parts })]
        }
        MessageContent::ToolCalls(MessageContentToolCalls { tool_results, .. }) => {
            let mut model_parts = vec![];
            let mut function_parts = vec![];
            for tool_result in tool_results {
                model_parts.push(json!({
                    "functionCall": {
                        "name": tool_result.call.name,
                        "args": tool_result.call.arguments,
                    }
                }));
                function_parts.push(json!({
                    "functionResponse": {
                        "name": tool_result.call.name,
                        "response": {
                            "name": tool_result.call.name,
                            "content": tool_result.output,
                        }
                    }
                }));
            }
            vec![
                json!({ "role": "model", "parts": model_parts }),
                json!({ "role": "function", "parts": function_parts }),
            ]
        }
    }
}

fn build_part(part: MessageContentPart) -> Value {
    match part {
        MessageContentPart::Text { text } => json!({ "text": text }),
        MessageContentPart::ImageUrl { image_url } => {
            let (mime_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            json!({ "inline_data": { "mime_type": mime_type, "data": data } })
        }
    }
}

/// Gemini rejects parameters whose `properties` are empty.
fn build_function(function: FunctionDeclaration) -> Value {
    match function.parameters.is_empty_properties() {
        true => json!({ "name": function.name, "description": function.description }),
        false => json!(function),
    }
}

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

pub struct VertexEmbeddings;

impl EmbeddingsFormat for VertexEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, _model: &Model) -> Value {
        let instances: Vec<Value> = data.texts.iter().map(|v| json!({ "content": v })).collect();
        json!({ "instances": instances })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            predictions: Vec<Prediction>,
        }
        #[derive(Deserialize)]
        struct Prediction {
            embeddings: Vector,
        }
        let reply: Reply = parse_embeddings(reply)?;
        let vectors = reply.predictions.into_iter().map(|v| v.embeddings.values);
        Ok(vectors.collect())
    }
}

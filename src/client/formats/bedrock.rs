use super::body::{
    parse_embeddings, reject_network_images, set_some, split_data_url, thinking_budget,
};
use super::cohere::input_type;
use super::format::{ChatFormat, EmbeddingsFormat, Framing, StreamParser};
use crate::client::stream_writer::StreamWriter;
use crate::client::thinking::with_thinking;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput,
    FunctionDeclaration, Message, MessageContent, MessageContentPart, MessageContentToolCalls,
    Model, ToolCall, extract_system_message,
};
use crate::utils::strip_think_tag;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

/// The Bedrock Converse API.
pub struct BedrockFormat;

impl ChatFormat for BedrockFormat {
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

        let last = messages.len().saturating_sub(1);
        let messages: Vec<Value> = messages
            .into_iter()
            .enumerate()
            .flat_map(|(i, message)| build_message(message, i == last))
            .collect();

        let mut body = json!({
            "inferenceConfig": {},
            "messages": messages,
        });
        if let Some(text) = system_message {
            body["system"] = json!([{ "text": text }]);
        }
        let thinking_budget = thinking_budget(model);
        let config = &mut body["inferenceConfig"];
        set_some(config, "maxTokens", model.max_tokens_param());
        // Sampling parameters are not allowed together with thinking.
        if thinking_budget.is_none() {
            set_some(config, "temperature", temperature);
            set_some(config, "topP", top_p);
        }
        if let Some(functions) = functions {
            let tools: Vec<Value> = functions.iter().map(build_tool).collect();
            body["toolConfig"] = json!({ "tools": tools });
        }
        if let Some(budget_tokens) = thinking_budget {
            body["additionalModelRequestFields"] = json!({
                "thinking": { "type": "enabled", "budget_tokens": budget_tokens }
            });
        }
        Ok(body)
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let mut texts = vec![];
        let mut thinking = None;
        let mut tool_calls = vec![];
        let content = reply["output"]["message"]["content"].as_array();
        for item in content.into_iter().flatten() {
            if let Some(text) = item["text"].as_str() {
                if !text.is_empty() {
                    texts.push(text);
                }
            } else if let Some(text) = item["reasoningContent"]["reasoningText"]["text"].as_str() {
                thinking = Some(text);
            } else {
                tool_calls.extend(parse_tool_use(&item["toolUse"]));
            }
        }
        let text = with_thinking(thinking, &texts.join("\n\n"));
        if text.is_empty() && tool_calls.is_empty() {
            bail!("Invalid response data: {reply}");
        }
        Ok(ChatCompletionsOutput {
            text,
            tool_calls,
            id: None,
            input_tokens: reply["usage"]["inputTokens"].as_u64(),
            output_tokens: reply["usage"]["outputTokens"].as_u64(),
            cached_tokens: None,
        })
    }

    fn framing(&self) -> Framing {
        Framing::Aws
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(BedrockStream)
    }
}

struct BedrockStream;

impl StreamParser for BedrockStream {
    fn on_event(&mut self, event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        match event_type {
            "contentBlockStart" => {
                let tool_use = &data["start"]["toolUse"];
                if let (Some(id), Some(name)) =
                    (tool_use["toolUseId"].as_str(), tool_use["name"].as_str())
                {
                    out.start_tool_call(id, name)?;
                }
            }
            "contentBlockDelta" => {
                let delta = &data["delta"];
                if let Some(text) = delta["text"].as_str() {
                    out.text(text)?;
                } else if let Some(text) = delta["reasoningContent"]["text"].as_str() {
                    out.thinking(text)?;
                } else if let Some(arguments) = delta["toolUse"]["input"].as_str() {
                    out.tool_arguments(arguments);
                }
            }
            "contentBlockStop" => out.close_thinking()?,
            "metadata" => {
                let usage = &data["usage"];
                if let (Some(input_tokens), Some(output_tokens)) = (
                    usage["inputTokens"].as_u64(),
                    usage["outputTokens"].as_u64(),
                ) {
                    out.usage(input_tokens, 0, output_tokens);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn parse_tool_use(tool_use: &Value) -> Option<ToolCall> {
    let id = tool_use["toolUseId"].as_str()?;
    let name = tool_use["name"].as_str()?;
    let input = tool_use.get("input")?;
    Some(ToolCall::new(name.into(), input.clone(), Some(id.into())))
}

fn build_tool(function: &FunctionDeclaration) -> Value {
    json!({
        "toolSpec": {
            "name": function.name,
            "description": function.description,
            "inputSchema": { "json": function.parameters },
        }
    })
}

fn build_message(message: Message, is_last: bool) -> Vec<Value> {
    let Message { role, content } = message;
    match content {
        MessageContent::Text(text) if role.is_assistant() && !is_last => {
            vec![json!({ "role": role, "content": [{ "text": strip_think_tag(&text) }] })]
        }
        MessageContent::Text(text) => vec![json!({ "role": role, "content": [{ "text": text }] })],
        MessageContent::Array(parts) => {
            let content: Vec<Value> = parts.into_iter().map(build_part).collect();
            vec![json!({ "role": role, "content": content })]
        }
        MessageContent::ToolCalls(calls) => build_tool_exchange(calls),
    }
}

fn build_tool_exchange(calls: MessageContentToolCalls) -> Vec<Value> {
    let MessageContentToolCalls {
        tool_results, text, ..
    } = calls;
    let mut assistant_parts = vec![];
    let mut user_parts = vec![];
    if !text.is_empty() {
        assistant_parts.push(json!({ "text": text }));
    }
    for tool_result in tool_results {
        assistant_parts.push(json!({
            "toolUse": {
                "toolUseId": tool_result.call.id,
                "name": tool_result.call.name,
                "input": tool_result.call.arguments,
            }
        }));
        user_parts.push(json!({
            "toolResult": {
                "toolUseId": tool_result.call.id,
                "content": [{ "json": tool_result.output }]
            }
        }));
    }
    vec![
        json!({ "role": "assistant", "content": assistant_parts }),
        json!({ "role": "user", "content": user_parts }),
    ]
}

fn build_part(part: MessageContentPart) -> Value {
    match part {
        MessageContentPart::Text { text } => json!({ "text": text }),
        MessageContentPart::ImageUrl { image_url } => {
            let (mime_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            json!({
                "image": {
                    "format": mime_type.replace("image/", ""),
                    "source": { "bytes": data }
                }
            })
        }
    }
}

/// The body of Cohere's embedding models on Bedrock.
pub struct BedrockEmbeddings;

impl EmbeddingsFormat for BedrockEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, _model: &Model) -> Value {
        json!({
            "texts": data.texts,
            "input_type": input_type(data),
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: EmbeddingsOutput,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings)
    }
}

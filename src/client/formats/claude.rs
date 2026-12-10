use super::{
    ChatFormat, StreamParser, reject_network_images, set_some, split_data_url, thinking_budget,
};
use crate::client::stream_writer::StreamWriter;
use crate::client::thinking::with_thinking;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, Message, MessageContent, MessageContentPart,
    MessageContentToolCalls, Model, ToolCall, extract_system_message,
};
use crate::utils::strip_think_tag;

use anyhow::{Result, bail};
use serde_json::{Value, json};

pub struct ClaudeFormat;

impl ChatFormat for ClaudeFormat {
    fn build_body(&self, data: ChatCompletionsData, model: &Model) -> Result<Value> {
        let ChatCompletionsData {
            mut messages,
            temperature,
            top_p,
            functions,
            stream,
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
            "model": model.real_name(),
            "messages": messages,
        });
        set_some(&mut body, "system", system_message);
        set_some(&mut body, "max_tokens", model.max_tokens_param());
        // Sampling parameters are not allowed together with thinking.
        if let Some(budget_tokens) = thinking_budget(model) {
            body["thinking"] = json!({"type": "enabled", "budget_tokens": budget_tokens});
        } else {
            set_some(&mut body, "temperature", temperature);
            set_some(&mut body, "top_p", top_p);
        }
        if stream {
            body["stream"] = true.into();
        }
        if let Some(functions) = functions {
            body["tools"] = functions
                .iter()
                .map(|v| {
                    json!({
                        "name": v.name,
                        "description": v.description,
                        "input_schema": v.parameters,
                    })
                })
                .collect();
        }
        Ok(body)
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let mut texts = vec![];
        let mut thinking = None;
        let mut tool_calls = vec![];
        for item in reply["content"].as_array().into_iter().flatten() {
            match item["type"].as_str() {
                Some("thinking") => thinking = item["thinking"].as_str().or(thinking),
                Some("text") => texts.extend(item["text"].as_str().filter(|v| !v.is_empty())),
                Some("tool_use") => {
                    if let (Some(name), Some(input), Some(id)) = (
                        item["name"].as_str(),
                        item.get("input"),
                        item["id"].as_str(),
                    ) {
                        tool_calls.push(ToolCall::new(name.into(), input.clone(), Some(id.into())));
                    }
                }
                _ => {}
            }
        }
        let text = with_thinking(thinking, &texts.join("\n\n"));
        if text.is_empty() && tool_calls.is_empty() {
            bail!("Invalid response data: {reply}");
        }
        Ok(ChatCompletionsOutput {
            text,
            tool_calls,
            id: reply["id"].as_str().map(|v| v.to_string()),
            input_tokens: reply["usage"]["input_tokens"].as_u64(),
            output_tokens: reply["usage"]["output_tokens"].as_u64(),
            cached_tokens: None,
        })
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(ClaudeStream { input_tokens: 0 })
    }
}

struct ClaudeStream {
    input_tokens: u64,
}

impl StreamParser for ClaudeStream {
    fn on_event(&mut self, _event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        match data["type"].as_str() {
            Some("message_start") => {
                let usage = &data["message"]["usage"];
                self.input_tokens = usage["input_tokens"].as_u64().unwrap_or_default();
            }
            Some("content_block_start") => {
                let block = &data["content_block"];
                if let (Some("tool_use"), Some(name), Some(id)) = (
                    block["type"].as_str(),
                    block["name"].as_str(),
                    block["id"].as_str(),
                ) {
                    out.start_tool_call(id, name)?;
                }
            }
            Some("content_block_delta") => {
                let delta = &data["delta"];
                if let Some(text) = delta["text"].as_str() {
                    out.text(text)?;
                } else if let Some(text) = delta["thinking"].as_str() {
                    out.thinking(text)?;
                } else if let Some(arguments) = delta["partial_json"].as_str() {
                    out.tool_arguments(arguments);
                }
            }
            Some("content_block_stop") => out.close_thinking()?,
            Some("message_delta") => {
                if let Some(output_tokens) = data["usage"]["output_tokens"].as_u64() {
                    out.usage(self.input_tokens, 0, output_tokens);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn build_message(message: Message, is_last: bool) -> Vec<Value> {
    let Message { role, content } = message;
    match content {
        MessageContent::Text(text) if role.is_assistant() && !is_last => {
            vec![json!({ "role": role, "content": strip_think_tag(&text) })]
        }
        MessageContent::Text(text) => vec![json!({ "role": role, "content": text })],
        MessageContent::Array(parts) => {
            let content: Vec<Value> = parts.into_iter().map(build_part).collect();
            vec![json!({ "role": role, "content": content })]
        }
        MessageContent::ToolCalls(MessageContentToolCalls {
            tool_results, text, ..
        }) => {
            let mut assistant_parts = vec![];
            let mut user_parts = vec![];
            if !text.is_empty() {
                assistant_parts.push(json!({ "type": "text", "text": text }));
            }
            for tool_result in tool_results {
                assistant_parts.push(json!({
                    "type": "tool_use",
                    "id": tool_result.call.id,
                    "name": tool_result.call.name,
                    "input": tool_result.call.arguments,
                }));
                user_parts.push(json!({
                    "type": "tool_result",
                    "tool_use_id": tool_result.call.id,
                    "content": tool_result.output.to_string(),
                }));
            }
            vec![
                json!({ "role": "assistant", "content": assistant_parts }),
                json!({ "role": "user", "content": user_parts }),
            ]
        }
    }
}

fn build_part(part: MessageContentPart) -> Value {
    match part {
        MessageContentPart::Text { text } => json!({ "type": "text", "text": text }),
        MessageContentPart::ImageUrl { image_url } => {
            let (media_type, data) = split_data_url(&image_url.url).unwrap_or_default();
            json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": data,
                }
            })
        }
    }
}

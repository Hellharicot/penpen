use super::body::{parse_embeddings, set_some};
use super::format::{ChatFormat, EmbeddingsFormat, RerankFormat, StreamParser};
use crate::client::stream_writer::{StreamWriter, parse_arguments};
use crate::client::thinking::with_thinking;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput,
    FunctionDeclaration, Message, MessageContent, MessageContentToolCalls, MessageRole, Model,
    RerankData, RerankOutput, ToolCall, ToolResult,
};
use crate::utils::strip_think_tag;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

pub struct OpenAiFormat {
    /// Asks for token usage at the end of a stream. Not every server that speaks this
    /// format accepts the option.
    pub stream_usage: bool,
}

impl ChatFormat for OpenAiFormat {
    fn build_body(&self, data: ChatCompletionsData, model: &Model) -> Result<Value> {
        let ChatCompletionsData {
            messages,
            temperature,
            top_p,
            functions,
            stream,
        } = data;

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
        let max_tokens_field = match model.data().use_max_completion_tokens {
            true => "max_completion_tokens",
            false => "max_tokens",
        };
        set_some(&mut body, max_tokens_field, model.max_tokens_param());
        set_some(&mut body, "temperature", temperature);
        set_some(&mut body, "top_p", top_p);
        if stream {
            body["stream"] = true.into();
            if self.stream_usage {
                body["stream_options"] = json!({"include_usage": true});
            }
        }
        set_some(&mut body, "tools", functions.as_deref().map(build_tools));
        Ok(body)
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let message = &reply["choices"][0]["message"];
        let text = message["content"].as_str().unwrap_or_default();
        let thinking = message["reasoning_content"]
            .as_str()
            .or_else(|| message["reasoning"].as_str())
            .map(|v| v.trim())
            .filter(|v| !v.is_empty());
        let tool_calls = parse_tool_calls(&message["tool_calls"])?;
        if text.is_empty() && tool_calls.is_empty() {
            bail!("Invalid response data: {reply}");
        }
        Ok(ChatCompletionsOutput {
            text: with_thinking(thinking, text),
            tool_calls,
            id: reply["id"].as_str().map(|v| v.to_string()),
            input_tokens: reply["usage"]["prompt_tokens"].as_u64(),
            output_tokens: reply["usage"]["completion_tokens"].as_u64(),
            cached_tokens: reply["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64(),
        })
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(OpenAiStream)
    }
}

struct OpenAiStream;

impl StreamParser for OpenAiStream {
    fn on_event(&mut self, _event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        write_usage(data, out);
        let delta = &data["choices"][0]["delta"];
        if let Some(text) = delta["content"].as_str().filter(|v| !v.is_empty()) {
            out.text(text)?;
        } else if let Some(text) = delta["reasoning_content"]
            .as_str()
            .or_else(|| delta["reasoning"].as_str())
        {
            out.thinking(text)?;
        }
        for item in delta["tool_calls"].as_array().into_iter().flatten() {
            out.tool_call_delta(item)?;
        }
        Ok(())
    }
}

pub(super) fn write_usage(data: &Value, out: &mut StreamWriter) {
    let usage = &data["usage"];
    if usage.is_object() {
        out.usage(
            usage["prompt_tokens"].as_u64().unwrap_or_default(),
            usage["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or_default(),
            usage["completion_tokens"].as_u64().unwrap_or_default(),
        );
    }
}

fn build_message(message: Message, is_last: bool) -> Vec<Value> {
    let Message { role, content } = message;
    match content {
        MessageContent::ToolCalls(MessageContentToolCalls {
            tool_results,
            sequence,
            ..
        }) => {
            let batch_size = if sequence {
                1
            } else {
                tool_results.len().max(1)
            };
            tool_results
                .chunks(batch_size)
                .flat_map(build_tool_exchange)
                .collect()
        }
        MessageContent::Text(text) if role.is_assistant() && !is_last => {
            vec![json!({ "role": role, "content": strip_think_tag(&text) })]
        }
        content => vec![json!({ "role": role, "content": content })],
    }
}

fn build_tool_exchange(results: &[ToolResult]) -> Vec<Value> {
    let calls: Vec<Value> = results
        .iter()
        .map(|v| build_tool_call(&v.call, &json!(v.call.id)))
        .collect();
    let mut messages = vec![json!({ "role": MessageRole::Assistant, "tool_calls": calls })];
    messages.extend(results.iter().map(|v| {
        json!({
            "role": "tool",
            "content": v.output.to_string(),
            "tool_call_id": v.call.id,
        })
    }));
    messages
}

pub(super) fn build_tool_call(call: &ToolCall, id: &Value) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": {
            "name": call.name,
            "arguments": call.arguments.to_string(),
        },
    })
}

pub(super) fn build_tools(functions: &[FunctionDeclaration]) -> Value {
    functions
        .iter()
        .map(|v| json!({ "type": "function", "function": v }))
        .collect()
}

pub(super) fn parse_tool_calls(calls: &Value) -> Result<Vec<ToolCall>> {
    let mut tool_calls = vec![];
    for call in calls.as_array().into_iter().flatten() {
        if let (Some(name), Some(arguments), Some(id)) = (
            call["function"]["name"].as_str(),
            call["function"]["arguments"].as_str(),
            call["id"].as_str(),
        ) {
            let arguments = parse_arguments(name, arguments)?;
            tool_calls.push(ToolCall::new(name.into(), arguments, Some(id.into())));
        }
    }
    Ok(tool_calls)
}

pub struct OpenAiEmbeddings;

impl EmbeddingsFormat for OpenAiEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        json!({
            "input": data.texts,
            "model": model.real_name()
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            data: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            embedding: Vec<f32>,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.data.into_iter().map(|v| v.embedding).collect())
    }
}

/// The rerank API that Cohere introduced and most providers copied.
pub struct CommonRerank;

impl RerankFormat for CommonRerank {
    fn build_body(&self, data: &RerankData, model: &Model) -> Value {
        let mut body = json!({
            "model": model.real_name(),
            "query": data.query,
            "documents": data.documents,
        });
        let limit = match model.client_name().starts_with("voyageai") {
            true => "top_k",
            false => "top_n",
        };
        body[limit] = data.top_n.into();
        body
    }

    fn parse_reply(&self, mut reply: Value) -> Result<RerankOutput> {
        let field = match reply["results"].is_null() {
            true => "data",
            false => "results",
        };
        serde_json::from_value(reply[field].take()).context("Invalid rerank data")
    }
}

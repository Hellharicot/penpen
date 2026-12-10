use super::body::parse_embeddings;
use super::format::{ChatFormat, EmbeddingsFormat, StreamParser};
use super::openai::{OpenAiFormat, parse_tool_calls};
use crate::client::stream_writer::StreamWriter;
use crate::client::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, Model,
};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

/// OpenAI's request body, with replies of its own.
pub struct CohereFormat;

impl ChatFormat for CohereFormat {
    fn build_body(&self, data: ChatCompletionsData, model: &Model) -> Result<Value> {
        let format = OpenAiFormat {
            stream_usage: false,
        };
        let mut body = format.build_body(data, model)?;
        if let Some(body) = body.as_object_mut()
            && let Some(top_p) = body.remove("top_p")
        {
            body.insert("p".to_string(), top_p);
        }
        Ok(body)
    }

    fn parse_reply(&self, reply: &Value) -> Result<ChatCompletionsOutput> {
        let message = &reply["message"];
        let tool_calls = parse_tool_calls(&message["tool_calls"])?;
        let mut text = message["content"][0]["text"].as_str().unwrap_or_default();
        if text.is_empty() && !tool_calls.is_empty() {
            text = message["tool_plan"].as_str().unwrap_or_default();
        }
        if text.is_empty() && tool_calls.is_empty() {
            bail!("Invalid response data: {reply}");
        }
        let usage = &reply["usage"]["billed_units"];
        Ok(ChatCompletionsOutput {
            text: text.to_string(),
            tool_calls,
            id: reply["id"].as_str().map(|v| v.to_string()),
            input_tokens: usage["input_tokens"].as_u64(),
            output_tokens: usage["output_tokens"].as_u64(),
            cached_tokens: None,
        })
    }

    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::new(CohereStream)
    }
}

struct CohereStream;

impl StreamParser for CohereStream {
    fn on_event(&mut self, _event_type: &str, data: &Value, out: &mut StreamWriter) -> Result<()> {
        let message = &data["delta"]["message"];
        let call = &message["tool_calls"];
        match data["type"].as_str() {
            Some("content-delta") => {
                out.text(message["content"]["text"].as_str().unwrap_or_default())?
            }
            Some("tool-plan-delta") => {
                out.text(message["tool_plan"].as_str().unwrap_or_default())?
            }
            Some("tool-call-start") => {
                if let (Some(id), Some(name)) =
                    (call["id"].as_str(), call["function"]["name"].as_str())
                {
                    out.start_tool_call(id, name)?;
                }
            }
            Some("tool-call-delta") => {
                out.tool_arguments(call["function"]["arguments"].as_str().unwrap_or_default())
            }
            Some("message-end") => {
                let usage = &data["delta"]["usage"]["billed_units"];
                if let (Some(input_tokens), Some(output_tokens)) = (
                    usage["input_tokens"].as_u64(),
                    usage["output_tokens"].as_u64(),
                ) {
                    out.usage(input_tokens, 0, output_tokens);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub struct CohereEmbeddings;

impl EmbeddingsFormat for CohereEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        json!({
            "model": model.real_name(),
            "texts": data.texts,
            "input_type": input_type(data),
            "embedding_types": ["float"],
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: Vectors,
        }
        #[derive(Deserialize)]
        struct Vectors {
            float: EmbeddingsOutput,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings.float)
    }
}

pub(super) fn input_type(data: &EmbeddingsData) -> &'static str {
    match data.query {
        true => "search_query",
        false => "search_document",
    }
}

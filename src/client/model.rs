use super::message::{Message, MessageContent};
use crate::client::ToolResult;
use crate::config::providers::ModelData;
use crate::utils::icons::{IMAGES, TOOLS};
use crate::utils::{estimate_token_length, strip_think_tag};

use anyhow::{Result, bail};

use std::fmt::Display;

const PER_MESSAGES_TOKENS: usize = 5;
const BASIS_TOKENS: usize = 2;

#[derive(Debug, Clone)]
pub struct Model {
    client_name: String,
    data: ModelData,
    /// Listed by the user, not just available.
    is_active: bool,
}

impl Default for Model {
    fn default() -> Self {
        Model::new("", "")
    }
}

impl Model {
    pub fn new(client_name: &str, name: &str) -> Self {
        Self {
            client_name: client_name.into(),
            data: ModelData::new(name),
            is_active: false,
        }
    }

    pub fn from_config(client_name: &str, models: &[ModelData]) -> Vec<Self> {
        models
            .iter()
            .map(|v| Model {
                client_name: client_name.to_string(),
                data: v.clone(),
                is_active: false,
            })
            .collect()
    }

    pub fn id(&self) -> String {
        if self.data.name.is_empty() {
            self.client_name.to_string()
        } else {
            format!("{}:{}", self.client_name, self.data.name)
        }
    }

    pub fn is_active(&self) -> bool {
        self.is_active
    }

    pub fn activate(&mut self) {
        self.is_active = true;
    }

    pub fn client_name(&self) -> &str {
        &self.client_name
    }

    pub fn name(&self) -> &str {
        &self.data.name
    }

    pub fn real_name(&self) -> &str {
        self.data.real_name.as_deref().unwrap_or(&self.data.name)
    }

    pub fn model_type(&self) -> ModelType {
        if self.data.model_type.starts_with("embed") {
            ModelType::Embedding
        } else if self.data.model_type.starts_with("rerank") {
            ModelType::Reranker
        } else {
            ModelType::Chat
        }
    }

    pub fn data(&self) -> &ModelData {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut ModelData {
        &mut self.data
    }

    /// The names of the columns of `description`, for a chat model.
    pub fn description_header() -> String {
        chat_columns("input", "output", "$ in", "$ out", "tool")
    }

    pub fn description(&self) -> String {
        match self.model_type() {
            ModelType::Chat => {
                let ModelData {
                    max_input_tokens,
                    max_output_tokens,
                    input_price,
                    output_price,
                    supports_vision,
                    supports_function_calling,
                    ..
                } = &self.data;
                let max_input_tokens = stringify_option_value(max_input_tokens);
                let max_output_tokens = match max_output_tokens {
                    None if self.data.shares_context => "shared".to_string(),
                    value => stringify_option_value(value),
                };
                let input_price = stringify_option_value(input_price);
                let output_price = stringify_option_value(output_price);
                let mut capabilities = vec![];
                if *supports_vision {
                    capabilities.push(IMAGES);
                };
                if *supports_function_calling {
                    capabilities.push(TOOLS);
                };
                let capabilities: String = capabilities
                    .into_iter()
                    .map(|v| format!("{v} "))
                    .collect::<Vec<String>>()
                    .join("");
                chat_columns(
                    &max_input_tokens,
                    &max_output_tokens,
                    &input_price,
                    &output_price,
                    &capabilities,
                )
            }
            ModelType::Embedding => {
                let ModelData {
                    input_price,
                    max_tokens_per_chunk,
                    max_batch_size,
                    ..
                } = &self.data;
                let max_tokens = stringify_option_value(max_tokens_per_chunk);
                let max_batch = stringify_option_value(max_batch_size);
                let price = stringify_option_value(input_price);
                format!("max-tokens:{max_tokens};max-batch:{max_batch};price:{price}")
            }
            ModelType::Reranker => String::new(),
        }
    }

    pub fn cache_read_price(&self) -> Option<f64> {
        self.data
            .cache_read_price
            .or_else(|| self.data.input_price.map(|p| p * 0.1))
    }

    pub fn calculate_cost(
        &self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
    ) -> Option<f64> {
        let in_price = self.data.input_price?;
        let out_price = self.data.output_price?;
        let cache_price = self.cache_read_price().unwrap_or(in_price * 0.1);
        let uncached_input = input_tokens.saturating_sub(cached_tokens);
        Some(
            (uncached_input as f64 * in_price
                + cached_tokens as f64 * cache_price
                + output_tokens as f64 * out_price)
                / 1_000_000.0,
        )
    }

    pub fn reasoning(&self) -> Option<&serde_json::Value> {
        self.data.reasoning.as_ref()
    }

    pub fn max_input_tokens(&self) -> Option<usize> {
        self.data.max_input_tokens
    }

    pub fn max_output_tokens(&self) -> Option<isize> {
        self.data.max_output_tokens
    }

    pub fn no_stream(&self) -> bool {
        self.data.no_stream
    }

    pub fn no_system_message(&self) -> bool {
        self.data.no_system_message
    }

    pub fn system_prompt_prefix(&self) -> Option<&str> {
        self.data.system_prompt_prefix.as_deref()
    }

    pub fn max_tokens_per_chunk(&self) -> Option<usize> {
        self.data.max_tokens_per_chunk
    }

    pub fn default_chunk_size(&self) -> usize {
        self.data.default_chunk_size.unwrap_or(1000)
    }

    pub fn max_batch_size(&self) -> Option<usize> {
        self.data.max_batch_size
    }

    pub fn max_tokens_param(&self) -> Option<isize> {
        if self.data.require_max_tokens {
            self.data.max_output_tokens
        } else {
            None
        }
    }

    pub fn set_max_tokens(
        &mut self,
        max_output_tokens: Option<isize>,
        require_max_tokens: bool,
    ) -> &mut Self {
        match max_output_tokens {
            None | Some(0) => self.data.max_output_tokens = None,
            _ => self.data.max_output_tokens = max_output_tokens,
        }
        self.data.require_max_tokens = require_max_tokens;
        self
    }

    pub fn messages_tokens(&self, messages: &[Message]) -> usize {
        let last = messages.len().saturating_sub(1);
        messages
            .iter()
            .enumerate()
            .map(|(i, message)| message_tokens(message, i == last))
            .sum()
    }

    pub fn total_tokens(&self, messages: &[Message]) -> usize {
        if messages.is_empty() {
            return 0;
        }
        let num_messages = messages.len();
        let message_tokens = self.messages_tokens(messages);
        if messages[num_messages - 1].role.is_user() {
            num_messages * PER_MESSAGES_TOKENS + message_tokens
        } else {
            (num_messages - 1) * PER_MESSAGES_TOKENS + message_tokens
        }
    }

    pub fn guard_max_input_tokens(&self, messages: &[Message]) -> Result<()> {
        let Some(limit) = self.data.max_input_tokens else {
            return Ok(());
        };
        let total_tokens = self.total_tokens(messages) + BASIS_TOKENS;
        // What is asked for the answer is taken from a shared context.
        let answer_tokens = match self.data.shares_context {
            true => self.max_tokens_param().unwrap_or_default().max(0) as usize,
            false => 0,
        };
        if total_tokens + answer_tokens < limit {
            return Ok(());
        }
        match answer_tokens {
            0 => {
                bail!("Too long for the model: about {total_tokens} tokens, for a limit of {limit}")
            }
            _ => bail!(
                "Too long for the model: about {total_tokens} tokens, and {answer_tokens} for the \
                 answer, for a context of {limit}"
            ),
        }
    }
}

/// Reasoning is only sent back for the last message, so it only counts there.
fn message_tokens(message: &Message, is_last: bool) -> usize {
    match &message.content {
        MessageContent::Text(text) if message.role.is_assistant() && !is_last => {
            estimate_token_length(&strip_think_tag(text))
        }
        MessageContent::Text(text) => estimate_token_length(text),
        MessageContent::Array(parts) => parts
            .iter()
            .filter_map(|v| v.as_text())
            .map(estimate_token_length)
            .sum(),
        MessageContent::ToolCalls(calls) => {
            let results = calls.tool_results.iter().map(tool_result_tokens);
            estimate_token_length(&calls.text) + results.sum::<usize>()
        }
    }
}

fn tool_result_tokens(result: &ToolResult) -> usize {
    serde_json::to_string(result).map_or(0, |v| estimate_token_length(&v))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ModelType {
    Chat,
    Embedding,
    Reranker,
}

impl Display for ModelType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelType::Chat => write!(f, "chat"),
            ModelType::Embedding => write!(f, "embedding"),
            ModelType::Reranker => write!(f, "reranker"),
        }
    }
}

impl ModelType {
    pub fn can_create_from_name(self) -> bool {
        match self {
            ModelType::Chat => true,
            ModelType::Embedding => false,
            ModelType::Reranker => true,
        }
    }
}

fn chat_columns(context: &str, output: &str, price_in: &str, price_out: &str, can: &str) -> String {
    format!("{context:>8} / {output:>8}  |  {price_in:>6} / {price_out:>6}  {can:>6}")
}

fn stringify_option_value<T>(value: &Option<T>) -> String
where
    T: std::fmt::Display,
{
    match value {
        Some(value) => value.to_string(),
        None => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::Model;
    use crate::client::{Message, MessageContent, MessageRole, ToolCall, ToolResult};
    use crate::utils::estimate_token_length;

    use serde_json::json;

    #[test]
    fn tokens_are_counted_for_every_kind_of_content() {
        let call = ToolCall::new("t".into(), json!({"city": "Paris"}), None);
        let result = ToolResult::new(call, json!("sunny today"));
        let thought = "<think>\na long thought here\n</think>\n\nshort answer";
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"role": "assistant", "content": thought},
            {"role": "user", "content": [
                {"type": "text", "text": "two words"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}},
            ]},
            {"role": "assistant", "content": {
                "tool_results": [result], "text": "let me look", "sequence": false,
            }},
            {"role": "assistant", "content": thought},
        ]))
        .unwrap();
        // Reasoning only counts in the last message.
        let expected = estimate_token_length("short answer")
            + estimate_token_length("two words")
            + estimate_token_length("let me look")
            + estimate_token_length(&json!(result).to_string())
            + estimate_token_length(thought);
        let model = Model::new("c", "m");
        assert_eq!(model.messages_tokens(&messages), expected);
        assert_eq!(model.messages_tokens(&[]), 0);
    }

    #[test]
    fn the_answer_counts_in_a_shared_context() {
        let text = "word ".repeat(80);
        let messages = [Message::new(MessageRole::User, MessageContent::Text(text))];
        let mut model = Model::new("c", "m");
        let tokens = model.total_tokens(&messages);
        model.data_mut().max_input_tokens = Some(tokens + 50);
        model.set_max_tokens(Some(100), true);
        model.guard_max_input_tokens(&messages).unwrap();
        assert!(model.description().contains("/      100"));

        model.data_mut().shares_context = true;
        let error = model.guard_max_input_tokens(&messages).unwrap_err();
        assert!(error.to_string().contains("100 for the answer"), "{error}");
        model.set_max_tokens(None, false);
        model.guard_max_input_tokens(&messages).unwrap();
        assert!(model.description().contains("/   shared"));
        model.data_mut().max_input_tokens = Some(tokens);
        assert!(model.guard_max_input_tokens(&messages).is_err());
    }
}

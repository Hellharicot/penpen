//! What a client takes and returns, and the port that talking to one implements.
use super::message::Message;
use super::model::Model;
use super::stream_handler::StreamSink;
use super::tool::{FunctionDeclaration, ToolCall};

use anyhow::Result;

#[async_trait::async_trait]
pub trait Client: Sync + Send {
    fn model(&self) -> &Model;

    async fn chat_completions(&self, data: ChatCompletionsData) -> Result<ChatCompletionsOutput>;

    async fn chat_completions_streaming(
        &self,
        handler: &mut dyn StreamSink,
        data: ChatCompletionsData,
    ) -> Result<()>;
}

#[derive(Debug, Clone)]
pub struct ChatCompletionsData {
    pub messages: Vec<Message>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub functions: Option<Vec<FunctionDeclaration>>,
    pub stream: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ChatCompletionsOutput {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    /// What writing to the cache adds to the price of the input, in input tokens: 25 for 100
    /// tokens written at 1.25 times the price.
    pub cache_write_extra: u64,
    /// The answer stopped at a limit, of its length or of the context.
    pub is_cut: bool,
}

#[cfg(test)]
impl ChatCompletionsOutput {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            ..Default::default()
        }
    }
}

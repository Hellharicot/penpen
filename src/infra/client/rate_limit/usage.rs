//! The tokens of a streamed reply, read on their way to who shows it.
use crate::base::AbortSignal;
use crate::domain::client::{StreamSink, ToolCall};

use anyhow::Result;

pub struct CountUsage<'a> {
    inner: &'a mut dyn StreamSink,
    used: Option<(u64, u64)>,
}

impl<'a> CountUsage<'a> {
    pub fn new(inner: &'a mut dyn StreamSink) -> Self {
        Self { inner, used: None }
    }

    /// Input, cached or not, and output.
    pub fn used(&self) -> Option<(u64, u64)> {
        self.used
    }
}

impl StreamSink for CountUsage<'_> {
    fn text(&mut self, text: &str) -> Result<()> {
        self.inner.text(text)
    }

    fn thinking(&mut self, text: &str) -> Result<()> {
        self.inner.thinking(text)
    }

    fn done(&mut self) {
        self.inner.done();
    }

    fn tool_call(&mut self, call: ToolCall) -> Result<()> {
        self.inner.tool_call(call)
    }

    fn abort(&self) -> AbortSignal {
        self.inner.abort()
    }

    fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.used = Some((input_tokens, output_tokens));
        self.inner.usage(input_tokens, cached_tokens, output_tokens);
    }

    fn cache_write(&mut self, extra: u64) {
        self.inner.cache_write(extra);
    }

    fn cut(&mut self) {
        self.inner.cut();
    }
}

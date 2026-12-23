//! Pure stream sink that collects chunks into a `ChatCompletionsOutput`.
use super::client_io::ChatCompletionsOutput;
use super::stream_handler::{SseEvent, StreamSink};
use super::tool::ToolCall;
use crate::base::AbortSignal;

use anyhow::Result;

/// Collects a streamed provider reply into a `ChatCompletionsOutput` while forwarding
/// each `SseEvent` to a caller-supplied callback.
///
/// Errors returned by the callback are propagated for text and thinking deliveries
/// unless the abort signal has already fired.
pub struct StreamCollector<F> {
    emit: F,
    abort_signal: AbortSignal,
    buffer: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<(u64, u64, u64)>,
    cache_write_extra: u64,
    is_cut: bool,
}

impl<F> StreamCollector<F>
where
    F: FnMut(SseEvent) -> Result<()> + Send,
{
    pub fn new(emit: F, abort_signal: AbortSignal) -> Self {
        Self {
            emit,
            abort_signal,
            buffer: String::new(),
            tool_calls: Vec::new(),
            usage: None,
            cache_write_extra: 0,
            is_cut: false,
        }
    }

    fn add(&mut self, text: &str, event: fn(String) -> SseEvent) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.buffer.push_str(text);
        if let Err(err) = (self.emit)(event(text.to_string())) {
            if self.abort_signal.aborted() {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    pub fn into_output(self) -> ChatCompletionsOutput {
        ChatCompletionsOutput {
            text: self.buffer,
            tool_calls: self.tool_calls,
            input_tokens: self.usage.map(|(input, _, _)| input),
            output_tokens: self.usage.map(|(_, _, output)| output),
            cached_tokens: self.usage.map(|(_, cached, _)| cached),
            cache_write_extra: self.cache_write_extra,
            is_cut: self.is_cut,
        }
    }
}

impl<F> StreamSink for StreamCollector<F>
where
    F: FnMut(SseEvent) -> Result<()> + Send,
{
    fn text(&mut self, text: &str) -> Result<()> {
        self.add(text, SseEvent::Text)
    }

    fn thinking(&mut self, text: &str) -> Result<()> {
        self.add(text, SseEvent::Thinking)
    }

    fn done(&mut self) {
        let _ = (self.emit)(SseEvent::Done);
    }

    fn tool_call(&mut self, call: ToolCall) -> Result<()> {
        self.tool_calls.push(call);
        Ok(())
    }

    fn abort(&self) -> AbortSignal {
        self.abort_signal.clone()
    }

    fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.usage = Some((input_tokens, cached_tokens, output_tokens));
    }

    fn cache_write(&mut self, extra: u64) {
        self.cache_write_extra = extra;
    }

    fn cut(&mut self) {
        self.is_cut = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{SseEvent, StreamCollector, StreamSink};
    use crate::base::create_abort_signal;
    use crate::domain::client::ToolCall;

    use serde_json::json;

    #[test]
    fn collector_records_stream_output_and_emits_events() {
        let mut events = Vec::new();
        let mut collector = StreamCollector::new(
            |event| {
                events.push(event);
                Ok(())
            },
            create_abort_signal(),
        );
        collector.text("").unwrap();
        collector.thinking("<think>ok</think>").unwrap();
        collector.text("answer").unwrap();
        collector
            .tool_call(ToolCall::new("read".into(), json!({}), None))
            .unwrap();
        collector.usage(10, 4, 3);
        collector.cache_write(2);
        collector.cut();
        collector.done();

        let output = collector.into_output();
        assert_eq!(output.text, "<think>ok</think>answer");
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.input_tokens, Some(10));
        assert_eq!(output.cached_tokens, Some(4));
        assert_eq!(output.output_tokens, Some(3));
        assert_eq!(output.cache_write_extra, 2);
        assert!(output.is_cut);
        assert_eq!(events.len(), 3);
        assert!(matches!(&events[0], SseEvent::Thinking(s) if s == "<think>ok</think>"));
        assert!(matches!(&events[1], SseEvent::Text(s) if s == "answer"));
        assert!(matches!(&events[2], SseEvent::Done));
    }

    #[test]
    fn collector_errors_on_closed_receiver_unless_aborted() {
        let signal = create_abort_signal();
        let mut collector =
            StreamCollector::new(|_| Err(anyhow::anyhow!("channel closed")), signal.clone());
        let err = collector.text("hello").unwrap_err();
        assert_eq!(err.to_string(), "channel closed");

        signal.set_ctrlc();
        assert!(collector.text("world").is_ok());
        collector.done();
        assert_eq!(collector.into_output().text, "helloworld");
    }
}

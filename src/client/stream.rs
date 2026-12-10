use super::{ToolCall, catch_error};
use crate::utils::{AbortSignal, base64_decode};

use anyhow::{Context, Result, anyhow, bail};
use aws_smithy_eventstream::frame::{DecodedFrame, MessageFrameDecoder};
use aws_smithy_eventstream::smithy::parse_response_headers;
use bytes::BytesMut;
use futures_util::{Stream, StreamExt};
use log::warn;
use reqwest::{RequestBuilder, Response};
use reqwest_eventsource::{Error as EventSourceError, Event, RequestBuilderExt};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

pub struct SseHandler {
    sender: UnboundedSender<SseEvent>,
    abort_signal: AbortSignal,
    buffer: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<(u64, u64, u64)>,
}

impl SseHandler {
    pub fn new(sender: UnboundedSender<SseEvent>, abort_signal: AbortSignal) -> Self {
        Self {
            sender,
            abort_signal,
            buffer: String::new(),
            tool_calls: Vec::new(),
            usage: None,
        }
    }

    pub fn text(&mut self, text: &str) -> Result<()> {
        // debug!("HandleText: {}", text);
        if text.is_empty() {
            return Ok(());
        }
        self.buffer.push_str(text);
        let ret = self
            .sender
            .send(SseEvent::Text(text.to_string()))
            .with_context(|| "Failed to send SseEvent:Text");
        if let Err(err) = ret {
            if self.abort_signal.aborted() {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    pub fn done(&mut self) {
        // debug!("HandleDone");
        let ret = self.sender.send(SseEvent::Done);
        if ret.is_err() {
            if self.abort_signal.aborted() {
                return;
            }
            warn!("Failed to send SseEvent:Done");
        }
    }

    pub fn tool_call(&mut self, call: ToolCall) -> Result<()> {
        // debug!("HandleCall: {:?}", call);
        self.tool_calls.push(call);
        Ok(())
    }

    pub fn abort(&self) -> AbortSignal {
        self.abort_signal.clone()
    }

    pub fn tool_calls(&self) -> &[ToolCall] {
        &self.tool_calls
    }

    pub fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.usage = Some((input_tokens, cached_tokens, output_tokens));
    }

    pub fn take_with_usage(self) -> (String, Vec<ToolCall>, Option<(u64, u64, u64)>) {
        let Self {
            buffer,
            tool_calls,
            usage,
            ..
        } = self;
        (buffer, tool_calls, usage)
    }
}

#[derive(Debug)]
pub enum SseEvent {
    Text(String),
    Done,
}

/// Calls `handle` with the data of each event, until it returns `true`.
pub async fn sse_stream<F>(builder: RequestBuilder, mut handle: F) -> Result<()>
where
    F: FnMut(&str) -> Result<bool>,
{
    let mut events = builder.eventsource()?;
    while let Some(event) = events.next().await {
        let message = match event {
            Ok(Event::Open) => continue,
            Ok(Event::Message(message)) => message,
            Err(EventSourceError::StreamEnded) => break,
            Err(err) => return explain_sse_error(err).await,
        };
        if handle(&message.data)? {
            break;
        }
    }
    Ok(())
}

async fn explain_sse_error(err: EventSourceError) -> Result<()> {
    match err {
        EventSourceError::InvalidStatusCode(status, res) => {
            let text = res.text().await?;
            let status = status.as_u16();
            let Ok(data) = text.parse::<Value>() else {
                bail!("Invalid response data: {text} (status: {status})");
            };
            catch_error(&data, status)
        }
        EventSourceError::InvalidContentType(header_value, res) => {
            let text = res.text().await?;
            bail!(
                "Invalid response event-stream. content-type: {}, data: {text}",
                header_value.to_str().unwrap_or_default()
            )
        }
        err => bail!("{err}"),
    }
}

pub async fn json_stream<S, F, E>(mut stream: S, mut handle: F) -> Result<()>
where
    S: Stream<Item = Result<bytes::Bytes, E>> + Unpin,
    F: FnMut(&str) -> Result<()>,
    E: std::error::Error,
{
    let mut parser = JsonStreamParser::default();
    let mut unparsed_bytes = vec![];
    while let Some(chunk_bytes) = stream.next().await {
        let chunk_bytes =
            chunk_bytes.map_err(|err| anyhow!("Failed to read json stream, {err}"))?;
        unparsed_bytes.extend(chunk_bytes);
        // A chunk can end in the middle of a character.
        let Ok(text) = std::str::from_utf8(&unparsed_bytes) else {
            continue;
        };
        parser.process(text, &mut handle)?;
        unparsed_bytes.clear();
    }
    if !unparsed_bytes.is_empty() {
        let text = std::str::from_utf8(&unparsed_bytes)?;
        parser.process(text, &mut handle)?;
    }

    Ok(())
}

/// Reads the binary AWS event stream. `on_event` gets the type and data of each event.
pub async fn read_aws_events(
    response: Response,
    mut on_event: impl FnMut(&str, &str) -> Result<()>,
) -> Result<()> {
    let mut stream = response.bytes_stream();
    let mut buffer = BytesMut::new();
    let mut decoder = MessageFrameDecoder::new();
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk?);
        while let DecodedFrame::Complete(message) = decoder.decode_frame(&mut buffer)? {
            let headers = parse_response_headers(&message)?;
            let event_type = headers.smithy_type.as_str();
            check_message_type(headers.message_type.as_str(), event_type, message.payload())?;
            on_event(event_type, std::str::from_utf8(message.payload())?)?;
        }
    }
    Ok(())
}

fn check_message_type(message_type: &str, smithy_type: &str, payload: &[u8]) -> Result<()> {
    match message_type {
        "event" => Ok(()),
        "exception" => {
            let payload = base64_decode(payload)?;
            let data = String::from_utf8_lossy(&payload);
            bail!("Invalid response data: {data} (smithy_type: {smithy_type})")
        }
        _ => {
            bail!("Unrecognized message, message_type: {message_type}, smithy_type: {smithy_type}",)
        }
    }
}

#[derive(Debug, Default)]
struct JsonStreamParser {
    buffer: Vec<char>,
    cursor: usize,
    start: Option<usize>,
    balances: Vec<char>,
    quoting: bool,
    escape: bool,
}

impl JsonStreamParser {
    fn process<F>(&mut self, text: &str, handle: &mut F) -> Result<()>
    where
        F: FnMut(&str) -> Result<()>,
    {
        self.buffer.extend(text.chars());

        for i in self.cursor..self.buffer.len() {
            if let Some(value) = self.read_char(i) {
                handle(&value)?;
            }
        }
        self.cursor = self.buffer.len();
        Ok(())
    }

    /// Returns a top-level object when the character at `i` completes one.
    fn read_char(&mut self, i: usize) -> Option<String> {
        let ch = self.buffer[i];
        if self.quoting {
            self.read_quoted(ch);
            return None;
        }
        if ch == '{' && self.balances.is_empty() {
            self.start = Some(i);
        }
        match ch {
            '"' => self.quoting = true,
            '{' => self.balances.push(ch),
            '[' if self.start.is_some() => self.balances.push(ch),
            ']' => drop(self.balances.pop()),
            '}' => {
                self.balances.pop();
                return self.take_value(i);
            }
            _ => {}
        }
        None
    }

    fn read_quoted(&mut self, ch: char) {
        if ch == '"' && !self.escape {
            self.quoting = false;
        }
        self.escape = ch == '\\' && !self.escape;
    }

    /// The object that ends at `end`, unless it is nested in another one.
    fn take_value(&mut self, end: usize) -> Option<String> {
        if !self.balances.is_empty() {
            return None;
        }
        let start = self.start.take()?;
        Some(self.buffer[start..=end].iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::json_stream;

    use bytes::Bytes;
    use futures_util::stream;
    use rand::Rng;

    fn split_chunks(text: &str) -> Vec<Vec<u8>> {
        let mut rng = rand::rng();
        let len = text.len();
        let cut1 = rng.random_range(1..len - 1);
        let cut2 = rng.random_range(cut1 + 1..len);
        let chunk1 = text.as_bytes()[..cut1].to_vec();
        let chunk2 = text.as_bytes()[cut1..cut2].to_vec();
        let chunk3 = text.as_bytes()[cut2..].to_vec();
        vec![chunk1, chunk2, chunk3]
    }

    macro_rules! assert_json_stream {
        ($input:expr, $output:expr) => {
            let chunks: Vec<_> = split_chunks($input)
                .into_iter()
                .map(|chunk| Ok::<_, std::convert::Infallible>(Bytes::from(chunk)))
                .collect();
            let stream = stream::iter(chunks);
            let mut output = vec![];
            let ret = json_stream(stream, |data| {
                output.push(data.to_string());
                Ok(())
            })
            .await;
            assert!(ret.is_ok());
            assert_eq!($output.replace("\r\n", "\n"), output.join("\n"))
        };
    }

    #[tokio::test]
    async fn test_json_stream_ndjson() {
        let data = r#"{"key": "value"}
{"key": "value2"}
{"key": "value3"}"#;
        assert_json_stream!(data, data);
    }

    #[tokio::test]
    async fn test_json_stream_array() {
        let input = r#"[
{"key": "value"},
{"key": "value2"},
{"key": "value3"},"#;
        let output = r#"{"key": "value"}
{"key": "value2"}
{"key": "value3"}"#;
        assert_json_stream!(input, output);
    }
}

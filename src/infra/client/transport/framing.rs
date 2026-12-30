//! Cuts a streamed reply into its server-sent events.
use super::rate_limited::RateLimited;
use super::response::catch_error;

use anyhow::{Result, bail};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderValue};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::Value;

/// Calls `handle` with the data of each event, until it returns `true`.
pub async fn sse_stream<F>(builder: RequestBuilder, mut handle: F) -> Result<()>
where
    F: FnMut(&str) -> Result<bool>,
{
    let response = builder.header(ACCEPT, "text/event-stream").send().await?;
    let status = response.status();
    if status != StatusCode::OK {
        return explain_status_error(response).await;
    }
    let content_type = response.headers().get(CONTENT_TYPE).cloned();
    if !is_event_stream(content_type.as_ref()) {
        return explain_content_type_error(response, content_type.as_ref()).await;
    }

    let mut stream = response.bytes_stream();
    let mut decoder = SseDecoder::new();
    let mut events = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        decoder.push_chunk(&chunk, &mut events)?;
        for data in events.drain(..) {
            if handle(&data)? {
                return Ok(());
            }
        }
    }
    decoder.finish(&mut events)?;
    for data in events.drain(..) {
        if handle(&data)? {
            break;
        }
    }
    Ok(())
}

/// Incremental UTF-8 Server-Sent Events decoder (replaces `eventsource-stream`, RUSTSEC-2026-0733).
struct SseDecoder {
    raw: Vec<u8>,
    text: String,
    started: bool,
    data: String,
}

impl SseDecoder {
    fn new() -> Self {
        Self {
            raw: Vec::new(),
            text: String::new(),
            started: false,
            data: String::new(),
        }
    }

    fn push_chunk(&mut self, chunk: &[u8], events: &mut Vec<String>) -> Result<()> {
        self.raw.extend_from_slice(chunk);
        match std::str::from_utf8(&self.raw) {
            Ok(valid) => {
                self.text.push_str(valid);
                self.raw.clear();
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    let valid = std::str::from_utf8(&self.raw[..valid_up_to])?;
                    self.text.push_str(valid);
                    self.raw.drain(..valid_up_to);
                }
                if err.error_len().is_some() {
                    return Err(anyhow::anyhow!(err));
                }
            }
        }
        self.drain_lines(false, events);
        Ok(())
    }

    fn finish(&mut self, events: &mut Vec<String>) -> Result<()> {
        if !self.raw.is_empty() {
            std::str::from_utf8(&self.raw)?;
        }
        self.drain_lines(true, events);
        Ok(())
    }

    fn drain_lines(&mut self, eof: bool, events: &mut Vec<String>) {
        if !self.started && !self.text.is_empty() {
            self.started = true;
            if self.text.starts_with('\u{FEFF}') {
                self.text.drain(..'\u{FEFF}'.len_utf8());
            }
        }
        let mut consumed = 0;
        let bytes = self.text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let step = match bytes[i] {
                b'\n' => 1,
                b'\r' if i + 1 < bytes.len() && bytes[i + 1] == b'\n' => 2,
                b'\r' if i + 1 < bytes.len() || eof => 1,
                b'\r' => break,
                _ => {
                    i += 1;
                    continue;
                }
            };
            handle_sse_line(&mut self.data, &self.text[consumed..i], events);
            i += step;
            consumed = i;
        }
        if consumed > 0 {
            self.text.drain(..consumed);
        }
    }
}

fn handle_sse_line(data_buf: &mut String, line: &str, events: &mut Vec<String>) {
    if line.is_empty() {
        if !data_buf.is_empty() {
            let mut data = std::mem::take(data_buf);
            if data.ends_with('\n') {
                data.pop();
            }
            events.push(data);
        }
        return;
    }
    if line.starts_with(':') {
        return;
    }
    let (field, value) = match line.split_once(':') {
        Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
        None => (line, ""),
    };
    if field == "data" {
        data_buf.push_str(value);
        data_buf.push('\n');
    }
}

fn is_event_stream(content_type: Option<&HeaderValue>) -> bool {
    content_type
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .is_some_and(|parsed| {
            parsed.type_() == mime::TEXT && parsed.subtype() == mime::EVENT_STREAM
        })
}

async fn explain_status_error(response: Response) -> Result<()> {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let headers = response.headers().clone();
        let text = response.text().await.unwrap_or_default();
        return Err(RateLimited::new(&headers, &text).into());
    }
    let text = response.text().await?;
    let status = status.as_u16();
    let Ok(data) = text.parse::<Value>() else {
        bail!("Invalid response data: {text} (status: {status})");
    };
    catch_error(&data, status)?;
    bail!("Invalid response status: {status}, data: {data}")
}

async fn explain_content_type_error(
    response: Response,
    content_type: Option<&HeaderValue>,
) -> Result<()> {
    let content_type = content_type
        .map(|value| value.to_str().unwrap_or_default())
        .unwrap_or_default()
        .to_string();
    let text = response.text().await?;
    bail!("Invalid response event-stream. content-type: {content_type}, data: {text}")
}

#[cfg(test)]
mod tests {
    use super::sse_stream;

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    fn serve(head: &str, body: &str) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let response = format!("HTTP/1.1 {head}\r\nconnection: close\r\n\r\n{body}");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 1024];
            let _ = stream.read(&mut buffer);
            stream.write_all(response.as_bytes()).unwrap();
        });
        (url, server)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn reads_events_and_stops_when_the_handler_is_done() {
        let (url, server) = serve(
            "200 OK\r\ncontent-type: text/event-stream; charset=utf-8",
            "data: first\ndata: second\n\nevent: notice\ndata: [DONE]\n\ndata: ignored\n\n",
        );
        let mut received = Vec::new();
        sse_stream(client().post(url), |data| {
            received.push(data.to_string());
            Ok(data == "[DONE]")
        })
        .await
        .unwrap();
        server.join().unwrap();
        assert_eq!(received, ["first\nsecond", "[DONE]"]);
    }

    #[tokio::test]
    async fn an_http_error_still_describes_the_provider_reply() {
        let (url, server) = serve(
            "400 Bad Request\r\ncontent-type: application/json",
            r#"{"error":{"message":"bad request"}}"#,
        );
        let err = sse_stream(client().post(url), |_| Ok(false))
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(err.to_string(), "bad request");
    }

    #[tokio::test]
    async fn a_success_that_is_not_an_event_stream_says_why() {
        let (url, server) = serve("200 OK\r\ncontent-type: application/json", "{}");
        let err = sse_stream(client().post(url), |_| Ok(false))
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(
            err.to_string(),
            "Invalid response event-stream. content-type: application/json, data: {}"
        );
    }

    #[tokio::test]
    async fn a_malformed_or_missing_content_type_is_rejected() {
        for head in [
            "200 OK\r\ncontent-type: text/event-stream; charset",
            "200 OK",
        ] {
            let (url, server) = serve(head, "");
            let err = sse_stream(client().post(url), |_| Ok(false))
                .await
                .unwrap_err();
            server.join().unwrap();
            assert!(
                err.to_string()
                    .starts_with("Invalid response event-stream. content-type:"),
                "{err}"
            );
        }
    }

    #[tokio::test]
    async fn a_connection_that_fails_says_why() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let err = sse_stream(client().post(url), |_| Ok(false))
            .await
            .unwrap_err();
        let error = format!("{err:#}").to_lowercase();
        // Windows says "actively refused it" instead of "connection refused".
        assert!(error.contains("refused"), "{error}");
    }

    #[test]
    fn decoder_handles_utf8_bom_and_split_chunks() {
        let mut decoder = super::SseDecoder::new();
        let mut events = Vec::new();
        decoder.push_chunk(&[0xEF, 0xBB], &mut events).unwrap();
        decoder.push_chunk(b"\xBFdata: \xC3", &mut events).unwrap();
        decoder.push_chunk(b"\xA9\r", &mut events).unwrap();
        decoder
            .push_chunk(b"\n\rdata:  two\r\n\r\n", &mut events)
            .unwrap();
        decoder.finish(&mut events).unwrap();
        assert_eq!(events, ["é", " two"]);

        let mut bom_only = super::SseDecoder::new();
        let mut empty = Vec::new();
        bom_only
            .push_chunk("\u{FEFF}".as_bytes(), &mut empty)
            .unwrap();
        bom_only.finish(&mut empty).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn decoder_ignores_comments_non_data_and_incomplete_events() {
        let mut decoder = super::SseDecoder::new();
        let mut events = Vec::new();
        decoder
            .push_chunk(
                b": keep-alive\n\nevent: ping\n\ndata:\n\ndata: a\ndata: b\n\ndata: trailing",
                &mut events,
            )
            .unwrap();
        decoder.finish(&mut events).unwrap();
        assert_eq!(events, ["", "a\nb"]);
    }

    #[test]
    fn decoder_rejects_invalid_and_truncated_utf8() {
        let mut invalid = super::SseDecoder::new();
        let mut events = Vec::new();
        assert!(invalid.push_chunk(&[0xFF], &mut events).is_err());

        let mut truncated = super::SseDecoder::new();
        truncated.push_chunk(&[0xE2, 0x82], &mut events).unwrap();
        assert!(truncated.finish(&mut events).is_err());
    }
}

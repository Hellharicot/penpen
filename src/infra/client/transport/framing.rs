//! Cuts a streamed reply into its server-sent events.
use super::rate_limited::RateLimited;
use super::response::catch_error;

use anyhow::{Result, bail};
use eventsource_stream::Eventsource;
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

    let mut events = response.bytes_stream().eventsource();
    while let Some(event) = events.next().await {
        let event = event.map_err(|err| anyhow::anyhow!(err))?;
        if handle(&event.data)? {
            break;
        }
    }
    Ok(())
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
}

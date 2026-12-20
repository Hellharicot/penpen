//! Cuts a streamed reply into its server-sent events.
use super::response::catch_error;

use anyhow::{Result, bail};
use futures_util::StreamExt;
use reqwest::RequestBuilder;
use reqwest_eventsource::{Error as EventSourceError, Event, RequestBuilderExt};
use serde_json::Value;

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
        // With its causes, such as a refused connection.
        err => bail!("{:#}", anyhow::Error::new(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::sse_stream;

    #[tokio::test]
    async fn a_connection_that_fails_says_why() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err = sse_stream(client.post(url), |_| Ok(false))
            .await
            .unwrap_err();
        let error = format!("{err:#}").to_lowercase();
        // Windows says "actively refused it" instead of "connection refused".
        assert!(error.contains("refused"), "{error}");
    }
}

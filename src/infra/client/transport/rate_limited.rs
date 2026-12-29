//! A 429, as an error that says when to try again.
use super::response::error_text;

use reqwest::header::{HeaderMap, RETRY_AFTER};

use std::fmt;
use std::time::Duration;

/// What some providers also answer with a 429, and that waiting does not change.
const FINAL_CODES: [&str; 3] = [
    "insufficient_quota",
    "billing_hard_limit_reached",
    "billing_not_active",
];

#[derive(Debug)]
pub struct RateLimited {
    pub message: String,
    pub retry_after: Option<Duration>,
    pub is_final: bool,
}

impl RateLimited {
    /// The body may be anything: a proxy answers in HTML, or with nothing.
    pub fn new(headers: &HeaderMap, body: &str) -> Self {
        Self {
            message: error_text(body),
            retry_after: retry_after(headers),
            is_final: FINAL_CODES.iter().any(|v| body.contains(v)),
        }
    }
}

impl fmt::Display for RateLimited {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (status: 429)", self.message)
    }
}

impl std::error::Error for RateLimited {}

/// `retry-after-ms`, or `retry-after` in seconds or as a date.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let read = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    let millis = read("retry-after-ms").and_then(|v| v.parse::<f64>().ok());
    if let Some(delay) = millis.and_then(|v| Duration::try_from_secs_f64(v / 1000.0).ok()) {
        return Some(delay);
    }
    let value = read(RETRY_AFTER.as_str())?;
    if let Ok(seconds) = value.parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let date = jiff::fmt::rfc2822::parse(value).ok()?.timestamp();
    let millis = date.as_millisecond() - jiff::Timestamp::now().as_millisecond();
    Some(Duration::from_millis(u64::try_from(millis).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::RateLimited;

    use reqwest::header::{HeaderMap, HeaderValue};
    use std::time::Duration;

    fn delay(name: &'static str, value: &str) -> Option<Duration> {
        let mut headers = HeaderMap::new();
        headers.insert(name, HeaderValue::from_str(value).unwrap());
        RateLimited::new(&headers, "").retry_after
    }

    #[test]
    fn retry_after_is_read_in_its_three_forms() {
        assert_eq!(delay("retry-after", "7"), Some(Duration::from_secs(7)));
        assert_eq!(
            delay("retry-after-ms", "250"),
            Some(Duration::from_millis(250))
        );
        let past = "Wed, 21 Oct 2015 07:28:00 GMT";
        assert_eq!(delay("retry-after", past), Some(Duration::ZERO));
        let future = delay("retry-after", "Fri, 01 Jan 2100 00:00:00 GMT").unwrap();
        assert!(future > Duration::from_secs(3600));
        for invalid in ["soon", "-3", "inf", "NaN"] {
            assert_eq!(delay("retry-after", invalid), None, "{invalid}");
        }
    }

    #[test]
    fn a_429_keeps_its_message_and_status_whatever_its_body() {
        let error = |body| RateLimited::new(&HeaderMap::new(), body);
        let json = error(r#"{"object":"error","message":"Rate limit exceeded"}"#);
        assert_eq!(json.to_string(), "Rate limit exceeded (status: 429)");
        assert_eq!(error("").to_string(), "Too many requests (status: 429)");
        assert_eq!(
            error("<p>slow</p>").to_string(),
            "<p>slow</p> (status: 429)"
        );
        assert!(!json.is_final);
        assert!(error(r#"{"error":{"message":"m","type":"insufficient_quota"}}"#).is_final);
    }
}

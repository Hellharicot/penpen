//! `--debug`: shows each request as the provider gets it.
use crate::base::dimmed_text;
use crate::infra::client::providers::provider::RequestData;

use serde_json::Value;

use std::io::{Write, stdout};
use std::sync::atomic::{AtomicBool, Ordering};

/// Longer texts without a space are encoded data, such as images.
const MAX_WORD_LENGTH: usize = 500;

/// For the whole process, so reloading the config does not turn it off.
static IS_ON: AtomicBool = AtomicBool::new(false);

pub fn set_debug(is_on: bool) {
    IS_ON.store(is_on, Ordering::Relaxed);
}

pub fn is_debug() -> bool {
    IS_ON.load(Ordering::Relaxed)
}

pub fn show_request(request: &RequestData) {
    if !is_debug() {
        return;
    }
    // A spinner may be on this line, and the terminal in raw mode.
    let text = dimmed_text(&describe(request)).replace('\n', "\r\n");
    let mut stdout = stdout().lock();
    let _ = write!(stdout, "\r\x1b[J{text}\r\n\r\n");
    let _ = stdout.flush();
}

fn describe(request: &RequestData) -> String {
    let mut lines = vec![format!("{} {}", request.method(), request.url)];
    for (name, value) in &request.headers {
        let is_secret = name.contains("key") || name == "authorization";
        let value = if is_secret { "***" } else { value };
        lines.push(format!("{name}: {value}"));
    }
    let mut body = request.body.clone();
    shorten_data(&mut body);
    if !body.is_null() {
        lines.push(format!("{body:#}"));
    }
    lines.join("\n")
}

fn shorten_data(value: &mut Value) {
    match value {
        Value::String(text) if text.len() > MAX_WORD_LENGTH && !text.contains([' ', '\n']) => {
            let start: String = text.chars().take(40).collect();
            *text = format!("{start}... ({} bytes)", text.len());
        }
        Value::Array(values) => values.iter_mut().for_each(shorten_data),
        Value::Object(fields) => fields.values_mut().for_each(shorten_data),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::describe;
    use crate::infra::client::providers::provider::RequestData;

    use serde_json::json;

    #[test]
    fn requests_are_shown_without_keys_nor_encoded_data() {
        let image = format!("data:image/png;base64,{}", "A".repeat(1000));
        let long_text = "word ".repeat(200);
        let body = json!({"model": "m", "messages": [{"image": image, "text": long_text}]});
        let mut request = RequestData::new("https://host.test/chat".into(), body);
        request.bearer_auth("SECRET".into());
        request.header("x-goog-api-key", "SECRET");
        let shown = describe(&request);
        assert!(
            shown.starts_with("POST https://host.test/chat\n"),
            "{shown}"
        );
        assert!(shown.contains("authorization: ***\nx-goog-api-key: ***"));
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains("\"model\": \"m\""), "{shown}");
        assert!(shown.contains("AAA... (1022 bytes)"), "{shown}");
        assert!(shown.contains(&long_text), "{shown}");
    }
}

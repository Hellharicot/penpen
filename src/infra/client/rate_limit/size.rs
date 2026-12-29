//! How much text a request has, to estimate its tokens.

use serde_json::Value;

/// An image, or other encoded data: its bytes say nothing of its tokens.
const ENCODED_SIZE: usize = 4000;
/// Longer texts without a space are encoded data.
const MAX_WORD_LENGTH: usize = 4000;

pub(super) fn text_size(value: &Value) -> usize {
    match value {
        Value::String(text) if is_encoded(text) => ENCODED_SIZE,
        Value::String(text) => text.len(),
        Value::Array(values) => values.iter().map(text_size).sum(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| name.len() + text_size(value))
            .sum(),
        _ => 1,
    }
}

fn is_encoded(text: &str) -> bool {
    (text.starts_with("data:") && text.contains(";base64,"))
        || (text.len() > MAX_WORD_LENGTH && !text.contains([' ', '\n']))
}

#[cfg(test)]
mod tests {
    use super::{ENCODED_SIZE, text_size};
    use serde_json::json;

    #[test]
    fn an_image_does_not_count_by_its_bytes() {
        let bare = "A".repeat(2_000_000);
        let url = format!("data:image/png;base64,{bare}");
        assert_eq!(text_size(&json!([bare, url])), 2 * ENCODED_SIZE);
        let code = "let a = 1;\n".repeat(10_000);
        assert_eq!(text_size(&json!({"text": code})), 4 + code.len());
    }
}

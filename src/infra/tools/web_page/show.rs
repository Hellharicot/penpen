//! The part of a page that was asked for.
use super::find::find_in_page;
use super::read::read_part;
use super::request::PageRequest;

use anyhow::Result;
use serde_json::Value;

/// `max_chars` is `tools.max_output_chars`, which `limit` cannot pass.
pub fn show_page(url: &str, text: &str, asked: &PageRequest, max_chars: usize) -> Result<Value> {
    if text.is_empty() {
        return Ok(serde_json::json!({
            "url": url,
            "content": "",
            "note": "The page has no text: it may be built by JavaScript",
        }));
    }
    let limit = asked.limit(max_chars);
    match &asked.find {
        Some(pattern) => find_in_page(url, text, asked, pattern, limit),
        None => Ok(read_part(url, text, asked, limit)),
    }
}

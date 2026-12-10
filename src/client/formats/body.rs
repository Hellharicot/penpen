//! Helpers to build request bodies and read replies, shared by the formats.
use crate::client::{Message, Model};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub fn parse_embeddings<T: DeserializeOwned>(reply: Value) -> Result<T> {
    serde_json::from_value(reply).context("Invalid embeddings data")
}

/// For the formats that only take images as inline data.
pub fn reject_network_images(messages: &[Message]) -> Result<()> {
    let urls: Vec<&str> = messages
        .iter()
        .flat_map(|v| v.content.image_urls())
        .filter(|v| split_data_url(v).is_none())
        .collect();
    if !urls.is_empty() {
        bail!("The model does not support network images: {urls:?}");
    }
    Ok(())
}

/// Splits `data:{mime type};base64,{data}`.
pub fn split_data_url(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("data:")?.split_once(";base64,")
}

/// The budget of `reasoning: {budget_tokens: n}`, for the Claude models.
pub fn thinking_budget(model: &Model) -> Option<u64> {
    model.reasoning()?.get("budget_tokens")?.as_u64()
}

pub fn set_some<T: Into<Value>>(object: &mut Value, key: &str, value: Option<T>) {
    if let Some(value) = value {
        object[key] = value.into();
    }
}

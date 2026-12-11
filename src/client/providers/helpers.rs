//! Helpers to build request bodies and read replies, shared by the formats.
use crate::client::{EmbeddingsData, Message, Model};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// For `#[serde(default, deserialize_with = "nullable")]`: vendors often send `null`
/// where they mean "none", which serde would otherwise reject for a list or a struct.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Cohere's `input_type`, also used by its models on Bedrock.
pub fn input_type(data: &EmbeddingsData) -> &'static str {
    match data.query {
        true => "search_query",
        false => "search_document",
    }
}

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

/// Extended thinking of the Claude models, wherever they are hosted.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Thinking {
    Enabled { budget_tokens: u64 },
}

/// From `reasoning: {budget_tokens: n}` in the model's config.
pub fn thinking(model: &Model) -> Option<Thinking> {
    let budget_tokens = model.reasoning()?.get("budget_tokens")?.as_u64()?;
    Some(Thinking::Enabled { budget_tokens })
}

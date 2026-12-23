//! Helpers to build request bodies and read replies, shared by the formats.
use crate::domain::client::Message;

use anyhow::{Result, bail};
use serde::{Deserialize, Deserializer};

/// For `#[serde(default, deserialize_with = "nullable")]`: vendors often send `null`
/// where they mean "none", which serde would otherwise reject for a list or a struct.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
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

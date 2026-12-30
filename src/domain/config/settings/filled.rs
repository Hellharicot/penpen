//! A setting that is there but empty is as if it were not, as TOML has no `null`.
use serde::de::value::StringDeserializer;
use serde::de::{Deserialize, Deserializer, IntoDeserializer};
use serde_json::Value;

/// For a text, or what is written as one.
pub fn filled<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let text = String::deserialize(deserializer)?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let text: StringDeserializer<D::Error> = text.into_deserializer();
    T::deserialize(text).map(Some)
}

/// For what can be a text, or anything else.
pub fn filled_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let is_filled = |v: &Value| v.as_str().is_none_or(|v| !v.trim().is_empty());
    Ok(Some(value).filter(is_filled))
}

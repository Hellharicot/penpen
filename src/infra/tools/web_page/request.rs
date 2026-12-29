//! What `web_fetch` is asked of a page.
use anyhow::{Result, bail};
use serde_json::Value;

/// Characters, when the call does not say: enough to tell whether it is the right page.
const DEFAULT_LIMIT: usize = 4000;
const DEFAULT_CONTEXT: usize = 2;
const MAX_CONTEXT: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    pub(super) offset: usize,
    /// From 1. It wins over `offset`.
    pub(super) line: Option<usize>,
    pub(super) lines: Option<usize>,
    pub(super) limit: Option<usize>,
    pub(super) find: Option<String>,
    pub(super) context: usize,
}

impl PageRequest {
    pub fn read(arguments: &Value) -> Result<Self> {
        let number = |name: &str| -> Result<Option<usize>> {
            let value = &arguments[name];
            let read = match value {
                Value::Null => return Ok(None),
                Value::String(text) if text.trim().is_empty() => return Ok(None),
                Value::String(text) => text.trim().parse().ok(),
                value => value.as_u64().and_then(|v| usize::try_from(v).ok()),
            };
            match read {
                Some(number) => Ok(Some(number)),
                None => bail!("`{name}` must be a whole number, and it is {value}"),
            }
        };
        let find = match &arguments["find"] {
            Value::Null => None,
            Value::String(text) => Some(text.clone()).filter(|v| !v.trim().is_empty()),
            value => bail!("`find` must be a text, and it is {value}"),
        };
        Ok(Self {
            offset: number("offset")?.unwrap_or(0),
            // Some models send all the parameters, with zeros.
            line: number("line")?.filter(|v| *v > 0),
            lines: number("lines")?.filter(|v| *v > 0),
            limit: number("limit")?.filter(|v| *v > 0),
            find,
            context: number("context")?
                .unwrap_or(DEFAULT_CONTEXT)
                .min(MAX_CONTEXT),
        })
    }

    /// `max` is the most that a tool gives.
    pub(super) fn limit(&self, max: usize) -> usize {
        self.limit.unwrap_or(DEFAULT_LIMIT).min(max).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::PageRequest;
    use serde_json::json;

    #[test]
    fn the_parameters_are_read_as_models_send_them() {
        let read = |arguments| PageRequest::read(&arguments).unwrap();
        let bare = read(json!({"url": "u"}));
        assert_eq!(bare.limit(12_000), 4000);
        assert_eq!(bare.limit(1000), 1000);
        let all = read(json!({
            "url": "u", "offset": 0, "line": 0, "lines": 0, "limit": "0", "find": "", "context": ""
        }));
        assert_eq!(all, bare);
        assert_eq!(read(json!({"limit": 90_000})).limit(12_000), 12_000);
        assert_eq!(read(json!({"line": "12"})).line, Some(12));
        assert!(PageRequest::read(&json!({"line": "twelve"})).is_err());
        assert!(PageRequest::read(&json!({"find": ["a"]})).is_err());
    }
}

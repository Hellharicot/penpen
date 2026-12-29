//! Turns an error response into a readable error.
use anyhow::{Result, bail};
use log::debug;
use serde_json::Value;

pub fn catch_error(data: &Value, status: u16) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    debug!("Invalid response, status: {status}, data: {data}");
    match describe_error(data) {
        // Those are worth another try, which the status tells.
        Some(description) if status >= 500 => bail!("{description} (status: {status})"),
        Some(description) => bail!("{description}"),
        None => bail!("Invalid response data: {data} (status: {status})"),
    }
}

/// What the body of an error says.
pub(super) fn error_text(body: &str) -> String {
    let described = serde_json::from_str(body).ok();
    let described = described.and_then(|data: Value| describe_error(&data));
    described.unwrap_or_else(|| match body.trim() {
        "" => "Too many requests".to_string(),
        text => text.chars().take(500).collect(),
    })
}

/// Covers the error shapes of all the supported providers.
fn describe_error(data: &Value) -> Option<String> {
    let error = &data["error"];
    if error.is_object() {
        let message = error["message"].as_str()?;
        if let Some(error_type) = error["type"].as_str() {
            return Some(format!("{message} (type: {error_type})"));
        }
        if let Some(code) = error["code"].as_str() {
            return Some(format!("{message} (code: {code})"));
        }
        return Some(match error["status"].as_str() {
            Some(status) => format!("{message} ({status})"),
            None => message.to_string(),
        });
    }

    let error = &data["errors"][0];
    if error.is_object() {
        let message = error["message"].as_str()?;
        let code = error["code"].as_u64()?;
        return Some(format!("{message} (status: {code})"));
    }

    if let (Some(detail), Some(status)) = (data["detail"].as_str(), data["status"].as_i64()) {
        return Some(format!("{detail} (status: {status})"));
    }
    // What is wrong with each field of the request.
    if let Some(problems) = data["detail"].as_array() {
        let problem = |v: &Value| {
            let path = v["loc"].as_array()?.iter().map(|v| match v {
                Value::String(name) => name.clone(),
                index => index.to_string(),
            });
            let path = path.collect::<Vec<_>>().join(".");
            Some(format!("{path}: {}", v["msg"].as_str()?))
        };
        let problems: Option<Vec<_>> = problems.iter().map(problem).collect();
        return Some(problems?.join("; "));
    }
    let message = data["error"].as_str().or_else(|| data["message"].as_str());
    message.map(|v| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::catch_error;

    use serde_json::json;

    #[test]
    fn every_known_error_shape_is_readable() {
        for (reply, expected) in [
            (
                json!({"error": {"type": "t", "code": "c", "message": "m"}}),
                "m (type: t)",
            ),
            (
                json!({"error": {"type": null, "code": "c", "message": "m"}}),
                "m (code: c)",
            ),
            (
                json!({"errors": [{"code": 7, "message": "m"}]}),
                "m (status: 7)",
            ),
            (
                json!({"error": {"code": 400, "status": "S", "message": "m"}}),
                "m (S)",
            ),
            (json!({"detail": "d", "status": 9}), "d (status: 9)"),
            (
                json!({"detail": [
                    {"loc": ["body", "messages", 0], "msg": "a", "type": "t"},
                    {"loc": ["body"], "msg": "b", "type": "t"},
                ]}),
                "body.messages.0: a; body: b",
            ),
            (json!({"error": "e"}), "e"),
            (json!({"message": "m"}), "m"),
            (json!({"error": {"message": "m"}}), "m"),
            (json!({}), "Invalid response data: {} (status: 400)"),
        ] {
            let err = catch_error(&reply, 400).unwrap_err();
            assert_eq!(err.to_string(), expected);
        }
        assert!(catch_error(&json!({"error": "e"}), 200).is_ok());
        let err = catch_error(&json!({"error": "e"}), 503).unwrap_err();
        assert_eq!(err.to_string(), "e (status: 503)");
    }
}

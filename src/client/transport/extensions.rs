//! Adds the user's `extensions` to a request body.
use anyhow::{Result, bail};
use serde_json::{Map, Value};

const RESERVED: [&str; 4] = ["model", "messages", "contents", "stream"];

/// Objects merge and lists append, so extensions can only add to what PenPen built.
/// `model` extensions take precedence over `provider` ones.
pub fn apply_extensions(
    body: &mut Value,
    provider: &Map<String, Value>,
    model: &Map<String, Value>,
) -> Result<()> {
    for (key, value) in merge(provider, model) {
        if RESERVED.contains(&key.as_str()) {
            bail!("Invalid extension `{key}`: PenPen controls this field");
        }
        add(&mut body[key.as_str()], value, &key)?;
    }
    Ok(())
}

/// The provider's settings with the model's on top. Objects merge, anything else is replaced.
pub fn merge(provider: &Map<String, Value>, model: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = provider.clone();
    for (key, value) in model {
        override_with(merged.entry(key.as_str()).or_insert(Value::Null), value);
    }
    merged
}

fn override_with(target: &mut Value, value: &Value) {
    match (target, value) {
        (Value::Object(target), Value::Object(value)) => {
            for (key, value) in value {
                override_with(target.entry(key.as_str()).or_insert(Value::Null), value);
            }
        }
        (target, value) => *target = value.clone(),
    }
}

fn add(target: &mut Value, value: Value, path: &str) -> Result<()> {
    match (target, value) {
        (target @ Value::Null, value) => *target = value,
        (Value::Object(target), Value::Object(value)) => {
            for (key, value) in value {
                let path = format!("{path}.{key}");
                add(target.entry(key).or_insert(Value::Null), value, &path)?;
            }
        }
        (Value::Array(target), Value::Array(value)) => target.extend(value),
        (target, value) if *target == value => {}
        _ => bail!("Invalid extension `{path}`: PenPen already sets this field"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::apply_extensions;

    use anyhow::Result;
    use serde_json::{Map, Value, json};

    fn apply(mut body: Value, provider: Value, model: Value) -> Result<Value> {
        let map = |v: Value| -> Map<String, Value> { serde_json::from_value(v).unwrap() };
        apply_extensions(&mut body, &map(provider), &map(model))?;
        Ok(body)
    }

    #[test]
    fn extensions_add_to_the_body() {
        let body = apply(
            json!({"tools": [{"mine": 1}], "generationConfig": {"topP": 1}}),
            json!({"tools": [{"google_search": {}}], "generationConfig": {"seed": 2}, "safe": true}),
            json!({}),
        );
        assert_eq!(
            body.unwrap(),
            json!({
                "tools": [{"mine": 1}, {"google_search": {}}],
                "generationConfig": {"topP": 1, "seed": 2},
                "safe": true,
            })
        );
    }

    #[test]
    fn model_extensions_take_precedence() {
        let body = apply(
            json!({}),
            json!({"a": {"x": 1, "y": 1}}),
            json!({"a": {"y": 2}}),
        );
        assert_eq!(body.unwrap(), json!({"a": {"x": 1, "y": 2}}));
    }

    #[test]
    fn extensions_cannot_replace_what_penpen_sends() {
        let err = apply(
            json!({"generationConfig": {"topP": 1}}),
            json!({"generationConfig": {"topP": 2}}),
            json!({}),
        );
        let err = err.unwrap_err().to_string();
        assert!(err.contains("`generationConfig.topP`"), "{err}");

        let err = apply(json!({}), json!({"messages": []}), json!({}));
        assert!(err.unwrap_err().to_string().contains("`messages`"));
    }
}

//! What the model asked, checked against what the tool was said to take.
use crate::domain::client::{FunctionDeclaration, JsonSchema};

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};

/// Models sometimes write a number or a list as text. What is empty is as if not given.
pub fn read_arguments(
    declaration: &FunctionDeclaration,
    arguments: &Value,
) -> Result<Map<String, Value>> {
    let properties = declaration.parameters.properties.as_ref();
    let properties = properties.ok_or_else(|| anyhow!("The tool takes nothing"))?;
    let mut read = Map::new();
    for (name, value) in arguments.as_object().into_iter().flatten() {
        let Some(schema) = properties.get(name) else {
            let names: Vec<_> = properties.keys().map(|v| v.as_str()).collect();
            bail!(
                "Unknown parameter `{name}`. There are: {}",
                names.join(", ")
            );
        };
        if let Some(value) = read_value(name, schema, value)? {
            read.insert(name.clone(), value);
        }
    }
    Ok(read)
}

fn read_value(name: &str, schema: &JsonSchema, value: &Value) -> Result<Option<Value>> {
    let text = value.as_str().map(|v| v.trim());
    if value.is_null() || text == Some("") {
        return Ok(None);
    }
    let kind = schema.type_value.as_deref().unwrap_or_default();
    let read = match kind {
        "integer" => {
            let number = text.map_or(value.as_i64(), |v| v.parse().ok());
            // `5.0` is an integer for some.
            let number = number.or(value
                .as_f64()
                .filter(|v| v.fract() == 0.0)
                .map(|v| v as i64));
            number.map(|v| json!(v))
        }
        "boolean" => text
            .map_or(value.as_bool(), |v| v.parse().ok())
            .map(|v| json!(v)),
        "array" => read_list(value),
        _ => text.map(|v| json!(v)),
    };
    let read = read.ok_or_else(|| anyhow!("`{name}` must be of type {kind}, not {value}"))?;
    if read.as_array().is_some_and(|v| v.is_empty()) {
        return Ok(None);
    }
    if let Some(allowed) = &schema.enum_value {
        let is_allowed = allowed.iter().any(|v| read == v.as_str());
        if !is_allowed {
            bail!("`{name}` must be one of {}, not {read}", allowed.join(", "));
        }
    }
    Ok(Some(read))
}

fn read_list(value: &Value) -> Option<Value> {
    let items: Vec<String> = match value {
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().map(|v| v.to_string()))
            .collect::<Option<_>>()?,
        Value::String(text) => match serde_json::from_str(text) {
            Ok(items) => items,
            Err(_) => text.split(',').map(|v| v.to_string()).collect(),
        },
        _ => return None,
    };
    let items = items.iter().map(|v| v.trim()).filter(|v| !v.is_empty());
    Some(items.collect())
}

/// A day, as all the providers want it.
pub fn check_dates(arguments: &Map<String, Value>) -> Result<()> {
    let mut dates = vec![];
    for name in ["start_date", "end_date"] {
        if let Some(date) = arguments.get(name).and_then(|v| v.as_str()) {
            let date: jiff::civil::Date = date
                .parse()
                .map_err(|_| anyhow!("`{name}` must be a day such as 2026-01-31, not {date}"))?;
            dates.push(date);
        }
    }
    if let [start, end] = dates[..]
        && start > end
    {
        bail!("`start_date` is after `end_date`");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check_dates, read_arguments};
    use crate::domain::client::FunctionDeclaration;

    use serde_json::{Value, json};

    fn read(arguments: Value) -> Result<Value, String> {
        let declaration = include_str!("../../../../assets/search/tavily.yaml");
        let declaration: FunctionDeclaration = serde_yaml_ng::from_str(declaration).unwrap();
        let arguments = read_arguments(&declaration, &arguments).map_err(|v| v.to_string())?;
        check_dates(&arguments).map_err(|v| v.to_string())?;
        Ok(Value::Object(arguments))
    }

    #[test]
    fn values_are_read_as_they_were_meant() {
        assert_eq!(
            read(json!({
                "query": " rust ", "max_results": "7", "passages": 2.0, "exact_match": "true",
                "include_domains": "docs.rs, crates.io", "exclude_domains": "[\"x.com\"]",
                "country": "", "language": null, "depth": "advanced",
            })),
            Ok(json!({
                "query": "rust", "max_results": 7, "passages": 2, "exact_match": true,
                "include_domains": ["docs.rs", "crates.io"], "exclude_domains": ["x.com"],
                "depth": "advanced",
            }))
        );
        assert_eq!(read(json!({"include_domains": []})), Ok(json!({})));
    }

    #[test]
    fn mistakes_are_explained_to_the_model() {
        let error = |arguments| read(arguments).unwrap_err();
        assert!(error(json!({"depth": "deepest"})).contains("ultra-fast, fast, basic, advanced"));
        assert!(error(json!({"sites": ["a"]})).contains("Unknown parameter `sites`"));
        assert!(error(json!({"max_results": "many"})).contains("type integer"));
        assert!(error(json!({"start_date": "last week"})).contains("2026-01-31"));
        let dates = json!({"start_date": "2026-02-01", "end_date": "2026-01-01"});
        assert!(error(dates).contains("after"));
    }
}

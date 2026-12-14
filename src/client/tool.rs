//! Tool declarations, calls and results, as exchanged with a model.
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionDeclaration {
    pub name: String,
    pub description: String,
    pub parameters: JsonSchema,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JsonSchema {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<IndexMap<String, JsonSchema>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<JsonSchema>>,
    #[serde(rename = "anyOf", skip_serializing_if = "Option::is_none")]
    pub any_of: Option<Vec<JsonSchema>>,
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
    pub enum_value: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<Vec<String>>,
}

impl JsonSchema {
    pub fn is_empty_properties(&self) -> bool {
        match &self.properties {
            Some(v) => v.is_empty(),
            None => true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
    pub id: Option<String>,
    #[serde(rename = "thoughtSignature", skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

impl ToolCall {
    pub fn dedup(calls: Vec<Self>) -> Vec<Self> {
        let mut new_calls = vec![];
        let mut seen_ids = HashSet::new();
        // Mistral streams calls without an id.
        let mut seen_no_id = HashSet::new();

        for call in calls.into_iter().rev() {
            if let Some(id) = &call.id {
                if !seen_ids.contains(id) {
                    seen_ids.insert(id.clone());
                    new_calls.push(call);
                }
            } else {
                let key = (call.name.clone(), call.arguments.to_string());
                if !seen_no_id.contains(&key) {
                    seen_no_id.insert(key);
                    new_calls.push(call);
                }
            }
        }

        new_calls.reverse();
        new_calls
    }

    pub fn new(name: String, arguments: Value, id: Option<String>) -> Self {
        Self {
            name,
            arguments,
            id,
            thought_signature: None,
        }
    }

    pub fn with_thought_signature(mut self, thought_signature: Option<String>) -> Self {
        self.thought_signature = thought_signature;
        self
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolResult {
    pub call: ToolCall,
    pub output: Value,
}

impl ToolResult {
    pub fn new(call: ToolCall, output: Value) -> Self {
        Self { call, output }
    }
}

#[cfg(test)]
mod tests {
    use super::ToolCall;

    use serde_json::{Value, json};

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    #[test]
    fn dedup_removes_duplicate_calls_without_id() {
        let calls = vec![
            ToolCall::new("run_oracle".into(), json!({"command": "ls"}), None),
            ToolCall::new("run_oracle".into(), json!({"command": "ls"}), None),
            ToolCall::new("run_oracle".into(), json!({"command": "pwd"}), None),
        ];
        let out = ToolCall::dedup(calls);
        assert_eq!(out.len(), 2, "got: {out:?}");
        assert_eq!(out[0].arguments, json!({"command": "ls"}));
        assert_eq!(out[1].arguments, json!({"command": "pwd"}));
        let with_id = vec![
            call("run_oracle", json!({"command": "ls"})),
            call("run_oracle", json!({"command": "ls"})),
        ];
        assert_eq!(ToolCall::dedup(with_id).len(), 1);
    }

    #[test]
    fn serde_round_trip_with_thought_signature() {
        let original = ToolCall::new(
            "load_toolkit".into(),
            json!({"name": "web"}),
            Some("id-1".into()),
        )
        .with_thought_signature(Some("sig-abc123==".into()));
        let json = serde_json::to_value(&original).unwrap();
        assert_eq!(json["thoughtSignature"], json!("sig-abc123=="));
        let back: ToolCall = serde_json::from_value(json).unwrap();
        assert_eq!(back.thought_signature.as_deref(), Some("sig-abc123=="));
    }

    #[test]
    fn serde_omits_thought_signature_when_none() {
        let original = ToolCall::new(
            "load_toolkit".into(),
            json!({"name": "web"}),
            Some("id-1".into()),
        );
        let json = serde_json::to_value(&original).unwrap();
        assert!(json.get("thoughtSignature").is_none(), "got: {json}");
        assert!(json.get("thought_signature").is_none(), "got: {json}");
        let back: ToolCall = serde_json::from_value(json).unwrap();
        assert_eq!(back.thought_signature, None);
    }

    #[test]
    fn yaml_round_trip_with_thought_signature() {
        let original = ToolCall::new(
            "load_toolkit".into(),
            json!({"name": "web"}),
            Some("id-1".into()),
        )
        .with_thought_signature(Some("sig-abc123==".into()));
        let yaml = serde_yaml_ng::to_string(&original).unwrap();
        assert!(
            yaml.contains("thoughtSignature: sig-abc123=="),
            "got: {yaml}"
        );
        let back: ToolCall = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back.thought_signature.as_deref(), Some("sig-abc123=="));
        assert_eq!(back.name, "load_toolkit");
        assert_eq!(back.id.as_deref(), Some("id-1"));
    }

    #[test]
    fn yaml_without_thought_signature_deserializes_to_none() {
        // Old session files persisted before the field existed must still load.
        let yaml = "name: load_toolkit\narguments:\n  name: web\nid: id-1\n";
        let back: ToolCall = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(back.thought_signature, None);
        // And the field must be omitted again when re-serialized.
        let out = serde_yaml_ng::to_string(&back).unwrap();
        assert!(!out.contains("thoughtSignature"), "got: {out}");
    }
}

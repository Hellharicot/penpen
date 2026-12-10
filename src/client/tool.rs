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
    #[serde(skip_serializing, default)]
    pub agent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

impl ToolCall {
    pub fn dedup(calls: Vec<Self>) -> Vec<Self> {
        let mut new_calls = vec![];
        let mut seen_ids = HashSet::new();
        // C62 : les calls sans id (streaming Mistral) sont dédupliqués par
        // clé (name, arguments) pour éviter les doublons `>> tool ...` x2.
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
        }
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
    fn c62_dedup_removes_duplicate_calls_without_id() {
        // Calls sans id (streaming Mistral) : doublon exact (name+args) supprimé.
        let calls = vec![
            ToolCall::new("run_oracle".into(), json!({"command": "ls"}), None),
            ToolCall::new("run_oracle".into(), json!({"command": "ls"}), None),
            ToolCall::new("run_oracle".into(), json!({"command": "pwd"}), None),
        ];
        let out = ToolCall::dedup(calls);
        assert_eq!(out.len(), 2, "got: {out:?}");
        assert_eq!(out[0].arguments, json!({"command": "ls"}));
        assert_eq!(out[1].arguments, json!({"command": "pwd"}));
        // Les calls avec id continuent d'être dédupliqués par id.
        let with_id = vec![
            call("run_oracle", json!({"command": "ls"})),
            call("run_oracle", json!({"command": "ls"})),
        ];
        assert_eq!(ToolCall::dedup(with_id).len(), 1);
    }
}

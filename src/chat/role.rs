//! What a request is built from: a system prompt and the settings of the model. An agent, once
//! loaded, is one; so is what a session or the base settings give.
use crate::base::ensure_parent_exists;
use crate::domain::client::{Message, MessageContent, MessageRole, Model};
use crate::domain::ui_port::say;
use crate::infra::sys::interpolate_variables;

use anyhow::{Context, Result};
use fancy_regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::path::Path;
use std::sync::LazyLock;

static RE_METADATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)-{3,}\s*(.*?)\s*-{3,}\s*(.*)").unwrap());

pub trait RoleLike {
    fn to_role(&self) -> Role;
    fn model(&self) -> &Model;
    fn temperature(&self) -> Option<f64>;
    fn top_p(&self) -> Option<f64>;
    fn use_tools(&self) -> Option<String>;
    fn set_model(&mut self, model: Model);
    fn set_temperature(&mut self, value: Option<f64>);
    fn set_top_p(&mut self, value: Option<f64>);
    fn set_use_tools(&mut self, value: Option<String>);
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Role {
    name: String,
    #[serde(default)]
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(
        rename(serialize = "model", deserialize = "model"),
        skip_serializing_if = "Option::is_none"
    )]
    model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    use_tools: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compress_threshold: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compress_keep_last: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compress_merge: Option<bool>,
    /// The agents it may call with `delegate`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    delegates: Vec<String>,

    #[serde(skip)]
    model: Model,
}

impl Role {
    /// From the text of an agent file: YAML front matter, then the system prompt.
    pub fn new(name: &str, content: &str) -> Self {
        let mut metadata = "";
        let mut prompt = content.trim();
        if let Ok(Some(caps)) = RE_METADATA.captures(content)
            && let (Some(metadata_value), Some(prompt_value)) = (caps.get(1), caps.get(2))
        {
            metadata = metadata_value.as_str().trim();
            prompt = prompt_value.as_str().trim();
        }
        let mut prompt = prompt.to_string();
        interpolate_variables(&mut prompt);
        let mut role = Self {
            name: name.to_string(),
            prompt,
            ..Default::default()
        };
        if !metadata.is_empty()
            && let Ok(value) = serde_yaml_ng::from_str::<Value>(metadata)
            && let Some(value) = value.as_object()
        {
            for (key, value) in value {
                let text = || value.as_str().map(|v| v.trim().to_string());
                match key.as_str() {
                    "description" => role.description = text(),
                    "model" => role.model_id = text(),
                    "temperature" => role.temperature = value.as_f64(),
                    "top_p" => role.top_p = value.as_f64(),
                    "reasoning" => role.reasoning = Some(value.clone()),
                    "tools" | "use_tools" => role.use_tools = list(value),
                    "compress_threshold" => {
                        role.compress_threshold =
                            value.as_u64().and_then(|v| usize::try_from(v).ok());
                    }
                    "compress_keep_last" => {
                        role.compress_keep_last =
                            value.as_u64().and_then(|v| usize::try_from(v).ok());
                    }
                    "compress_merge" => role.compress_merge = value.as_bool(),
                    "delegates" => {
                        let names = list(value).unwrap_or_default();
                        let names = names.split(',').map(|v| v.trim().to_string());
                        role.delegates = names.filter(|v| !v.is_empty()).collect();
                    }
                    _ => (),
                }
            }
        }
        role
    }

    pub fn export(&self) -> String {
        let mut metadata = vec![];
        if let Some(description) = &self.description {
            metadata.push(format!("description: {description}"));
        }
        if let Some(model) = self.model_id() {
            metadata.push(format!("model: {model}"));
        }
        if let Some(temperature) = self.temperature() {
            metadata.push(format!("temperature: {temperature}"));
        }
        if let Some(top_p) = self.top_p() {
            metadata.push(format!("top_p: {top_p}"));
        }
        if let Some(reasoning) = &self.reasoning {
            metadata.push(format!("reasoning: {reasoning}"));
        }
        if let Some(use_tools) = self.use_tools() {
            metadata.push(format!("tools: {use_tools}"));
        }
        if let Some(compress_threshold) = self.compress_threshold {
            metadata.push(format!("compress_threshold: {compress_threshold}"));
        }
        if let Some(compress_keep_last) = self.compress_keep_last {
            metadata.push(format!("compress_keep_last: {compress_keep_last}"));
        }
        if let Some(compress_merge) = self.compress_merge {
            metadata.push(format!("compress_merge: {compress_merge}"));
        }
        if !self.delegates.is_empty() {
            metadata.push(format!("delegates: [{}]", self.delegates.join(", ")));
        }
        if metadata.is_empty() {
            format!("{}\n", self.prompt)
        } else if self.prompt.is_empty() {
            format!("---\n{}\n---\n", metadata.join("\n"))
        } else {
            format!("---\n{}\n---\n\n{}\n", metadata.join("\n"), self.prompt)
        }
    }

    pub fn save(&mut self, name: &str, path: &Path, is_repl: bool) -> Result<()> {
        ensure_parent_exists(path)?;
        let content = self.export();
        std::fs::write(path, content).with_context(|| {
            format!("Failed to write agent {} to {}", self.name, path.display())
        })?;
        if is_repl {
            say!(Done, "Saved the agent to '{}'.", path.display());
        }
        if name != self.name {
            self.name = name.to_string();
        }
        Ok(())
    }

    pub fn sync<T: RoleLike>(&mut self, role_like: &T) {
        let model = role_like.model();
        let temperature = role_like.temperature();
        let top_p = role_like.top_p();
        let use_tools = role_like.use_tools();
        self.batch_set(model, temperature, top_p, use_tools);
    }

    pub fn batch_set(
        &mut self,
        model: &Model,
        temperature: Option<f64>,
        top_p: Option<f64>,
        use_tools: Option<String>,
    ) {
        self.set_model(model.clone());
        if temperature.is_some() {
            self.set_temperature(temperature);
        }
        if top_p.is_some() {
            self.set_top_p(top_p);
        }
        if use_tools.is_some() {
            self.set_use_tools(use_tools);
        }
    }

    /// Made from the base settings or a session, rather than loaded from an agent.
    pub fn is_derived(&self) -> bool {
        self.name.is_empty()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> &str {
        self.description.as_deref().unwrap_or_default()
    }

    pub fn model_id(&self) -> Option<&str> {
        self.model_id.as_deref()
    }

    /// The `reasoning` of the agent wins over the one set on its model.
    pub fn reasoning(&self) -> Option<&Value> {
        self.reasoning.as_ref()
    }

    pub fn delegates(&self) -> &[String] {
        &self.delegates
    }

    pub fn compress_threshold(&self) -> Option<usize> {
        self.compress_threshold
    }

    pub fn compress_keep_last(&self) -> Option<usize> {
        self.compress_keep_last
    }

    pub fn compress_merge(&self) -> Option<bool> {
        self.compress_merge
    }

    pub fn set_compress_threshold(&mut self, value: Option<usize>) {
        self.compress_threshold = value;
    }

    pub fn set_compress_keep_last(&mut self, value: Option<usize>) {
        self.compress_keep_last = value;
    }

    pub fn set_compress_merge(&mut self, value: Option<bool>) {
        self.compress_merge = value;
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn is_empty_prompt(&self) -> bool {
        self.prompt.is_empty()
    }

    /// What to send for `content`, on its own: the prompt of the role, then the message.
    pub fn build_messages(&self, content: MessageContent) -> Vec<Message> {
        let mut messages = vec![];
        if !self.is_empty_prompt() {
            let system = MessageContent::Text(self.prompt.clone());
            messages.push(Message::new(MessageRole::System, system));
        }
        messages.push(Message::new(MessageRole::User, content));
        messages
    }
}

/// `read, edit` or `[read, edit]`, as one comma-separated string.
fn list(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_string()),
        Value::Array(items) => {
            let items: Vec<_> = items.iter().filter_map(|v| v.as_str()).collect();
            Some(items.join(","))
        }
        _ => None,
    }
    .filter(|v| !v.is_empty())
}

impl RoleLike for Role {
    fn to_role(&self) -> Role {
        self.clone()
    }

    fn model(&self) -> &Model {
        &self.model
    }

    fn temperature(&self) -> Option<f64> {
        self.temperature
    }

    fn top_p(&self) -> Option<f64> {
        self.top_p
    }

    fn use_tools(&self) -> Option<String> {
        self.use_tools.clone()
    }

    fn set_model(&mut self, model: Model) {
        if !self.model().id().is_empty() {
            self.model_id = Some(model.id().to_string());
        }
        self.model = model;
    }

    fn set_temperature(&mut self, value: Option<f64>) {
        self.temperature = value;
    }

    fn set_top_p(&mut self, value: Option<f64>) {
        self.top_p = value;
    }

    fn set_use_tools(&mut self, value: Option<String>) {
        self.use_tools = value;
    }
}

#[cfg(test)]
mod tests {
    use super::Role;

    #[test]
    fn an_agent_file_gives_its_prompt_and_settings() {
        let text = "---\ndescription: Writes code\nmodel: mistral:devstral\ntools: [read, edit]\n\
                    delegates: reviewer, researcher\nreasoning: high\n---\n\n<role>\nCode.\n</role>\n";
        let agent = Role::new("coder", text);
        assert_eq!(agent.description(), "Writes code");
        assert_eq!(agent.model_id(), Some("mistral:devstral"));
        assert_eq!(agent.use_tools.as_deref(), Some("read,edit"));
        assert_eq!(agent.delegates(), ["reviewer", "researcher"]);
        assert_eq!(agent.reasoning(), Some(&serde_json::json!("high")));
        assert_eq!(agent.prompt(), "<role>\nCode.\n</role>");
        let again = Role::new("coder", &agent.export());
        assert_eq!(again.export(), agent.export());
        // Without front matter, it is only a system prompt.
        let plain = Role::new("short", "Answer in one sentence.");
        assert_eq!(plain.prompt(), "Answer in one sentence.");
        assert!(plain.delegates().is_empty() && plain.use_tools.is_none());

        let with_compress = Role::new(
            "coder",
            "---\ncompress_threshold: 0\ncompress_keep_last: 2\ncompress_merge: false\n---\nCode.\n",
        );
        assert_eq!(with_compress.compress_threshold(), Some(0));
        assert_eq!(with_compress.compress_keep_last(), Some(2));
        assert_eq!(with_compress.compress_merge(), Some(false));
        let re_parsed = Role::new("coder", &with_compress.export());
        assert_eq!(re_parsed.compress_threshold(), Some(0));
        assert_eq!(re_parsed.compress_keep_last(), Some(2));
        assert_eq!(re_parsed.compress_merge(), Some(false));
    }
}

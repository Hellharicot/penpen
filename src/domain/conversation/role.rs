//! What a request is built from: a system prompt and the settings of the model. An agent, once
//! loaded, is one; so is what a session or the base settings give.
use crate::base::toml::parse_toml;
use crate::domain::client::{Message, MessageContent, MessageRole, Model};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use toml_edit::{Array, DocumentMut, value};

/// Around the settings of an agent file.
const FENCE: &str = "+++";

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
    /// Parses the text of an agent file (TOML front matter between `+++`, then system prompt)
    /// without variable interpolation.
    pub fn parse(name: &str, content: &str) -> Self {
        Self::new_with(name, content, |_| {})
    }

    /// Parses the text of an agent file and applies `interpolate` to the prompt. The settings
    /// of an invalid front matter are left out: see [`Role::check`].
    pub fn new_with(name: &str, content: &str, interpolate: impl FnOnce(&mut String)) -> Self {
        let (metadata, prompt) = split_front_matter(content);
        let mut prompt = prompt.trim().to_string();
        interpolate(&mut prompt);
        let mut role = Self {
            name: name.to_string(),
            prompt,
            ..Default::default()
        };
        for (key, value) in &read_metadata(metadata).unwrap_or_default() {
            role.apply_metadata_field(key, value);
        }
        role
    }

    /// Why the settings of an agent file cannot be read, if so: without them, the agent would
    /// have another model, and none of its tools.
    pub fn check(content: &str) -> Result<()> {
        if content.trim_start().lines().next().map(str::trim_end) == Some("---") {
            bail!("Its settings must be in TOML, between two lines of `{FENCE}`");
        }
        let (metadata, _) = split_front_matter(content);
        read_metadata(metadata).map(|_| ())
    }

    fn apply_metadata_field(&mut self, key: &str, value: &Value) {
        let text = || {
            let text = value.as_str().map(|v| v.trim().to_string());
            text.filter(|v| !v.is_empty())
        };
        match key {
            "description" => self.description = text(),
            "model" => self.model_id = text(),
            "temperature" => self.temperature = value.as_f64(),
            "top_p" => self.top_p = value.as_f64(),
            "reasoning" if value.as_str() == Some("") => {}
            "reasoning" => self.reasoning = Some(value.clone()),
            "tools" | "use_tools" => self.use_tools = list(value),
            "compress_threshold" => {
                self.compress_threshold = value.as_u64().and_then(|v| usize::try_from(v).ok());
            }
            "compress_keep_last" => {
                self.compress_keep_last = value.as_u64().and_then(|v| usize::try_from(v).ok());
            }
            "compress_merge" => self.compress_merge = value.as_bool(),
            "delegates" => {
                let names = list(value).unwrap_or_default();
                let names = names.split(',').map(|v| v.trim().to_string());
                self.delegates = names.filter(|v| !v.is_empty()).collect();
            }
            _ => (),
        }
    }

    pub fn export(&self) -> String {
        let metadata = self.metadata();
        if metadata.is_empty() {
            format!("{}\n", self.prompt)
        } else if self.prompt.is_empty() {
            format!("{FENCE}\n{metadata}{FENCE}\n")
        } else {
            format!("{FENCE}\n{metadata}{FENCE}\n\n{}\n", self.prompt)
        }
    }

    fn metadata(&self) -> DocumentMut {
        let mut metadata = DocumentMut::new();
        if let Some(description) = &self.description {
            metadata["description"] = value(description);
        }
        if let Some(model) = self.model_id() {
            metadata["model"] = value(model);
        }
        if let Some(temperature) = self.temperature() {
            metadata["temperature"] = value(temperature);
        }
        if let Some(top_p) = self.top_p() {
            metadata["top_p"] = value(top_p);
        }
        let reasoning = self.reasoning.as_ref().and_then(without_nulls);
        let reasoning = reasoning.map(|v| v.serialize(toml_edit::ser::ValueSerializer::new()));
        if let Some(Ok(reasoning)) = reasoning {
            metadata["reasoning"] = value(reasoning);
        }
        if let Some(use_tools) = self.use_tools() {
            metadata["tools"] = value(names(use_tools.split(',')));
        }
        for (key, count) in [
            ("compress_threshold", self.compress_threshold),
            ("compress_keep_last", self.compress_keep_last),
        ] {
            if let Some(count) = count.and_then(|v| i64::try_from(v).ok()) {
                metadata[key] = value(count);
            }
        }
        if let Some(compress_merge) = self.compress_merge {
            metadata["compress_merge"] = value(compress_merge);
        }
        if !self.delegates.is_empty() {
            metadata["delegates"] = value(names(self.delegates.iter().map(String::as_str)));
        }
        metadata
    }

    pub fn set_name(&mut self, name: &str) {
        if name != self.name {
            self.name = name.to_string();
        }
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

/// What TOML can hold of a JSON value: a field that is `null` is left out.
fn without_nulls(value: &Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::Object(fields) => {
            let fields = fields.iter();
            let fields = fields.filter_map(|(k, v)| Some((k.clone(), without_nulls(v)?)));
            Some(Value::Object(fields.collect()))
        }
        Value::Array(items) => Some(items.iter().filter_map(without_nulls).collect()),
        value => Some(value.clone()),
    }
}

fn names<'a>(names: impl Iterator<Item = &'a str>) -> Array {
    names.map(str::trim).filter(|v| !v.is_empty()).collect()
}

/// What is between the two first lines of `+++`, and what follows. All is prompt without them.
fn split_front_matter(content: &str) -> (&str, &str) {
    let is_fence = |line: &str| line.trim_end() == FENCE;
    let text = content.trim_start();
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|v| is_fence(v)) else {
        return ("", content);
    };
    let start = first.len();
    let mut end = start;
    for line in lines {
        if is_fence(line) {
            return (&text[start..end], &text[end + line.len()..]);
        }
        end += line.len();
    }
    ("", content)
}

fn read_metadata(metadata: &str) -> Result<Map<String, Value>> {
    parse_toml(metadata).context("Invalid settings at the top of the agent")
}

/// `"read, edit"` or `["read", "edit"]`, as one comma-separated string.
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
        let text = r#"+++
description = "Writes: \"code\""
model = "mistral:devstral"
tools = ["read", "edit"]
delegates = "reviewer, researcher"
reasoning = { effort = "high" }
+++

<role>
Code.
+++
---
</role>
"#;
        Role::check(text).unwrap();
        let agent = Role::parse("coder", text);
        assert_eq!(agent.description(), "Writes: \"code\"");
        assert_eq!(agent.model_id(), Some("mistral:devstral"));
        assert_eq!(agent.use_tools.as_deref(), Some("read,edit"));
        assert_eq!(agent.delegates(), ["reviewer", "researcher"]);
        assert_eq!(
            agent.reasoning(),
            Some(&serde_json::json!({"effort": "high"}))
        );
        assert_eq!(agent.prompt(), "<role>\nCode.\n+++\n---\n</role>");
        let again = Role::parse("coder", &agent.export());
        assert_eq!(again.export(), agent.export());
        assert_eq!(again.description(), agent.description());
        assert_eq!(again.use_tools, agent.use_tools);
        assert_eq!(again.delegates(), agent.delegates());
        assert_eq!(again.reasoning(), agent.reasoning());
        assert_eq!(again.prompt(), agent.prompt());
        // Without front matter, it is only a system prompt.
        let plain = Role::parse("short", "Answer in one sentence.");
        assert_eq!(plain.prompt(), "Answer in one sentence.");
        assert!(plain.delegates().is_empty() && plain.use_tools.is_none());

        let with_compress = Role::parse(
            "coder",
            "+++\ncompress_threshold = 0\ncompress_keep_last = 2\ncompress_merge = false\n+++\nCode.\n",
        );
        assert_eq!(with_compress.compress_threshold(), Some(0));
        assert_eq!(with_compress.compress_keep_last(), Some(2));
        assert_eq!(with_compress.compress_merge(), Some(false));
        let re_parsed = Role::parse("coder", &with_compress.export());
        assert_eq!(re_parsed.compress_threshold(), Some(0));
        assert_eq!(re_parsed.compress_keep_last(), Some(2));
        assert_eq!(re_parsed.compress_merge(), Some(false));
    }

    #[test]
    fn settings_that_cannot_be_read_are_errors() {
        for text in [
            "+++\nmodel: a:b\n+++\nCode.",
            "+++\ntools = [read]\n+++\nCode.",
            "---\nmodel: a:b\n---\nCode.",
        ] {
            assert!(Role::check(text).is_err(), "{text}");
        }
        for text in ["Code.", "", "+++\n+++\nCode.", "Code.\n---\nmore\n---\n"] {
            Role::check(text).unwrap();
        }
        assert_eq!(Role::parse("a", "+++\n+++\nCode.").prompt(), "Code.");
    }

    #[test]
    fn a_null_in_the_reasoning_does_not_lose_the_rest() {
        let mut agent = Role::parse("a", "Code.");
        let reasoning = serde_json::json!({"effort": "high", "summary": null, "a": {"b": null}});
        agent.reasoning = Some(reasoning);
        let again = Role::parse("a", &agent.export());
        let expected = serde_json::json!({"effort": "high", "a": {}});
        assert_eq!(again.reasoning(), Some(&expected));
        agent.reasoning = Some(serde_json::Value::Null);
        assert_eq!(agent.export(), "Code.\n");
    }

    #[test]
    fn an_empty_setting_is_as_if_it_were_not_there() {
        let text =
            "+++\nmodel = \"\"\ndescription = \"\"\nreasoning = \"\"\ntools = \"\"\n+++\nCode.";
        assert_eq!(Role::parse("a", text).export(), "Code.\n");
    }
}

//! The `clients:` section of `config.yaml`. Plain data: `client` knows what each
//! provider type means.
use anyhow::{Result, anyhow, bail};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use std::env;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProviderEntry {
    #[serde(rename = "type")]
    pub kind: String,
    /// Distinguishes entries of the same type; defaults to the type.
    name: Option<String>,
    #[serde(default)]
    pub models: Vec<ModelData>,
    #[serde(default)]
    pub extra: NetworkOptions,
    /// Fields added to the body of chat requests.
    #[serde(default)]
    pub extensions: Map<String, Value>,
    /// Settings for the chat format. Each format accepts its own, and rejects the rest.
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Everything else: `api_key`, `api_base`, `region`...
    #[serde(flatten)]
    settings: Map<String, Value>,
}

impl ProviderEntry {
    #[cfg(test)]
    pub fn new(kind: &str, models: Vec<ModelData>) -> Self {
        Self {
            kind: kind.to_string(),
            models,
            ..Default::default()
        }
    }

    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.kind)
    }

    /// A setting of this entry, or its `{NAME}_{KEY}` environment variable, which wins.
    pub fn setting(&self, key: &str) -> Option<String> {
        env::var(format!("{}_{key}", self.name()).to_ascii_uppercase())
            .ok()
            .or_else(|| match self.settings.get(key)? {
                Value::String(value) => Some(value.clone()),
                Value::Null => None,
                value => Some(value.to_string()),
            })
    }

    pub fn required_setting(&self, key: &str) -> Result<String> {
        self.setting(key).ok_or_else(|| anyhow!("Miss '{key}'"))
    }

    /// `patch` could redirect requests and overwrite what PenPen builds.
    pub fn reject_patch(&self) -> Result<()> {
        let patched_model = self.models.iter().find(|v| v.has_patch());
        let location = match patched_model {
            Some(model) => format!("model '{}' of client '{}'", model.name, self.name()),
            None if self.settings.contains_key("patch") => format!("client '{}'", self.name()),
            None => return Ok(()),
        };
        bail!(
            "Invalid config: the field `patch` of {location} is no longer supported. \
             Move the fields under `body` to `extensions`, on the client or on a model. \
             For another URL, set `api_base`. Custom headers are no longer possible."
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NetworkOptions {
    pub proxy: Option<String>,
    pub connect_timeout: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelData {
    pub name: String,
    #[serde(default = "default_model_type", rename = "type")]
    pub model_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub real_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_price: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_price: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_price: Option<f64>,
    /// How the model should reason. Each wire format translates what it supports:
    /// Mistral takes an effort, Claude takes `{budget_tokens: n}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Value>,
    /// Fields added to the body of this model's requests.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extensions: Map<String, Value>,
    /// Settings for the chat format, over those of the client.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
    /// Legacy field, captured only to reject it.
    #[serde(default, rename = "patch", skip_serializing)]
    legacy_patch: Option<IgnoredAny>,

    // chat-only properties
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<isize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_max_tokens: bool,
    /// Sends the limit as `max_completion_tokens`, as newer OpenAI models require.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_max_completion_tokens: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_vision: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_function_calling: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_stream: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_system_message: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt_prefix: Option<String>,

    // embedding-only properties
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens_per_chunk: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_chunk_size: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_batch_size: Option<usize>,
}

impl ModelData {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            model_type: default_model_type(),
            ..Default::default()
        }
    }

    /// Takes from `other` what is not set here about the model itself: its limits, prices
    /// and abilities. Not how to talk to it.
    pub fn fill_facts(&mut self, other: &Self) {
        self.max_input_tokens = self.max_input_tokens.or(other.max_input_tokens);
        self.max_output_tokens = self.max_output_tokens.or(other.max_output_tokens);
        self.require_max_tokens |= other.require_max_tokens;
        self.input_price = self.input_price.or(other.input_price);
        self.output_price = self.output_price.or(other.output_price);
        self.cache_read_price = self.cache_read_price.or(other.cache_read_price);
        self.supports_vision |= other.supports_vision;
        self.supports_function_calling |= other.supports_function_calling;
        self.max_tokens_per_chunk = self.max_tokens_per_chunk.or(other.max_tokens_per_chunk);
        self.default_chunk_size = self.default_chunk_size.or(other.default_chunk_size);
        self.max_batch_size = self.max_batch_size.or(other.max_batch_size);
    }

    /// The same, over what is set here.
    pub fn copy_facts(&mut self, other: &Self) {
        let mut facts = other.clone();
        facts.fill_facts(self);
        *self = Self {
            name: std::mem::take(&mut self.name),
            real_name: self.real_name.take(),
            reasoning: self.reasoning.take(),
            extensions: std::mem::take(&mut self.extensions),
            params: std::mem::take(&mut self.params),
            use_max_completion_tokens: self.use_max_completion_tokens,
            no_stream: self.no_stream,
            no_system_message: self.no_system_message,
            system_prompt_prefix: self.system_prompt_prefix.take(),
            ..facts
        };
    }

    pub fn has_patch(&self) -> bool {
        self.legacy_patch.is_some()
    }
}

fn default_model_type() -> String {
    "chat".into()
}

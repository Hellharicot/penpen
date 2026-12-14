//! A client of an LLM provider, from `clients.yaml`. Plain data: `client` knows what each
//! provider type means.
use crate::utils::normalize_env_name;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use std::env;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProviderEntry {
    #[serde(rename = "type")]
    pub kind: String,
    /// Distinguishes entries of the same type; defaults to the type.
    pub name: Option<String>,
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
    /// Everything else: `api_base`, `endpoint`...
    #[serde(flatten)]
    pub settings: Map<String, Value>,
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

    /// With nothing but its provider.
    pub fn named(kind: &str) -> Self {
        Self {
            kind: kind.to_string(),
            ..Default::default()
        }
    }

    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.kind)
    }

    /// The environment variable of a setting: `AZURE_OPENAI_API_KEY` for `azure-openai`.
    pub fn env_name(&self, key: &str) -> String {
        normalize_env_name(&format!("{}_{key}", self.name()))
    }

    /// A setting of this entry, or its environment variable, which wins.
    pub fn setting(&self, key: &str) -> Option<String> {
        env::var(self.env_name(key))
            .ok()
            .or_else(|| match self.settings.get(key)? {
                Value::String(value) => Some(value.clone()),
                Value::Null => None,
                value => Some(value.to_string()),
            })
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
    /// Whether `max_input_tokens` is for the input and the output together, as some
    /// providers only have one limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shares_context: bool,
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
    /// Used unless a role, a session or an agent sets its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,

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
        if self.model_type.is_empty() {
            self.model_type = other.model_type.clone();
        }
        // Both limits from the same place: an output limit found elsewhere would be wrong
        // for a context that is shared.
        if self.max_input_tokens.is_none() {
            self.max_input_tokens = other.max_input_tokens;
            self.shares_context = other.shares_context;
            self.max_output_tokens = self.max_output_tokens.or(other.max_output_tokens);
        } else if !self.shares_context {
            self.max_output_tokens = self.max_output_tokens.or(other.max_output_tokens);
        }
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
            temperature: self.temperature,
            top_p: self.top_p,
            use_max_completion_tokens: self.use_max_completion_tokens,
            no_stream: self.no_stream,
            no_system_message: self.no_system_message,
            system_prompt_prefix: self.system_prompt_prefix.take(),
            ..facts
        };
    }
}

fn default_model_type() -> String {
    "chat".into()
}

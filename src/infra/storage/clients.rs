//! `clients.toml`: the providers PenPen uses. A model in the `models` of a client is active.
use crate::base::toml::parse_toml;
use crate::domain::config::providers::{ModelData, NetworkOptions, ProviderEntry};
use crate::domain::config::settings::{filled, filled_value};

use anyhow::Result;
use indexmap::IndexMap;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use std::env;

/// A setting of a provider entry, or its environment variable, which wins.
pub fn provider_setting(entry: &ProviderEntry, key: &str) -> Option<String> {
    env::var(entry.env_name(key))
        .ok()
        .or_else(|| entry.setting_value(key))
}

#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct ClientsFile {
    clients: IndexMap<String, LlmClient>,
}

#[derive(Debug, Default)]
struct LlmClient {
    /// The provider, when the name of the client is not one.
    kind: Option<String>,
    endpoint: Option<String>,
    api_base: Option<String>,
    organization_id: Option<String>,
    proxy: Option<String>,
    connect_timeout: Option<u64>,
    read_timeout: Option<u64>,
    extensions: Map<String, Value>,
    params: Map<String, Value>,
    /// The active ones.
    models: Vec<String>,
    /// Any other table of the client, by the name of its model. Those of a model that is not
    /// active wait until it is.
    settings: IndexMap<String, ModelOptions>,
}

impl<'de> Deserialize<'de> for LlmClient {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(LlmClientVisitor)
    }
}

struct LlmClientVisitor;

impl<'de> Visitor<'de> for LlmClientVisitor {
    type Value = LlmClient;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a client, such as `[mistral]`")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut client = LlmClient::default();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "type" => client.kind = next_text(&mut map)?,
                "endpoint" => client.endpoint = next_text(&mut map)?,
                "api_base" => client.api_base = next_text(&mut map)?,
                "organization_id" => client.organization_id = next_text(&mut map)?,
                "proxy" => client.proxy = next_text(&mut map)?,
                "connect_timeout" => client.connect_timeout = map.next_value()?,
                "read_timeout" => client.read_timeout = map.next_value()?,
                "extensions" => client.extensions = map.next_value()?,
                "params" => client.params = map.next_value()?,
                "models" => client.models = map.next_value()?,
                _ => {
                    let options = map.next_value()?;
                    client.settings.insert(key, options);
                }
            }
        }
        Ok(client)
    }
}

/// `None` when it is empty.
fn next_text<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<String>, A::Error> {
    let text = map.next_value::<String>()?;
    Ok(Some(text).filter(|v| !v.trim().is_empty()))
}

/// The settings of a model, also in the bundled `models.toml`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent TOML/serde model capability flags"
)]
#[derive(Debug, Default, Deserialize)]
#[serde(
    default,
    deny_unknown_fields,
    expecting = "a setting of the client, or a table with the settings of a model"
)]
pub struct ModelOptions {
    #[serde(deserialize_with = "filled")]
    real_name: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    #[serde(deserialize_with = "filled_value")]
    reasoning: Option<Value>,
    price: Price,
    tokens_per_minute: Option<u64>,
    extensions: Map<String, Value>,
    params: Map<String, Value>,
    /// Of the input and the output together. Instead of `max_input_tokens`.
    max_context_tokens: Option<usize>,
    max_input_tokens: Option<usize>,
    max_output_tokens: Option<isize>,
    require_max_tokens: bool,
    supports_vision: bool,
    supports_reasoning: bool,
    supports_function_calling: bool,
    no_stream: bool,
    no_system_message: bool,
    #[serde(deserialize_with = "filled")]
    system_prompt_prefix: Option<String>,
}

/// In dollars per million tokens.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Price {
    input: Option<f64>,
    cached: Option<f64>,
    output: Option<f64>,
}

impl ClientsFile {
    pub fn parse(content: &str) -> Result<Self> {
        parse_toml(content)
    }

    pub fn entries(self) -> Vec<ProviderEntry> {
        let clients = self.clients.into_iter();
        clients
            .map(|(name, client)| client.into_entry(name))
            .collect()
    }
}

impl LlmClient {
    fn into_entry(mut self, name: String) -> ProviderEntry {
        let settings = [
            ("endpoint", self.endpoint),
            ("api_base", self.api_base),
            ("organization_id", self.organization_id),
        ];
        let settings = settings
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_string(), value?.into())));
        let models = self.models.into_iter().map(|name| {
            let options = self.settings.shift_remove(&name).unwrap_or_default();
            options.into_model(name)
        });
        ProviderEntry {
            kind: self.kind.unwrap_or_else(|| name.clone()),
            name: Some(name),
            models: models.collect(),
            extra: NetworkOptions {
                proxy: self.proxy,
                connect_timeout: self.connect_timeout,
                read_timeout: self.read_timeout,
            },
            extensions: self.extensions,
            params: self.params,
            settings: settings.collect(),
        }
    }
}

impl ModelOptions {
    pub fn into_model(self, name: String) -> ModelData {
        ModelData {
            name,
            // Completed from what is known of the model, when unset.
            real_name: self.real_name,
            max_input_tokens: self.max_input_tokens.or(self.max_context_tokens),
            shares_context: self.max_input_tokens.is_none() && self.max_context_tokens.is_some(),
            tokens_per_minute: self.tokens_per_minute,
            input_price: self.price.input,
            output_price: self.price.output,
            cache_read_price: self.price.cached,
            reasoning: self.reasoning,
            extensions: self.extensions,
            params: self.params,
            temperature: self.temperature,
            top_p: self.top_p,
            max_output_tokens: self.max_output_tokens,
            require_max_tokens: self.require_max_tokens,
            supports_vision: self.supports_vision,
            supports_function_calling: self.supports_function_calling,
            supports_reasoning: self.supports_reasoning,
            no_stream: self.no_stream,
            no_system_message: self.no_system_message,
            system_prompt_prefix: self.system_prompt_prefix,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ClientsFile;

    use serde_json::json;

    #[test]
    fn clients_become_provider_entries() {
        let file = ClientsFile::parse(
            r#"
[mistral]
endpoint = "eu"
models = ["small", "large", "v3.2"]

[mistral.large]
reasoning = "low"
temperature = 1.0
price = { input = 0.77, cached = 0.077, output = 2.31 }

[mistral."v3.2"]
max_context_tokens = 100

[mistral.retired]
reasoning = "high"

[ollama]
type = "openai"
api_base = "http://localhost:11434/v1"
proxy = "socks5://host"
extensions = { keep = 1 }

[groq]
"#,
        );
        let entries = file.unwrap().entries();
        let names: Vec<_> = entries
            .iter()
            .map(|v| (v.name(), v.kind.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("mistral", "mistral"),
                ("ollama", "openai"),
                ("groq", "groq"),
            ]
        );
        assert_eq!(
            super::provider_setting(&entries[0], "endpoint").as_deref(),
            Some("eu")
        );
        // In the order of the list, and only those of the list.
        assert_eq!(
            json!(entries[0].models),
            json!([
                {"name": "small"},
                {
                    "name": "large", "input_price": 0.77, "output_price": 2.31,
                    "cache_read_price": 0.077, "reasoning": "low", "temperature": 1.0,
                },
                {"name": "v3.2", "max_input_tokens": 100, "shares_context": true},
            ])
        );
        assert_eq!(entries[1].extra.proxy.as_deref(), Some("socks5://host"));
        assert_eq!(entries[1].extensions["keep"], 1);
        assert!(entries[2].models.is_empty());
    }

    #[test]
    fn mistakes_are_errors_that_say_where() {
        for (content, expected) in [
            ("[mistral]\nendpont = \"eu\"\n", "endpont"),
            ("[mistral]\napi_key = \"x\"\n", "api_key"),
            ("[a.m]\nprize = 1\n", "prize"),
            ("[a]\nmodels = \"m\"\n", "models"),
            ("[a.llama3.2-vision]\nno_stream = true\n", "needs quotes"),
        ] {
            let error = format!("{:#}", ClientsFile::parse(content).unwrap_err());
            assert!(
                error.contains(expected) && error.contains("line"),
                "{error}"
            );
        }
        for empty in ["", "# nothing yet\n", "[mistral]\n"] {
            ClientsFile::parse(empty).unwrap();
        }
    }
}

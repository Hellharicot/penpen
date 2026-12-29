//! `clients.yaml`: the services PenPen uses. A model listed there is active.
use crate::domain::config::providers::{ModelData, NetworkOptions, ProviderEntry};
use crate::domain::config::settings::SearchSettings;

use anyhow::{Context, Result, anyhow};
use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use std::env;
use std::fs::read_to_string;
use std::path::Path;

/// A setting of a provider entry, or its environment variable, which wins.
pub fn provider_setting(entry: &ProviderEntry, key: &str) -> Option<String> {
    env::var(entry.env_name(key))
        .ok()
        .or_else(|| entry.setting_value(key))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientsFile {
    #[serde(deserialize_with = "nullable")]
    llm: IndexMap<String, Option<LlmClient>>,
    #[serde(deserialize_with = "nullable")]
    pub search: SearchSettings,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct LlmClient {
    /// The provider, when the name of the client is not one.
    #[serde(rename = "type")]
    kind: Option<String>,
    endpoint: Option<String>,
    api_base: Option<String>,
    organization_id: Option<String>,
    proxy: Option<String>,
    connect_timeout: Option<u64>,
    read_timeout: Option<u64>,
    extensions: Map<String, Value>,
    params: Map<String, Value>,
    models: Option<IndexMap<String, Option<ModelOptions>>>,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent YAML/serde model capability flags"
)]
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ModelOptions {
    real_name: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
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

/// Errors say on which line they are.
pub fn parse_yaml<T: DeserializeOwned>(content: &str) -> Result<T> {
    serde_yaml_ng::from_str(content).map_err(|err| {
        // The parser does not tell for the keys at the root.
        let message = err.to_string();
        let name = match message.contains(" at line ") {
            false => message.split('`').nth(1),
            true => None,
        };
        let is_it = |line: &str| {
            let rest = name.and_then(|v| line.strip_prefix(v));
            rest.is_some_and(|v| v.starts_with(':'))
        };
        match content.lines().position(is_it) {
            Some(line) => anyhow!("{message} at line {}", line + 1),
            None => anyhow!(message),
        }
    })
}

/// For a key with nothing after it, such as a group whose settings are all commented.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

impl ClientsFile {
    /// Empty when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let error = || format!("Failed to load '{}'", path.display());
        let content = read_to_string(path).with_context(error)?;
        Self::parse(&content).with_context(error)
    }

    pub fn parse(content: &str) -> Result<Self> {
        if content
            .lines()
            .all(|v| v.trim().is_empty() || v.trim_start().starts_with('#'))
        {
            return Ok(Self::default());
        }
        parse_yaml(content)
    }

    pub fn entries(self) -> (Vec<ProviderEntry>, SearchSettings) {
        let clients = self.llm.into_iter();
        let entries = clients.map(|(name, client)| client.unwrap_or_default().into_entry(name));
        (entries.collect(), self.search)
    }
}

impl LlmClient {
    fn into_entry(self, name: String) -> ProviderEntry {
        let settings = [
            ("endpoint", self.endpoint),
            ("api_base", self.api_base),
            ("organization_id", self.organization_id),
        ];
        let settings = settings
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_string(), value?.into())));
        let models = self.models.unwrap_or_default().into_iter();
        ProviderEntry {
            kind: self.kind.unwrap_or_else(|| name.clone()),
            name: Some(name),
            models: models
                .map(|(name, options)| options.unwrap_or_default().into_model(name))
                .collect(),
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
    fn into_model(self, name: String) -> ModelData {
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
            "
llm:
  mistral:
    endpoint: eu
    models:
      large:
        reasoning: low
        temperature: 1.0
        price: { input: 0.77, cached: 0.077, output: 2.31 }
      small:
  ollama:
    type: openai
    api_base: http://localhost:11434/v1
    proxy: socks5://host
    extensions: { keep: 1 }
  groq:
",
        );
        let (entries, _) = file.unwrap().entries();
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
        assert_eq!(
            json!(entries[0].models),
            json!([
                {
                    "name": "large", "input_price": 0.77, "output_price": 2.31,
                    "cache_read_price": 0.077, "reasoning": "low", "temperature": 1.0,
                },
                {"name": "small"},
            ])
        );
        assert_eq!(entries[1].extra.proxy.as_deref(), Some("socks5://host"));
        assert_eq!(entries[1].extensions["keep"], 1);
        assert!(entries[2].models.is_empty());
    }

    #[test]
    fn mistakes_are_errors_that_say_where() {
        for (content, expected) in [
            ("llm:\n  mistral:\n    modles:\n", "modles"),
            ("llm:\n  mistral:\n    api_key: x\n", "api_key"),
            ("llm:\n  a:\n    models:\n      m: { prize: 1 }\n", "prize"),
            ("search:\n  use: nope\n", "nope"),
        ] {
            let error = format!("{:#}", ClientsFile::parse(content).unwrap_err());
            assert!(
                error.contains(expected) && error.contains("line"),
                "{error}"
            );
        }
        for empty in ["", "# nothing yet\n", "llm:\n  mistral:\n"] {
            ClientsFile::parse(empty).unwrap();
        }
    }
}

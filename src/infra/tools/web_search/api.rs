//! The contract each search provider implements, and what they share to read results.
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::{SearchClient, SearchSettings};

use anyhow::{Result, anyhow};
use serde::Serialize;
use serde_json::{Map, Value};

use std::env;

#[cfg(test)]
pub(super) const TEST_KEY: &str = "test-key";

/// What is specific to a provider. All take a JSON body and a bearer key.
pub(super) struct Api {
    pub name: &'static str,
    pub key_variable: &'static str,
    /// The default one first.
    pub endpoints: &'static [(&'static str, &'static str)],
    pub path: &'static str,
    /// What the model is told of the tool, as TOML.
    pub declaration: &'static str,
    /// Adapts it to the settings.
    pub describe: fn(&SearchSettings, &mut FunctionDeclaration),
    /// The parameters of the tool, and their names in the API. `complete` does the others.
    pub fields: &'static [(&'static str, &'static str)],
    pub complete: fn(&SearchSettings, &mut Request) -> Result<()>,
    pub read: fn(&Value) -> Found,
}

impl Api {
    pub(super) fn key(&self) -> Option<String> {
        let key = env::var(self.key_variable).ok();
        // Tests never search for real, with the keys of whoever runs them.
        #[cfg(test)]
        let key = key.filter(|v| v == TEST_KEY);
        key.filter(|v| !v.trim().is_empty())
    }

    pub(super) fn declaration(&self, settings: &SearchSettings) -> FunctionDeclaration {
        let mut declaration = parse_declaration(self.declaration);
        (self.describe)(settings, &mut declaration);
        declaration
    }

    pub(super) fn api_base(&self, client: &SearchClient) -> Result<String> {
        if let Some(api_base) = &client.api_base {
            return Ok(api_base.trim_end_matches('/').to_string());
        }
        let Some(name) = &client.endpoint else {
            return Ok(self.endpoints[0].1.to_string());
        };
        let endpoint = self.endpoints.iter().find(|v| v.0 == name);
        let endpoint = endpoint.ok_or_else(|| {
            let names: Vec<_> = self.endpoints.iter().map(|v| v.0).collect();
            let names = names.join("`, `");
            anyhow!("{} has no endpoint '{name}': use `{names}`", self.name)
        })?;
        Ok(endpoint.1.to_string())
    }
}

/// What is sent, as it is put together.
pub(super) struct Request {
    arguments: Map<String, Value>,
    fields: &'static [(&'static str, &'static str)],
    pub(super) body: Map<String, Value>,
    /// For the model to know what was not done as it asked.
    pub(super) notes: Vec<String>,
}

impl Request {
    pub(super) fn new(api: &Api, arguments: Map<String, Value>) -> Self {
        let fields = api.fields.iter();
        let body = fields
            .filter_map(|(name, field)| Some((field.to_string(), arguments.get(*name)?.clone())));
        Self {
            body: body.collect(),
            arguments,
            fields: api.fields,
            notes: vec![],
        }
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.arguments.contains_key(name)
    }

    pub(super) fn is_on(&self, name: &str) -> bool {
        self.arguments.get(name) == Some(&Value::Bool(true))
    }

    pub(super) fn list(&self, name: &str) -> Vec<String> {
        let list = self.arguments.get(name).and_then(|v| v.as_array());
        let items = list.into_iter().flatten().filter_map(|v| v.as_str());
        items.map(|v| v.to_string()).collect()
    }

    pub(super) fn text(&self, name: &str) -> Option<&str> {
        self.arguments.get(name)?.as_str()
    }

    /// `field` is a name of the API.
    pub(super) fn set(&mut self, field: &str, value: Value) {
        self.body.insert(field.to_string(), value);
    }

    /// `name` is a name of the tool.
    pub(super) fn ignore(&mut self, name: &str, why: &str) {
        if self.arguments.remove(name).is_none() {
            return;
        }
        if let Some((_, field)) = self.fields.iter().find(|v| v.0 == name) {
            self.body.remove(*field);
        }
        self.notes.push(format!("`{name}` was ignored: {why}"));
    }
}

pub(super) struct Found {
    /// Written by the provider, when it was asked.
    pub answer: Option<String>,
    pub results: Vec<SearchResult>,
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct SearchResult {
    pub(super) title: String,
    pub(super) url: String,
    pub(super) content: String,
    /// When the page was published, if the provider tells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) date: Option<String>,
}

pub(super) fn parse_declaration(declaration: &str) -> FunctionDeclaration {
    FunctionDeclaration::parse(declaration).expect("a valid declaration")
}

pub(super) fn read_results(
    list: &Value,
    title: &str,
    date: &str,
    content: impl Fn(&Value) -> Option<String>,
) -> Vec<SearchResult> {
    let items = list.as_array().into_iter().flatten();
    let results = items.filter_map(|v| {
        Some(SearchResult {
            title: v[title].as_str().unwrap_or_default().to_string(),
            url: v["url"].as_str()?.to_string(),
            content: content(v).unwrap_or_default(),
            date: v[date].as_str().map(|v| v.to_string()),
        })
    });
    results.collect()
}

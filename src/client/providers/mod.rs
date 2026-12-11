//! The providers PenPen can talk to. The files here are what every provider shares;
//! each folder is one provider.

mod anthropic;
mod api_key;
mod aws;
mod cohere;
mod google;
mod mistral;
mod openai;

pub mod helpers;
pub mod openai_dialect;
pub mod provider;
pub mod setup;
pub mod stream_writer;
pub mod wire_format;

use self::api_key::{
    API_KEY_PROVIDERS, OPENAI_COMPATIBLE, OPENAI_COMPATIBLE_HOSTS, compatible_host,
};
use self::aws::Bedrock;
use self::google::VertexAi;
use self::provider::Provider;

pub use self::api_key::OPENAI_COMPATIBLE as OPENAI_COMPATIBLE_KIND;

#[cfg(test)]
pub use self::google::cache_token;

fn all_providers() -> impl Iterator<Item = &'static dyn Provider> {
    let api_key = API_KEY_PROVIDERS.iter().map(|v| v as &dyn Provider);
    let others: [&dyn Provider; 2] = [&VertexAi, &Bedrock];
    api_key.chain(others)
}

/// The provider of a `clients:` entry, from its `type`.
pub fn find_provider(kind: &str) -> Option<&'static dyn Provider> {
    let kind = match compatible_host(kind) {
        Some(_) => OPENAI_COMPATIBLE,
        None => kind,
    };
    all_providers().find(|v| v.kind() == kind)
}

/// What the first-run setup can offer.
pub fn list_client_types() -> Vec<&'static str> {
    let kinds = all_providers().map(|v| v.kind());
    let hosts = OPENAI_COMPATIBLE_HOSTS.iter().map(|(name, _)| *name);
    kinds.chain(hosts).collect()
}

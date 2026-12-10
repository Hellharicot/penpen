//! Finds a provider from the `type` of a `clients:` entry.
use super::api_key::{
    API_KEY_PROVIDERS, OPENAI_COMPATIBLE, OPENAI_COMPATIBLE_HOSTS, compatible_host,
};
use super::bedrock::Bedrock;
use super::provider::Provider;
use super::vertexai::VertexAi;

fn all_providers() -> impl Iterator<Item = &'static dyn Provider> {
    let api_key = API_KEY_PROVIDERS.iter().map(|v| v as &dyn Provider);
    let others: [&dyn Provider; 2] = [&VertexAi, &Bedrock];
    api_key.chain(others)
}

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

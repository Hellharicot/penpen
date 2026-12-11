//! The providers PenPen can talk to. The files here are what every provider shares;
//! each folder is one provider.

mod anthropic;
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

use self::provider::Provider;

pub use self::openai::{
    COMPATIBLE_HOSTS as OPENAI_COMPATIBLE_HOSTS, COMPATIBLE_KIND as OPENAI_COMPATIBLE_KIND,
    known_host as compatible_host,
};

#[cfg(test)]
pub use self::google::cache_token;

/// Every provider, in the order the first-run setup offers them.
static PROVIDERS: &[&dyn Provider] = &[
    &openai::OPENAI,
    &openai::OPENAI_COMPATIBLE,
    &google::GEMINI,
    &anthropic::CLAUDE,
    &cohere::COHERE,
    &openai::AZURE_OPENAI,
    &mistral::MISTRAL,
    &google::VertexAi,
    &aws::Bedrock,
];

/// The provider of a `clients:` entry, from its `type`. The name of a known
/// OpenAI-compatible server works as a `type` too.
pub fn find_provider(kind: &str) -> Option<&'static dyn Provider> {
    let kind = match compatible_host(kind) {
        Some(_) => OPENAI_COMPATIBLE_KIND,
        None => kind,
    };
    PROVIDERS.iter().copied().find(|v| v.kind() == kind)
}

/// What the first-run setup can offer.
pub fn list_client_types() -> Vec<&'static str> {
    let kinds = PROVIDERS.iter().map(|v| v.kind());
    let hosts = OPENAI_COMPATIBLE_HOSTS.iter().map(|(name, _)| *name);
    kinds.chain(hosts).collect()
}

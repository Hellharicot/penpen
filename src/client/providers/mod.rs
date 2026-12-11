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

pub use self::openai::{COMPATIBLE_KIND as OPENAI_COMPATIBLE_KIND, known_host as compatible_host};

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

/// The provider of a `clients:` entry, from its `type` or one of its aliases.
pub fn find_provider(kind: &str) -> Option<&'static dyn Provider> {
    let mut providers = PROVIDERS.iter().copied();
    providers.find(|v| v.kind() == kind || v.aliases().contains(&kind))
}

/// What the first-run setup can offer: every `type`, then every alias.
pub fn list_client_types() -> Vec<&'static str> {
    let kinds = PROVIDERS.iter().map(|v| v.kind());
    let aliases = PROVIDERS.iter().flat_map(|v| v.aliases());
    kinds.chain(aliases).collect()
}

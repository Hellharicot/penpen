//! The providers PenPen can talk to. The files here are what every provider shares;
//! each folder is one provider.
//!
//! Adding a provider:
//! 1. Create its folder with a `mod.rs` declaring it: usually an `ApiKeyProvider`
//!    (URL, auth header, paths), or an implementation of `Provider` for any other
//!    kind of auth. Add it to `PROVIDERS` below.
//! 2. If it speaks a protocol PenPen does not know yet, add a `chat.rs` with a
//!    `WireFormat` (see `wire_format.rs`).
//! 3. Add a test in `provider_traffic_tests.rs` and run it with `UPDATE_SNAPSHOTS=1`.

mod anthropic;
mod google;
mod mistral;
mod openai;

pub mod helpers;
pub mod models_api;
pub mod openai_dialect;
pub mod provider;
pub mod rerank;
pub mod stream_writer;
pub mod wire_format;

use self::provider::Provider;
use crate::config::providers::ProviderEntry;

pub use self::openai::{COMPATIBLE_KIND as OPENAI_COMPATIBLE, known_host as compatible_api_base};
pub use self::openai_dialect::guess_model;
pub use self::provider::{API_KEY, SetupPrompt};

/// Every provider, in the order the first-run setup offers them.
static PROVIDERS: &[&dyn Provider] = &[
    &openai::OPENAI,
    &openai::OPENAI_COMPATIBLE,
    &google::GEMINI,
    &anthropic::CLAUDE,
    &openai::AZURE_OPENAI,
    &mistral::MISTRAL,
];

/// The provider of a `clients:` entry, from its `type` or one of its aliases.
pub fn find_provider(kind: &str) -> Option<&'static dyn Provider> {
    let mut providers = PROVIDERS.iter().copied();
    providers.find(|v| v.kind() == kind || v.aliases().contains(&kind))
}

/// The `type` of every provider.
#[cfg(test)]
pub fn kinds() -> impl Iterator<Item = &'static str> {
    PROVIDERS.iter().map(|v| v.kind())
}

/// What the first-run setup asks for a provider, by its exact `type`.
pub fn setup_prompts(kind: &str) -> Option<&'static [SetupPrompt]> {
    let provider = PROVIDERS.iter().find(|v| v.kind() == kind);
    provider.map(|v| v.setup_prompts())
}

/// The providers the environment has a key for, as the names their clients would have.
pub fn providers_with_key() -> Vec<String> {
    let names = list_client_types().into_iter();
    let entries = names
        .filter(|v| *v != OPENAI_COMPATIBLE)
        .map(ProviderEntry::named);
    let found = entries.filter(|entry| {
        let provider = find_provider(&entry.kind);
        provider.is_some_and(|v| {
            // Without an address, or with one to complete, the key is not enough.
            let is_reachable = |v: &(&str, &str)| !v.1.contains('{');
            v.has_key(entry) && v.endpoints(entry).first().is_some_and(is_reachable)
        })
    });
    found.map(|v| v.name().to_string()).collect()
}

/// The names of the endpoints to choose from, the default one first.
pub fn endpoint_names(entry: &ProviderEntry) -> Vec<&'static str> {
    let endpoints = find_provider(&entry.kind).map_or_else(Vec::new, |v| v.endpoints(entry));
    endpoints.into_iter().map(|v| v.0).collect()
}

/// What the first-run setup can offer: every `type`, then every alias.
pub fn list_client_types() -> Vec<&'static str> {
    let kinds = PROVIDERS.iter().map(|v| v.kind());
    let aliases = PROVIDERS.iter().flat_map(|v| v.aliases());
    kinds.chain(aliases).collect()
}

//! The providers PenPen can talk to. The files here are what every provider shares;
//! each folder is one provider.
//!
//! Adding a provider:
//! 1. Create its folder with a `mod.rs` declaring it: usually an `ApiKeyProvider`
//!    (URL, auth header, paths), or an implementation of `Provider` for any other
//!    kind of auth. Add it to `PROVIDERS` below.
//! 2. Add a `chat.rs` with a `WireFormat` (see `wire_format.rs`): its requests and replies,
//!    from its documentation. They are never those of another provider, even when they look
//!    the same: each one changes on its own.
//! 3. Add a test in `provider_traffic_tests.rs` and run it with `UPDATE_SNAPSHOTS=1`.

mod anthropic;
mod google;
mod mistral;
mod openai;

pub mod helpers;
pub mod models_api;
pub mod provider;
pub mod received;
pub mod stream_writer;
pub mod wire_format;

use self::provider::Provider;
use crate::config::providers::ProviderEntry;

pub use self::models_api::{can_chat, guess_model};
pub use self::provider::{API_KEY, SetupPrompt};

/// Every provider, in the order the first-run setup offers them.
static PROVIDERS: &[&dyn Provider] = &[
    &openai::OPENAI,
    &google::GEMINI,
    &anthropic::CLAUDE,
    &openai::AZURE_OPENAI,
    &mistral::MISTRAL,
];

/// The provider of a client, from its `type`.
pub fn find_provider(kind: &str) -> Option<&'static dyn Provider> {
    let mut providers = PROVIDERS.iter().copied();
    providers.find(|v| v.kind() == kind)
}

/// What the first-run setup asks for a provider.
pub fn setup_prompts(kind: &str) -> &'static [SetupPrompt] {
    find_provider(kind).map_or(&[], |v| v.setup_prompts())
}

/// The providers the environment has a key for, as the names their clients would have.
pub fn providers_with_key() -> Vec<String> {
    let found = PROVIDERS.iter().filter(|provider| {
        // Without an address, the key is not enough.
        !provider.endpoints().is_empty() && provider.has_key(&ProviderEntry::named(provider.kind()))
    });
    found.map(|v| v.kind().to_string()).collect()
}

/// The names of the endpoints to choose from, the default one first.
pub fn endpoint_names(entry: &ProviderEntry) -> Vec<&'static str> {
    let endpoints = find_provider(&entry.kind).map_or_else(Vec::new, |v| v.endpoints());
    endpoints.into_iter().map(|v| v.0).collect()
}

/// The `type` of every provider.
pub fn list_client_types() -> Vec<&'static str> {
    PROVIDERS.iter().map(|v| v.kind()).collect()
}

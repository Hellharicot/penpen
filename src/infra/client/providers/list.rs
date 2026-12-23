//! The list of providers PenPen can talk to, and what the setup and UI ask about them.

use super::provider::{Provider, SetupPrompt};
use super::{anthropic, google, mistral, openai};
use crate::domain::config::providers::ProviderEntry;

/// Every provider, in the order the first-run setup offers them: Mistral, European, is the
/// default.
static PROVIDERS: &[&dyn Provider] = &[
    &mistral::MISTRAL,
    &openai::OPENAI,
    &google::GEMINI,
    &anthropic::CLAUDE,
    &openai::AZURE_OPENAI,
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

/// What the user can do on the side of the provider for their data, shown when they add it.
/// From its terms in December 2026: they change, so the README has the details and sources.
pub fn privacy_note(kind: &str) -> Option<&'static str> {
    let note = match kind {
        "mistral" => {
            "Mistral (Paris): the `eu` endpoint processes your requests in the EU. It keeps \
             them 30 days, and uses them to improve its services unless you turn that off in \
             Admin > Privacy. Its support can grant zero retention."
        }
        "openai" => {
            "OpenAI (US): keeps your requests 30 days and does not train on them. Its `eu` \
             endpoint needs a project created in Europe, which OpenAI grants on request, as it \
             does zero retention. PenPen asks it to store nothing."
        }
        "azure-openai" => {
            "Azure OpenAI (US): your requests are processed in the region of your resource, so \
             create it in the EU."
        }
        "claude" => {
            "Anthropic (US): its API has no EU processing. It keeps your requests 30 days and \
             does not train on them; its sales team can grant zero retention."
        }
        "gemini" => {
            "Google (US): never use the free tier, which trains on your requests, lets people \
             read them, and is not for users in the EEA. This API has no EU processing."
        }
        _ => return None,
    };
    Some(note)
}

/// The `type` of every provider.
pub fn list_client_types() -> Vec<&'static str> {
    PROVIDERS.iter().map(|v| v.kind()).collect()
}

#[cfg(test)]
mod tests {
    use super::{list_client_types, privacy_note};

    #[test]
    fn the_user_is_told_about_the_data_of_each_provider_and_mistral_is_first() {
        let kinds = list_client_types();
        assert_eq!(kinds.first(), Some(&"mistral"));
        for kind in kinds {
            assert!(privacy_note(kind).is_some(), "{kind}");
        }
        assert_eq!(privacy_note("local"), None);
    }
}

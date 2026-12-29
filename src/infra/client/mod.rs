//! Talking to LLM providers, whoever the provider is.
//!
//! `providers/` holds what each provider needs, `transport/` how requests and replies travel.

mod available_models;
mod known_models;
mod pipeline;
#[cfg(test)]
mod provider_traffic_tests;
mod providers;
mod rate_limit;
mod runtime;
mod transport;

pub use self::available_models::{sync_models, sync_models_report};
pub use self::known_models::{check_clients, list_available_models, list_models};
pub use self::providers::{
    API_KEY, endpoint_names, list_client_types, privacy_note, providers_with_key, setup_prompts,
};
pub use self::runtime::InfraClientRuntime;
pub use self::transport::debug::set_debug;

//! Talking to LLM providers, whoever the provider is.
//!
//! `providers/` holds what each provider needs, `transport/` how requests and replies travel.

mod available_models;
mod known_models;
mod pipeline;
#[cfg(test)]
mod provider_traffic_tests;
mod providers;
mod stream_handler;
mod transport;

pub use self::available_models::{sync_models, sync_models_report};
pub use self::known_models::{check_clients, list_available_models, list_models, retrieve_model};
pub use self::pipeline::{Client, init_client};
pub use self::providers::{
    API_KEY, endpoint_names, list_client_types, privacy_note, providers_with_key, setup_prompts,
};
pub use self::stream_handler::SseHandler;
pub use self::transport::debug::{is_debug, set_debug};

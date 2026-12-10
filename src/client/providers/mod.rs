//! Who PenPen can talk to: URLs, settings, and which auth and format each one uses.

mod api_key;
mod bedrock;
mod models;
mod provider;
mod registry;
mod setup;
mod vertexai;

pub use self::models::{list_all_models, list_client_names, list_models, sync_models};
pub use self::provider::{Api, Provider};
pub use self::registry::{find_provider, list_client_types};
pub use self::setup::create_client_config;

#[cfg(test)]
pub use self::models::ALL_PROVIDER_MODELS;

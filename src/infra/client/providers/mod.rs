//! The providers PenPen can talk to. The files here are what every provider shares;
//! each folder is one provider.
//!
//! Adding a provider:
//! 1. Create its folder with its `ApiKeyProvider` (URL, auth header, paths), or an
//!    implementation of `Provider` for any other kind of auth. Add it to `PROVIDERS` in `list.rs`.
//! 2. Add a `chat.rs` with a `WireFormat` (see `wire_format.rs`): its requests and replies,
//!    from its documentation. They are never those of another provider, even when they look
//!    the same: each one changes on its own.
//! 3. Add a test in `provider_traffic_tests.rs` and run it with `UPDATE_SNAPSHOTS=1`.

mod anthropic;
mod google;
pub mod helpers;
mod list;
mod mistral;
pub mod models_api;
mod openai;
pub mod provider;
pub mod received;
pub mod stream_writer;
pub mod wire_format;

pub use self::list::{
    endpoint_names, find_provider, list_client_types, privacy_note, providers_with_key,
    setup_prompts,
};
pub use self::models_api::{can_chat, guess_model};
pub use self::provider::API_KEY;

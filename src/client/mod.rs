//! Talking to LLM providers: chat, embeddings and rerank, whoever the provider is.
//!
//! The rest of PenPen sees what is exported here. `providers/` holds what each
//! provider needs, `transport/` how requests and replies travel.

mod client_io;
mod known_models;
mod message;
mod model;
mod pipeline;
#[cfg(test)]
mod provider_traffic_tests;
mod providers;
mod stream_handler;
mod synced_models;
mod tool;
mod transport;

pub use self::client_io::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, RerankData,
};
pub use self::known_models::{known_chat_models, list_models};
pub use self::message::{
    ImageUrl, Message, MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole,
};
pub use self::model::{Model, ModelType};
pub use self::pipeline::{Client, fetch_models, init_client};
pub use self::providers::{
    OPENAI_COMPATIBLE, SetupPrompt, compatible_api_base, guess_model, list_client_types,
    setup_prompts,
};
pub use self::stream_handler::{SseEvent, SseHandler};
pub use self::synced_models::{save_synced_models, sync_models};
pub use self::tool::{FunctionDeclaration, JsonSchema, ToolCall, ToolResult};
pub use self::transport::debug::{is_debug, set_debug};

use self::client_io::RerankOutput;
use self::message::extract_system_message;

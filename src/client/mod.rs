//! Talking to LLM providers: chat, embeddings and rerank, whoever the provider is.
//!
//! The rest of PenPen sees what is exported here. `providers/` holds what each
//! provider needs, `transport/` how requests and replies travel.

mod available_models;
mod client_io;
mod known_models;
mod message;
mod model;
mod pipeline;
#[cfg(test)]
mod provider_traffic_tests;
mod providers;
mod stream_handler;
mod tool;
mod transport;

pub use self::available_models::sync_models;
pub use self::client_io::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, RerankData,
};
pub use self::known_models::{check_clients, list_available_models, list_models};
pub use self::message::{
    ImageUrl, Message, MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole,
};
pub use self::model::{Model, ModelType};
pub use self::pipeline::{Client, init_client};
pub use self::providers::{
    API_KEY, OPENAI_COMPATIBLE, compatible_api_base, endpoint_names, list_client_types,
    providers_with_key, setup_prompts,
};
pub use self::stream_handler::{SseEvent, SseHandler};
pub use self::tool::{FunctionDeclaration, JsonSchema, ToolCall, ToolResult};
pub use self::transport::debug::{is_debug, set_debug};

use self::client_io::RerankOutput;
use self::message::extract_system_message;

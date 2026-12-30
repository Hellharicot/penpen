//! OpenAI, and Azure OpenAI which serves the same API. Other servers speak the one it had
//! before: they can be used with `type = "openai"` and their `api_base`.

mod chat;
mod messages;
mod models;
mod responses;

pub use self::responses::{AZURE_OPENAI, OPENAI};

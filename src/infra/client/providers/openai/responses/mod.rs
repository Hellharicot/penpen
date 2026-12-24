//! OpenAI's Responses API: https://developers.openai.com/api/reference/resources/responses
//!
//! Its models cannot call tools and reason in the older chat API, which `chat.rs` speaks to the
//! other servers.

mod format;
mod request;
mod response;
#[cfg(test)]
mod tests;

pub use self::format::{AZURE_OPENAI, OPENAI};

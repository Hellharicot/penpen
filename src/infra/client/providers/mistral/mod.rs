//! Mistral AI.

mod chat;
mod models;

pub use self::chat::MISTRAL;
#[cfg(test)]
pub use self::chat::MistralFormat;

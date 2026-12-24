//! Mistral's chat completions API: https://docs.mistral.ai/api/endpoint/chat

mod format;
mod request;
mod response;
#[cfg(test)]
mod tests;

pub use self::format::MISTRAL;
#[cfg(test)]
pub use self::format::MistralFormat;

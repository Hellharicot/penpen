//! Gemini's `generateContent` API: https://ai.google.dev/api/generate-content

mod format;
mod request;
mod response;
#[cfg(test)]
mod tests;

pub use self::format::GEMINI;

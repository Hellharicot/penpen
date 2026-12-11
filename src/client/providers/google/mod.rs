//! Google: the Gemini API, and Vertex AI with the models of several vendors.

mod auth;
mod gemini;
mod vertexai;

pub use self::gemini::{GeminiEmbeddings, GeminiFormat};
pub use self::vertexai::VertexAi;

#[cfg(test)]
pub use self::auth::cache_token;

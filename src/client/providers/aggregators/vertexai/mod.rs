//! Google Vertex AI: Gemini, Claude and Mistral models, each in its vendor's own
//! format, behind Google Cloud's auth.

mod auth;
mod embeddings;
mod endpoint;

pub use self::endpoint::VertexAi;

#[cfg(test)]
pub use self::auth::cache_token;

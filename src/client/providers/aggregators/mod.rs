//! Services that host the models of several vendors, such as Vertex AI or Bedrock.
//! An aggregator may use the formats that providers export; providers never use an
//! aggregator.

mod bedrock;
mod vertexai;

pub use self::bedrock::Bedrock;
pub use self::vertexai::VertexAi;

#[cfg(test)]
pub use self::vertexai::cache_token;

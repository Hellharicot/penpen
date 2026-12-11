//! AWS Bedrock: the models of several vendors behind one format of its own, the
//! Converse API, signed with AWS credentials.

mod chat;
mod embeddings;
mod endpoint;
mod sigv4;

pub use self::endpoint::Bedrock;

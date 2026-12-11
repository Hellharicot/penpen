//! Vertex AI's embeddings API.
use crate::client::providers::helpers::parse_embeddings;
use crate::client::providers::wire_format::EmbeddingsFormat;
use crate::client::{EmbeddingsData, EmbeddingsOutput, Model};

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct VertexEmbeddings;

impl EmbeddingsFormat for VertexEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, _model: &Model) -> Value {
        let instances: Vec<Value> = data.texts.iter().map(|v| json!({ "content": v })).collect();
        json!({ "instances": instances })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            predictions: Vec<Prediction>,
        }
        #[derive(Deserialize)]
        struct Prediction {
            embeddings: Vector,
        }
        #[derive(Deserialize)]
        struct Vector {
            values: Vec<f32>,
        }
        let reply: Reply = parse_embeddings(reply)?;
        let vectors = reply.predictions.into_iter().map(|v| v.embeddings.values);
        Ok(vectors.collect())
    }
}

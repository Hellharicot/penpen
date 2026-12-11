//! Where Vertex AI requests go, and which vendor's format each model speaks.
use super::auth::google_access_token;
use super::embeddings::VertexEmbeddings;
use crate::client::Model;
use crate::client::providers::anthropic::ClaudeFormat;
use crate::client::providers::google::GeminiFormat;
use crate::client::providers::openai_dialect::OpenAiFormat;
use crate::client::providers::provider::RequestData;
use crate::client::providers::provider::{Api, Provider, SetupPrompt};
use crate::client::providers::wire_format::{ChatFormat, EmbeddingsFormat};
use crate::config::providers::ProviderEntry;

use anyhow::{Result, bail};
use reqwest::Client as ReqwestClient;
use serde_json::Value;

pub struct VertexAi;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Vendor {
    Google,
    Anthropic,
    Mistral,
}

impl Vendor {
    fn of(model: &Model) -> Result<Self> {
        let name = model.real_name();
        if name.starts_with("gemini") {
            Ok(Self::Google)
        } else if name.starts_with("claude") {
            Ok(Self::Anthropic)
        } else if name.starts_with("mistral") || name.starts_with("codestral") {
            Ok(Self::Mistral)
        } else {
            bail!("Unsupported model '{name}'")
        }
    }

    /// The end of the URL, after `publishers/`.
    fn chat_path(self, model_name: &str, stream: bool) -> String {
        let (publisher, method) = match (self, stream) {
            (Self::Google, true) => ("google", "streamGenerateContent"),
            (Self::Google, false) => ("google", "generateContent"),
            (Self::Anthropic, _) => ("anthropic", "streamRawPredict"),
            (Self::Mistral, true) => ("mistralai", "streamRawPredict"),
            (Self::Mistral, false) => ("mistralai", "rawPredict"),
        };
        format!("{publisher}/models/{model_name}:{method}")
    }

    fn adapt_body(self, body: &mut Value, model_name: &str) {
        match self {
            Self::Google => {}
            Self::Anthropic => {
                if let Some(body) = body.as_object_mut() {
                    body.remove("model");
                }
                body["anthropic_version"] = "vertex-2023-10-16".into();
            }
            Self::Mistral => body["model"] = strip_model_version(model_name).into(),
        }
    }
}

#[async_trait::async_trait]
impl Provider for VertexAi {
    fn kind(&self) -> &'static str {
        "vertexai"
    }

    fn setup_prompts(&self) -> &'static [SetupPrompt] {
        &[
            SetupPrompt {
                key: "project_id",
                label: "Project ID",
                help: None,
            },
            SetupPrompt {
                key: "location",
                label: "Location",
                help: None,
            },
        ]
    }

    fn chat_format(&self, model: &Model) -> Result<&'static dyn ChatFormat> {
        Ok(match Vendor::of(model)? {
            Vendor::Google => &GeminiFormat,
            Vendor::Anthropic => &ClaudeFormat,
            Vendor::Mistral => &OpenAiFormat {
                stream_usage: false,
            },
        })
    }

    fn embeddings_format(&self) -> Option<&'static dyn EmbeddingsFormat> {
        Some(&VertexEmbeddings)
    }

    async fn request(
        &self,
        http: &ReqwestClient,
        entry: &ProviderEntry,
        model: &Model,
        api: Api,
        mut body: Value,
    ) -> Result<RequestData> {
        let token = google_access_token(http, entry.name(), entry.setting("adc_file")).await?;
        let project_id = entry.required_setting("project_id")?;
        let location = entry.required_setting("location")?;
        let host = match location.as_str() {
            "global" => "aiplatform.googleapis.com".to_string(),
            _ => format!("{location}-aiplatform.googleapis.com"),
        };
        let model_name = model.real_name();
        let path = match api {
            Api::Chat { stream } => {
                let vendor = Vendor::of(model)?;
                vendor.adapt_body(&mut body, model_name);
                vendor.chat_path(model_name, stream)
            }
            _ => format!("google/models/{model_name}:predict"),
        };
        let url = format!(
            "https://{host}/v1/projects/{project_id}/locations/{location}/publishers/{path}"
        );
        let mut request = RequestData::new(url, body);
        request.bearer_auth(token);
        Ok(request)
    }
}

fn strip_model_version(name: &str) -> &str {
    match name.split_once('@') {
        Some((v, _)) => v,
        None => name,
    }
}

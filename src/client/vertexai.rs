//! Google Vertex AI: OAuth tokens, and several vendors' models behind one host.
use super::access_token::{get_access_token, is_valid_access_token, set_access_token};
use super::formats::{
    ChatFormat, ClaudeFormat, EmbeddingsFormat, GeminiFormat, OpenAiFormat, VertexEmbeddings,
};
use super::providers::{Api, Provider, SetupPrompt};
use super::{Model, RequestData};
use crate::config::providers::ProviderEntry;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Client as ReqwestClient;
use serde_json::{Value, json};

use std::path::PathBuf;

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
        prepare_gcloud_access_token(http, entry.name(), entry.setting("adc_file")).await?;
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
        request.bearer_auth(get_access_token(entry.name())?);
        Ok(request)
    }
}

async fn prepare_gcloud_access_token(
    client: &reqwest::Client,
    client_name: &str,
    adc_file: Option<String>,
) -> Result<()> {
    if !is_valid_access_token(client_name) {
        let (token, expires_in) = fetch_access_token(client, adc_file)
            .await
            .with_context(|| "Failed to fetch access token")?;
        let expires_at = jiff::Timestamp::now() + jiff::SignedDuration::new(expires_in, 0);
        set_access_token(client_name, token, expires_at.as_second())
    }
    Ok(())
}

async fn fetch_access_token(
    client: &reqwest::Client,
    file: Option<String>,
) -> Result<(String, i64)> {
    let credentials = load_adc(file).await?;
    let value: Value = client
        .post("https://oauth2.googleapis.com/token")
        .json(&credentials)
        .send()
        .await?
        .json()
        .await?;

    if let (Some(access_token), Some(expires_in)) =
        (value["access_token"].as_str(), value["expires_in"].as_i64())
    {
        Ok((access_token.to_string(), expires_in))
    } else if let Some(err_msg) = value["error_description"].as_str() {
        bail!("{err_msg}")
    } else {
        bail!("Invalid response data: {value}")
    }
}

async fn load_adc(file: Option<String>) -> Result<Value> {
    let adc_file = file
        .map(PathBuf::from)
        .or_else(default_adc_file)
        .ok_or_else(|| anyhow!("No application_default_credentials.json"))?;
    let data = tokio::fs::read_to_string(adc_file).await?;
    let data: Value = serde_json::from_str(&data)?;
    if let (Some(client_id), Some(client_secret), Some(refresh_token)) = (
        data["client_id"].as_str(),
        data["client_secret"].as_str(),
        data["refresh_token"].as_str(),
    ) {
        Ok(json!({
            "client_id": client_id,
            "client_secret": client_secret,
            "refresh_token": refresh_token,
            "grant_type": "refresh_token",
        }))
    } else {
        bail!("Invalid application_default_credentials.json")
    }
}

#[cfg(not(windows))]
fn default_adc_file() -> Option<PathBuf> {
    let mut path = dirs::home_dir()?;
    path.push(".config");
    path.push("gcloud");
    path.push("application_default_credentials.json");
    Some(path)
}

#[cfg(windows)]
fn default_adc_file() -> Option<PathBuf> {
    let mut path = dirs::config_dir()?;
    path.push("gcloud");
    path.push("application_default_credentials.json");
    Some(path)
}

fn strip_model_version(name: &str) -> &str {
    match name.split_once('@') {
        Some((v, _)) => v,
        None => name,
    }
}

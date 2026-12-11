//! Where Bedrock requests go, signed with AWS credentials.
use super::chat::BedrockFormat;
use super::embeddings::BedrockEmbeddings;
use super::sigv4::{AwsCredentials, sign_post};
use crate::client::Model;
use crate::client::providers::provider::RequestData;
use crate::client::providers::provider::{Api, Provider, SetupPrompt};
use crate::client::providers::wire_format::{ChatFormat, EmbeddingsFormat};
use crate::config::providers::ProviderEntry;

use anyhow::Result;
use reqwest::Client as ReqwestClient;
use serde_json::Value;

pub struct Bedrock;

#[async_trait::async_trait]
impl Provider for Bedrock {
    fn kind(&self) -> &'static str {
        "bedrock"
    }

    fn setup_prompts(&self) -> &'static [SetupPrompt] {
        &[
            SetupPrompt {
                key: "access_key_id",
                label: "AWS Access Key ID",
                help: None,
            },
            SetupPrompt {
                key: "secret_access_key",
                label: "AWS Secret Access Key",
                help: None,
            },
            SetupPrompt {
                key: "region",
                label: "AWS Region",
                help: None,
            },
        ]
    }

    fn chat_format(&self, _model: &Model) -> Result<&'static dyn ChatFormat> {
        Ok(&BedrockFormat)
    }

    fn embeddings_format(&self) -> Option<&'static dyn EmbeddingsFormat> {
        Some(&BedrockEmbeddings)
    }

    async fn request(
        &self,
        _http: &ReqwestClient,
        entry: &ProviderEntry,
        model: &Model,
        api: Api,
        body: Value,
    ) -> Result<RequestData> {
        let credentials = AwsCredentials {
            access_key_id: entry.required_setting("access_key_id")?,
            secret_access_key: entry.required_setting("secret_access_key")?,
            region: entry.required_setting("region")?,
            session_token: entry.setting("session_token"),
        };
        let method = match api {
            Api::Chat { stream: true } => "converse-stream",
            Api::Chat { stream: false } => "converse",
            _ => "invoke",
        };
        let host = format!("bedrock-runtime.{}.amazonaws.com", credentials.region);
        let uri = format!("/model/{}/{method}", model.real_name());
        let amz_date = jiff::Timestamp::now()
            .strftime("%Y%m%dT%H%M%SZ")
            .to_string();
        Ok(RequestData {
            url: format!("https://{host}{uri}"),
            headers: sign_post(
                &credentials,
                "bedrock",
                &amz_date,
                &host,
                &uri,
                &body.to_string(),
            ),
            body,
        })
    }
}

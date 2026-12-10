//! AWS Bedrock: signed requests and the binary AWS event stream.
use super::formats::{BedrockEmbeddings, BedrockFormat, ChatFormat, EmbeddingsFormat};
use super::providers::{Api, Provider, SetupPrompt};
use super::{Model, RequestData};
use crate::config::providers::ProviderEntry;
use crate::utils::{base64_decode, encode_uri, hex_encode, hmac_sha256, sha256};

use anyhow::{Result, bail};
use aws_smithy_eventstream::frame::{DecodedFrame, MessageFrameDecoder};
use aws_smithy_eventstream::smithy::parse_response_headers;
use bytes::BytesMut;
use futures_util::StreamExt;
use indexmap::IndexMap;
use reqwest::{Client as ReqwestClient, Response};
use serde_json::Value;

const SERVICE: &str = "bedrock";
const SIGNING_ALGORITHM: &str = "AWS4-HMAC-SHA256";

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
            headers: sign_post(&credentials, &amz_date, &host, &uri, &body.to_string()),
            body,
        })
    }
}

struct AwsCredentials {
    access_key_id: String,
    secret_access_key: String,
    region: String,
    session_token: Option<String>,
}

/// The headers that authorize a POST, following AWS Signature Version 4.
fn sign_post(
    credentials: &AwsCredentials,
    amz_date: &str,
    host: &str,
    uri: &str,
    body: &str,
) -> IndexMap<String, String> {
    let date_stamp = &amz_date[0..8];
    let region = &credentials.region;

    let mut headers = IndexMap::new();
    headers.insert("host".to_string(), host.to_string());
    headers.insert("x-amz-date".to_string(), amz_date.to_string());
    if let Some(token) = &credentials.session_token {
        headers.insert("x-amz-security-token".to_string(), token.clone());
    }
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed_headers = headers.keys().cloned().collect::<Vec<_>>().join(";");

    let canonical_request = format!(
        "POST\n{}\n\n{canonical_headers}\n{signed_headers}\n{}",
        encode_uri(uri),
        sha256(body)
    );
    let credential_scope = format!("{date_stamp}/{region}/{SERVICE}/aws4_request");
    let string_to_sign = format!(
        "{SIGNING_ALGORITHM}\n{amz_date}\n{credential_scope}\n{}",
        sha256(&canonical_request)
    );
    let signing_key = gen_signing_key(&credentials.secret_access_key, date_stamp, region, SERVICE);
    let signature = hex_encode(&hmac_sha256(&signing_key, &string_to_sign));

    headers.insert(
        "authorization".to_string(),
        format!(
            "{SIGNING_ALGORITHM} Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            credentials.access_key_id
        ),
    );
    headers
}

fn gen_signing_key(key: &str, date_stamp: &str, region: &str, service: &str) -> Vec<u8> {
    let k_date = hmac_sha256(format!("AWS4{key}").as_bytes(), date_stamp);
    let k_region = hmac_sha256(&k_date, region);
    let k_service = hmac_sha256(&k_region, service);
    hmac_sha256(&k_service, "aws4_request")
}

pub async fn read_aws_events(
    response: Response,
    mut on_event: impl FnMut(&str, &str) -> Result<()>,
) -> Result<()> {
    let mut stream = response.bytes_stream();
    let mut buffer = BytesMut::new();
    let mut decoder = MessageFrameDecoder::new();
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk?);
        while let DecodedFrame::Complete(message) = decoder.decode_frame(&mut buffer)? {
            let headers = parse_response_headers(&message)?;
            let event_type = headers.smithy_type.as_str();
            check_message_type(headers.message_type.as_str(), event_type, message.payload())?;
            on_event(event_type, std::str::from_utf8(message.payload())?)?;
        }
    }
    Ok(())
}

fn check_message_type(message_type: &str, smithy_type: &str, payload: &[u8]) -> Result<()> {
    match message_type {
        "event" => Ok(()),
        "exception" => {
            let payload = base64_decode(payload)?;
            let data = String::from_utf8_lossy(&payload);
            bail!("Invalid response data: {data} (smithy_type: {smithy_type})")
        }
        _ => {
            bail!("Unrecognized message, message_type: {message_type}, smithy_type: {smithy_type}",)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AwsCredentials, sign_post};

    /// Expected value computed with an independent implementation.
    #[test]
    fn signature_follows_sigv4() {
        let credentials = AwsCredentials {
            access_key_id: "id".into(),
            secret_access_key: "secret".into(),
            region: "us-east-1".into(),
            session_token: Some("session".into()),
        };
        let host = "bedrock-runtime.us-east-1.amazonaws.com";
        let uri = "/model/test-model/converse";
        let headers = sign_post(&credentials, "20260102T030405Z", host, uri, "{\"a\":1}");
        assert_eq!(
            headers["authorization"],
            "AWS4-HMAC-SHA256 Credential=id/20260102/us-east-1/bedrock/aws4_request, \
             SignedHeaders=host;x-amz-date;x-amz-security-token, \
             Signature=be0d05063207a2a876469c86c7753e1bd531d02a30b5ead20fbc4b0f8156b991"
        );
    }
}

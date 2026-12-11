//! Google OAuth tokens, from the application default credentials.
use anyhow::{Context, Result, anyhow, bail};
use indexmap::IndexMap;
use parking_lot::RwLock;
use reqwest::Client as ReqwestClient;
use serde_json::{Value, json};

use std::path::PathBuf;
use std::sync::LazyLock;

/// Token and expiry timestamp, by client name.
static ACCESS_TOKENS: LazyLock<RwLock<IndexMap<String, (String, i64)>>> =
    LazyLock::new(Default::default);

/// A valid token for this client, fetched again once expired. `adc_file` overrides the
/// location of the credentials.
pub async fn google_access_token(
    http: &ReqwestClient,
    client_name: &str,
    adc_file: Option<String>,
) -> Result<String> {
    if let Some(token) = cached_token(client_name) {
        return Ok(token);
    }
    let (token, expires_in) = fetch_access_token(http, adc_file)
        .await
        .context("Failed to fetch access token")?;
    let expires_at = jiff::Timestamp::now().as_second() + expires_in;
    cache_token(client_name, token.clone(), expires_at);
    Ok(token)
}

fn cached_token(client_name: &str) -> Option<String> {
    let tokens = ACCESS_TOKENS.read();
    let (token, expires_at) = tokens.get(client_name)?;
    let is_valid = !token.is_empty() && jiff::Timestamp::now().as_second() < *expires_at;
    is_valid.then(|| token.clone())
}

pub fn cache_token(client_name: &str, token: String, expires_at: i64) {
    ACCESS_TOKENS
        .write()
        .insert(client_name.to_string(), (token, expires_at));
}

async fn fetch_access_token(http: &ReqwestClient, file: Option<String>) -> Result<(String, i64)> {
    let credentials = load_adc(file).await?;
    let value: Value = http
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

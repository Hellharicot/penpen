use super::{truncate_tool_output, truncate_tool_output_with};
use crate::config::settings::{Shared, ToolSettings};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

/// C16 : évaluation native de l'outil `web_search` — POST Tavily
/// (`https://api.tavily.com/search`) avec `Authorization: Bearer $TAVILY_API_KEY`.
/// Erreur explicite si la clé est absente ; la réponse est tronquée au plafond
/// `max_tool_output_chars`.
pub async fn eval_web_search(tools: &Shared<ToolSettings>, arguments: &Value) -> Result<Value> {
    let query = arguments
        .get("query")
        .and_then(|v| v.as_str())
        .filter(|q| !q.trim().is_empty())
        .ok_or_else(|| anyhow!("Missing required parameter `query` for web_search"))?;
    let max_results = arguments
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .clamp(1, 20) as usize;
    let api_key = std::env::var("TAVILY_API_KEY")
        .ok()
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| {
            anyhow!("web_search requires the TAVILY_API_KEY environment variable to be set")
        })?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("Failed to build HTTP client for web_search")?;
    let response = client
        .post("https://api.tavily.com/search")
        .header("Authorization", format!("Bearer {api_key}"))
        .json(&json!({
            "query": query,
            "max_results": max_results,
            "search_depth": "basic",
        }))
        .send()
        .await
        .context("web_search: HTTP request to Tavily API failed")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("web_search: failed to read Tavily API response body")?;
    if !status.is_success() {
        bail!(
            "web_search: Tavily API returned HTTP {status}: {}",
            truncate_tool_output_with(body, 500)
        );
    }
    let parsed: Value =
        serde_json::from_str(&body).context("web_search: invalid JSON in Tavily API response")?;
    let output = truncate_tool_output(serde_json::to_string_pretty(&parsed).unwrap_or(body), tools);
    Ok(
        json!({"tool": "web_search", "query": query, "results": parsed["results"].clone(), "raw": output}),
    )
}

use super::{truncate_tool_output, truncate_tool_output_with};
use crate::config::settings::{SearchClient, SearchProvider, SearchSettings, Shared, ToolSettings};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

/// The default one first.
const TAVILY_ENDPOINTS: [(&str, &str); 2] = [
    ("global", "https://api.tavily.com"),
    ("eu", "https://api.eu.tavily.com"),
];

fn tavily_api_base(client: &SearchClient) -> Result<String> {
    if let Some(api_base) = &client.api_base {
        return Ok(api_base.trim_end_matches('/').to_string());
    }
    let name = client.endpoint.as_deref().unwrap_or(TAVILY_ENDPOINTS[0].0);
    let endpoint = TAVILY_ENDPOINTS.iter().find(|v| v.0 == name);
    let endpoint =
        endpoint.ok_or_else(|| anyhow!("tavily has no endpoint '{name}': use `global` or `eu`"))?;
    Ok(endpoint.1.to_string())
}

/// Searches with Tavily, which needs `TAVILY_API_KEY`.
pub async fn eval_web_search(
    tools: &Shared<ToolSettings>,
    search: &Shared<SearchSettings>,
    arguments: &Value,
) -> Result<Value> {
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
    let api_base = {
        let search = search.read();
        match search.provider {
            SearchProvider::Tavily => tavily_api_base(&search.tavily)?,
        }
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("Failed to build HTTP client for web_search")?;
    let response = client
        .post(format!("{api_base}/search"))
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

#[cfg(test)]
mod tests {
    use super::tavily_api_base;
    use crate::config::settings::SearchClient;

    #[test]
    fn the_endpoint_is_chosen_by_name() {
        let api_base = |endpoint: Option<&str>| {
            tavily_api_base(&SearchClient {
                endpoint: endpoint.map(|v| v.to_string()),
                api_base: None,
            })
        };
        assert_eq!(api_base(None).unwrap(), "https://api.tavily.com");
        assert_eq!(api_base(Some("eu")).unwrap(), "https://api.eu.tavily.com");
        assert!(api_base(Some("mars")).is_err());
    }
}

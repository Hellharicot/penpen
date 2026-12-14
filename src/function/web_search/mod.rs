//! `web_search`: the same tool and the same results, whichever provider is used.
//!
//! Adding a provider: a file with its `Api`, and a name in `SearchProvider`.
mod linkup;
mod staan;
mod tavily;

use crate::client::FunctionDeclaration;
use crate::config::settings::{SearchClient, SearchProvider, SearchSettings, Shared, ToolSettings};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Value, json};

use std::env;
use std::time::Duration;

const DECLARATION: &str = include_str!("../../../assets/harness/tools/web_search.yaml");
const DEFAULT_RESULTS: usize = 5;
const MAX_RESULTS: usize = 20;
#[cfg(test)]
const TEST_KEY: &str = "test-key";
const TIMEOUT: Duration = Duration::from_secs(30);

/// What is specific to a provider. All take a JSON body and a bearer key.
struct Api {
    name: &'static str,
    key_variable: &'static str,
    /// The default one first.
    endpoints: &'static [(&'static str, &'static str)],
    path: &'static str,
    body: fn(&SearchSettings, &Query) -> Result<Value>,
    read: fn(&Value) -> Vec<SearchResult>,
}

struct Query {
    text: String,
    max_results: usize,
}

#[derive(Debug, PartialEq, Serialize)]
struct SearchResult {
    title: String,
    url: String,
    excerpt: String,
    /// When the page was published, if the provider tells.
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
}

fn api(provider: SearchProvider) -> &'static Api {
    match provider {
        SearchProvider::Tavily => &tavily::API,
        SearchProvider::Linkup => &linkup::API,
        SearchProvider::Staan => &staan::API,
    }
}

impl Api {
    fn key(&self) -> Option<String> {
        let key = env::var(self.key_variable).ok();
        // Tests never search for real, with the keys of whoever runs them.
        #[cfg(test)]
        let key = key.filter(|v| v == TEST_KEY);
        key.filter(|v| !v.trim().is_empty())
    }

    fn api_base(&self, client: &SearchClient) -> Result<String> {
        if let Some(api_base) = &client.api_base {
            return Ok(api_base.trim_end_matches('/').to_string());
        }
        let Some(name) = &client.endpoint else {
            return Ok(self.endpoints[0].1.to_string());
        };
        let endpoint = self.endpoints.iter().find(|v| v.0 == name);
        let endpoint = endpoint.ok_or_else(|| {
            let names: Vec<_> = self.endpoints.iter().map(|v| v.0).collect();
            let names = names.join("`, `");
            anyhow!("{} has no endpoint '{name}': use `{names}`", self.name)
        })?;
        Ok(endpoint.1.to_string())
    }
}

/// The one chosen, or else the first that has a key.
pub fn search_provider(settings: &SearchSettings) -> Option<SearchProvider> {
    let with_key = || search_providers_with_key().into_iter().next();
    settings.provider.or_else(with_key)
}

pub fn search_providers_with_key() -> Vec<SearchProvider> {
    let providers = SearchProvider::ALL.into_iter();
    providers.filter(|v| api(*v).key().is_some()).collect()
}

/// For the models to know the tool. It has no file in the tools of the user.
pub fn web_search_declaration() -> FunctionDeclaration {
    serde_yaml_ng::from_str(DECLARATION).expect("a valid declaration")
}

pub async fn eval_web_search(
    tools: &Shared<ToolSettings>,
    search: &Shared<SearchSettings>,
    arguments: &Value,
) -> Result<Value> {
    let query = read_query(arguments)?;
    let settings = search.read().clone();
    let Some(provider) = search_provider(&settings) else {
        let variables = SearchProvider::ALL.map(|v| api(v).key_variable).join(", ");
        bail!("web_search needs the key of a search provider in one of: {variables}");
    };
    let api = api(provider);
    let key = api.key().ok_or_else(|| {
        anyhow!(
            "web_search uses {}, whose key is missing: set {}",
            api.name,
            api.key_variable
        )
    })?;
    let url = format!("{}{}", api.api_base(settings.client(provider))?, api.path);
    let body = (api.body)(&settings, &query)?;
    let reply = send(api.name, &url, &key, &body).await?;
    let mut results = (api.read)(&reply);
    results.truncate(query.max_results);
    shorten(&mut results, tools.read().max_tool_output_chars);
    let mut output = json!({"provider": api.name, "results": results});
    if results.is_empty() {
        output["note"] = "Nothing was found: try other words".into();
    }
    Ok(output)
}

fn read_query(arguments: &Value) -> Result<Query> {
    let text = arguments["query"].as_str().unwrap_or_default().trim();
    if text.is_empty() {
        bail!("Missing required parameter `query` for web_search");
    }
    let max_results = arguments["max_results"].as_u64();
    let max_results = max_results.map_or(DEFAULT_RESULTS, |v| v as usize);
    Ok(Query {
        text: text.to_string(),
        max_results: max_results.clamp(1, MAX_RESULTS),
    })
}

async fn send(name: &str, url: &str, key: &str, body: &Value) -> Result<Value> {
    let client = reqwest::Client::builder().timeout(TIMEOUT).build()?;
    let request = client.post(url).bearer_auth(key).json(body);
    let response = request.send().await;
    let response = response.with_context(|| format!("{name} could not be reached"))?;
    let status = response.status();
    let text = response.text().await;
    let text = text.with_context(|| format!("The reply of {name} was cut"))?;
    let reply: Option<Value> = serde_json::from_str(&text).ok();
    if !status.is_success() {
        let message = reply.as_ref().and_then(error_message);
        let message = message.map_or(String::new(), |v| format!(": {v}"));
        bail!(
            "{name} refused the search (HTTP {}){message}",
            status.as_u16()
        );
    }
    reply.ok_or_else(|| anyhow!("The reply of {name} is not JSON"))
}

/// Each provider has its own shape.
fn error_message(reply: &Value) -> Option<String> {
    let paths = ["/error/message", "/detail/error", "/detail", "/message"];
    let mut messages = paths.iter().filter_map(|v| reply.pointer(v)?.as_str());
    messages.next().map(|v| v.to_string())
}

/// Shares the size a tool output can have, so that no result is lost.
fn shorten(results: &mut [SearchResult], max_chars: usize) {
    let Some(share) = max_chars.checked_div(results.len()) else {
        return;
    };
    for result in results {
        if let Some((end, _)) = result.excerpt.char_indices().nth(share) {
            result.excerpt.truncate(end);
            result.excerpt.push('…');
        }
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// The results in `list`, with the names the provider gives to the fields.
fn read_results(list: &Value, title: &str, excerpt: &str, date: &str) -> Vec<SearchResult> {
    let items = list.as_array().into_iter().flatten();
    let results = items
        .filter(|v| v["url"].is_string())
        .map(|v| SearchResult {
            title: text(&v[title]),
            url: text(&v["url"]),
            excerpt: text(&v[excerpt]),
            date: v[date].as_str().map(|v| v.to_string()),
        });
    results.collect()
}

#[cfg(test)]
mod tests {
    use super::{
        SearchResult, TEST_KEY, api, error_message, eval_web_search, search_provider, shorten,
        web_search_declaration,
    };
    use crate::config::settings::{SearchClient, SearchProvider, SearchSettings, Shared};

    use serde_json::{Value, json};

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    const VARIABLES: [&str; 3] = ["TAVILY_API_KEY", "LINKUP_API_KEY", "STAAN_API_KEY"];

    /// Runs with these keys only, then puts back those of the user.
    async fn with_keys<T>(names: &[&str], run: impl Future<Output = T>) -> T {
        let saved = VARIABLES.map(|v| std::env::var(v).ok());
        for name in VARIABLES {
            match names.contains(&name) {
                true => unsafe { std::env::set_var(name, TEST_KEY) },
                false => unsafe { std::env::remove_var(name) },
            }
        }
        let result = run.await;
        for (name, value) in VARIABLES.iter().zip(saved) {
            match value {
                Some(value) => unsafe { std::env::set_var(name, value) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
        result
    }

    /// Answers one request, and gives it back.
    fn serve(status: u16, reply: Value) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let request = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut buffer = [0; 4096];
            while !request.contains("\r\n\r\n") || !request.ends_with('}') {
                let count = stream.read(&mut buffer).unwrap();
                request.push_str(std::str::from_utf8(&buffer[..count]).unwrap());
            }
            let body = reply.to_string();
            let length = body.len();
            let head = format!("HTTP/1.1 {status} X\r\ncontent-length: {length}\r\n\r\n");
            stream.write_all((head + &body).as_bytes()).unwrap();
            request
        });
        (url, request)
    }

    async fn search(
        provider: SearchProvider,
        status: u16,
        reply: Value,
        arguments: Value,
    ) -> (String, anyhow::Result<Value>) {
        let (url, request) = serve(status, reply);
        let settings = Shared::<SearchSettings>::default();
        settings.write().provider = Some(provider);
        *settings.write().client_mut(provider) = SearchClient {
            api_base: Some(url),
            endpoint: None,
        };
        let tools = Default::default();
        let result = eval_web_search(&tools, &settings, &arguments);
        let result = with_keys(&VARIABLES, result).await;
        (request.join().unwrap(), result)
    }

    #[tokio::test]
    async fn every_provider_gives_the_same_results() {
        let expected = json!([
            {"title": "A", "url": "https://a.test", "excerpt": "About A", "date": "2026-01-02"},
            {"title": "B", "url": "https://b.test", "excerpt": "About B"},
        ]);
        let cases = [
            (
                SearchProvider::Tavily,
                json!({"results": [
                    {"title": "A", "url": "https://a.test", "content": "About A",
                     "published_date": "2026-01-02", "score": 0.9},
                    {"title": "B", "url": "https://b.test", "content": "About B"},
                ]}),
                "POST /search ",
                json!({"query": "rust", "max_results": 2, "search_depth": "basic"}),
            ),
            (
                SearchProvider::Linkup,
                json!({"results": [
                    {"name": "A", "url": "https://a.test", "content": "About A",
                     "publishedAt": "2026-01-02", "type": "text", "favicon": ""},
                    {"name": "B", "url": "https://b.test", "content": "About B", "type": "text"},
                ]}),
                "POST /v1/search ",
                json!({
                    "q": "rust", "maxResults": 2, "depth": "fast", "outputType": "searchResults",
                }),
            ),
            (
                SearchProvider::Staan,
                json!({"web": {"results": [
                    {"title": "A", "url": "https://a.test", "snippet": "About A",
                     "published_date": "2026-01-02", "hostname": "a.test"},
                    {"title": "B", "url": "https://b.test", "snippet": "About B"},
                    {"title": "C", "url": "https://c.test", "snippet": "One too many"},
                ]}}),
                "POST /v2/search/web ",
                json!({"q": "rust", "market": "en-us"}),
            ),
        ];
        for (provider, reply, line, body) in cases {
            let arguments = json!({"query": " rust ", "max_results": 2});
            let (request, result) = search(provider, 200, reply, arguments).await;
            let result = result.unwrap();
            assert_eq!(result["results"], expected, "{provider:?}");
            assert_eq!(result["provider"], api(provider).name);
            assert!(request.starts_with(line), "{request}");
            assert!(
                request.contains("authorization: Bearer test-key"),
                "{request}"
            );
            let sent = request.split("\r\n\r\n").nth(1).unwrap();
            assert_eq!(serde_json::from_str::<Value>(sent).unwrap(), body);
        }
    }

    #[tokio::test]
    async fn failures_say_what_the_provider_said() {
        let reply = json!({"statusCode": 429, "error": {"code": "X", "message": "No credit left"}});
        let (_, result) = search(SearchProvider::Linkup, 429, reply, json!({"query": "q"})).await;
        let error = result.unwrap_err().to_string();
        assert_eq!(
            error,
            "linkup refused the search (HTTP 429): No credit left"
        );

        let reply = json!({"results": []});
        let (_, result) = search(SearchProvider::Linkup, 200, reply, json!({"query": "q"})).await;
        assert!(
            result.unwrap()["note"]
                .as_str()
                .unwrap()
                .contains("Nothing")
        );

        let message = |reply: Value| error_message(&reply);
        assert_eq!(
            message(json!({"detail": {"error": "a"}})).as_deref(),
            Some("a")
        );
        assert_eq!(message(json!({"message": "b"})).as_deref(), Some("b"));
        assert_eq!(message(json!({})), None);
    }

    #[tokio::test]
    async fn the_provider_is_the_one_chosen_or_the_first_with_a_key() {
        let chosen = |provider| SearchSettings {
            provider,
            ..Default::default()
        };
        with_keys(&["LINKUP_API_KEY", "STAAN_API_KEY"], async {
            assert_eq!(search_provider(&chosen(None)), Some(SearchProvider::Linkup));
            let staan = Some(SearchProvider::Staan);
            assert_eq!(search_provider(&chosen(staan)), staan);
            // Never another one than the user chose.
            let settings = Shared::<SearchSettings>::default();
            settings.write().provider = Some(SearchProvider::Tavily);
            let (tools, arguments) = (Default::default(), json!({"query": "q"}));
            let result = eval_web_search(&tools, &settings, &arguments);
            assert!(
                result
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("TAVILY_API_KEY")
            );
        })
        .await;
        with_keys(&[], async {
            assert_eq!(search_provider(&chosen(None)), None)
        })
        .await;
    }

    #[test]
    fn endpoints_are_chosen_by_name() {
        let api_base = |provider, endpoint: Option<&str>| {
            api(provider).api_base(&SearchClient {
                endpoint: endpoint.map(|v| v.to_string()),
                api_base: None,
            })
        };
        let tavily = |endpoint| api_base(SearchProvider::Tavily, endpoint);
        assert_eq!(tavily(None).unwrap(), "https://api.tavily.com");
        assert_eq!(tavily(Some("eu")).unwrap(), "https://api.eu.tavily.com");
        let error = api_base(SearchProvider::Linkup, Some("eu")).unwrap_err();
        assert!(
            error.to_string().contains("linkup has no endpoint 'eu'"),
            "{error}"
        );
    }

    #[test]
    fn long_results_share_the_size_of_the_output() {
        let result = |excerpt: &str| SearchResult {
            title: String::new(),
            url: String::new(),
            excerpt: excerpt.into(),
            date: None,
        };
        let mut results = [result("ééééééé"), result("ok")];
        shorten(&mut results, 10);
        assert_eq!(results, [result("ééééé…"), result("ok")]);
        shorten(&mut [], 10);
    }

    #[test]
    fn the_tool_is_declared() {
        assert_eq!(web_search_declaration().name, "web_search");
    }
}

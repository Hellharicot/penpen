//! `web_search`: the same results whichever provider is used, but the options of each. What
//! they share has the same name for all.
//!
//! Adding a provider: what the model is told in `assets/search/`, a file here with its `Api`,
//! and a name in `SearchProvider`.
mod arguments;
mod linkup;
mod staan;
mod tavily;

use self::arguments::{check_dates, read_arguments};
use crate::client::FunctionDeclaration;
use crate::config::settings::{SearchClient, SearchProvider, SearchSettings, Shared, ToolSettings};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};

use std::env;
use std::time::Duration;

pub const WEB_SEARCH: &str = "web_search";
/// Until a provider is known.
const DECLARATION: &str = include_str!("../../../assets/harness/tools/web_search.yaml");
const DEFAULT_RESULTS: i64 = 5;
const MAX_RESULTS: i64 = 20;
#[cfg(test)]
const TEST_KEY: &str = "test-key";
const TIMEOUT: Duration = Duration::from_secs(120);

/// What is specific to a provider. All take a JSON body and a bearer key.
struct Api {
    name: &'static str,
    key_variable: &'static str,
    /// The default one first.
    endpoints: &'static [(&'static str, &'static str)],
    path: &'static str,
    /// What the model is told of the tool, as YAML.
    declaration: &'static str,
    /// Adapts it to the settings.
    describe: fn(&SearchSettings, &mut FunctionDeclaration),
    /// The parameters of the tool, and their names in the API. `complete` does the others.
    fields: &'static [(&'static str, &'static str)],
    complete: fn(&SearchSettings, &mut Request) -> Result<()>,
    read: fn(&Value) -> Found,
}

/// What is sent, as it is put together.
struct Request {
    arguments: Map<String, Value>,
    fields: &'static [(&'static str, &'static str)],
    body: Map<String, Value>,
    /// For the model to know what was not done as it asked.
    notes: Vec<String>,
}

impl Request {
    fn new(api: &Api, arguments: Map<String, Value>) -> Self {
        let fields = api.fields.iter();
        let body = fields
            .filter_map(|(name, field)| Some((field.to_string(), arguments.get(*name)?.clone())));
        Self {
            body: body.collect(),
            arguments,
            fields: api.fields,
            notes: vec![],
        }
    }

    fn has(&self, name: &str) -> bool {
        self.arguments.contains_key(name)
    }

    fn is_on(&self, name: &str) -> bool {
        self.arguments.get(name) == Some(&Value::Bool(true))
    }

    fn list(&self, name: &str) -> Vec<String> {
        let list = self.arguments.get(name).and_then(|v| v.as_array());
        let items = list.into_iter().flatten().filter_map(|v| v.as_str());
        items.map(|v| v.to_string()).collect()
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.arguments.get(name)?.as_str()
    }

    /// `field` is a name of the API.
    fn set(&mut self, field: &str, value: Value) {
        self.body.insert(field.to_string(), value);
    }

    /// `name` is a name of the tool.
    fn ignore(&mut self, name: &str, why: &str) {
        if self.arguments.remove(name).is_none() {
            return;
        }
        if let Some((_, field)) = self.fields.iter().find(|v| v.0 == name) {
            self.body.remove(*field);
        }
        self.notes.push(format!("`{name}` was ignored: {why}"));
    }
}

struct Found {
    /// Written by the provider, when it was asked.
    answer: Option<String>,
    results: Vec<SearchResult>,
}

#[derive(Debug, PartialEq, Serialize)]
struct SearchResult {
    title: String,
    url: String,
    content: String,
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

    fn declaration(&self, settings: &SearchSettings) -> FunctionDeclaration {
        let mut declaration = parse_declaration(self.declaration);
        (self.describe)(settings, &mut declaration);
        declaration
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

/// The tool, with who is asked: `Linkup web_search`.
pub fn web_search_title(settings: &SearchSettings) -> String {
    let Some(provider) = search_provider(settings) else {
        return WEB_SEARCH.to_string();
    };
    let (initial, rest) = api(provider).name.split_at(1);
    format!("{}{rest} {WEB_SEARCH}", initial.to_uppercase())
}

/// For the models to know the tool. It has no file in the tools of the user.
pub fn web_search_declaration() -> FunctionDeclaration {
    parse_declaration(DECLARATION)
}

fn parse_declaration(declaration: &str) -> FunctionDeclaration {
    serde_yaml_ng::from_str(declaration).expect("a valid declaration")
}

/// Gives the model the options of the provider used now, which can change at any time.
pub fn describe_web_search(functions: &mut [FunctionDeclaration], settings: &SearchSettings) {
    let Some(provider) = search_provider(settings) else {
        return;
    };
    for function in functions.iter_mut().filter(|v| v.name == WEB_SEARCH) {
        *function = api(provider).declaration(settings);
    }
}

pub async fn eval_web_search(
    tools: &Shared<ToolSettings>,
    search: &Shared<SearchSettings>,
    arguments: &Value,
) -> Result<Value> {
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
    let (request, max_results) = read_request(api, &settings, arguments)?;
    let reply = send(api.name, &url, &key, &request.body).await?;
    let Found {
        answer,
        mut results,
    } = (api.read)(&reply);
    results.truncate(max_results);
    let answer_chars = answer.as_ref().map_or(0, |v| v.chars().count());
    let max_chars = tools.read().max_tool_output_chars;
    shorten(&mut results, max_chars.saturating_sub(answer_chars));

    let mut notes = request.notes;
    if results.is_empty() && answer.is_none() {
        notes.push("Nothing was found: try other words, or fewer filters".into());
    }
    let mut output = json!({"provider": api.name});
    if let Some(answer) = answer {
        output["answer"] = answer.into();
    }
    output["results"] = json!(results);
    if !notes.is_empty() {
        output["note"] = notes.join(". ").into();
    }
    Ok(output)
}

fn read_request(
    api: &Api,
    settings: &SearchSettings,
    arguments: &Value,
) -> Result<(Request, usize)> {
    let mut arguments = read_arguments(&api.declaration(settings), arguments)?;
    if !arguments.contains_key("query") {
        bail!("Missing required parameter `query` for web_search");
    }
    check_dates(&arguments)?;
    let max_results = arguments.get("max_results").and_then(|v| v.as_i64());
    let max_results = max_results.unwrap_or(DEFAULT_RESULTS).clamp(1, MAX_RESULTS);
    arguments.insert("max_results".into(), max_results.into());
    let mut request = Request::new(api, arguments);
    (api.complete)(settings, &mut request)?;
    Ok((request, max_results as usize))
}

async fn send(name: &str, url: &str, key: &str, body: &Map<String, Value>) -> Result<Value> {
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

/// Each provider has its own shape. The details say which option is wrong.
fn error_message(reply: &Value) -> Option<String> {
    let details = [&reply["error"]["details"], &reply["detail"]];
    let details = details.iter().filter_map(|v| v.as_array()).flatten();
    let details = details.filter_map(|v| v["message"].as_str().or(v["msg"].as_str()));
    let details: Vec<_> = details.collect();
    if !details.is_empty() {
        return Some(details.join(". "));
    }
    // Staan's, one for each option that is wrong.
    if let Some(list) = reply["message"].as_array() {
        let list: Vec<_> = list.iter().filter_map(|v| v.as_str()).collect();
        if !list.is_empty() {
            return Some(list.join(". "));
        }
    }
    let paths = ["/error/message", "/detail/error", "/detail", "/message"];
    let mut messages = paths.iter().filter_map(|v| reply.pointer(v)?.as_str());
    messages.next().map(|v| v.to_string())
}

/// Makes them fit together. Short ones leave their place to the others.
fn shorten(results: &mut [SearchResult], max_chars: usize) {
    let mut by_length: Vec<_> = results.iter_mut().map(|v| &mut v.content).collect();
    by_length.sort_by_key(|v| v.len());
    let mut left = max_chars;
    let count = by_length.len();
    for (i, content) in by_length.into_iter().enumerate() {
        let share = left / (count - i);
        if let Some((end, _)) = content.char_indices().nth(share) {
            content.truncate(end);
            content.push('…');
        }
        left = left.saturating_sub(content.chars().count());
    }
}

fn read_results(
    list: &Value,
    title: &str,
    date: &str,
    content: impl Fn(&Value) -> Option<String>,
) -> Vec<SearchResult> {
    let items = list.as_array().into_iter().flatten();
    let results = items.filter_map(|v| {
        Some(SearchResult {
            title: v[title].as_str().unwrap_or_default().to_string(),
            url: v["url"].as_str()?.to_string(),
            content: content(v).unwrap_or_default(),
            date: v[date].as_str().map(|v| v.to_string()),
        })
    });
    results.collect()
}

#[cfg(test)]
mod tests {
    use super::{
        Api, SearchResult, TEST_KEY, api, describe_web_search, error_message, eval_web_search,
        read_request, search_provider, shorten, web_search_declaration, web_search_title,
    };
    use crate::config::settings::{SearchClient, SearchProvider, SearchSettings, Shared};

    use serde_json::{Value, json};

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    const VARIABLES: [&str; 3] = ["TAVILY_API_KEY", "LINKUP_API_KEY", "STAAN_API_KEY"];

    /// What would be sent, and the notes for the model.
    pub fn body_of(api: &Api, arguments: Value) -> (Value, Vec<String>) {
        let request = read_request(api, &SearchSettings::default(), &arguments);
        let (request, _) = request.unwrap();
        (Value::Object(request.body), request.notes)
    }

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
            {"title": "A", "url": "https://a.test", "content": "About A", "date": "2026-01-02"},
            {"title": "B", "url": "https://b.test", "content": "About B"},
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
                json!({"query": "rust", "max_results": 2}),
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
        assert_eq!(
            message(
                json!({"error": {"message": "Validation failed", "details": [
                    {"field": "depth", "message": "depth is wrong"},
                ]}})
            )
            .as_deref(),
            Some("depth is wrong")
        );
        assert_eq!(
            message(json!({"detail": [{"msg": "c"}]})).as_deref(),
            Some("c")
        );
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

    #[tokio::test]
    async fn search_provider_prefers_linkup_with_linkup_only_keys() {
        with_keys(&["LINKUP_API_KEY"], async {
            assert_eq!(
                search_provider(&SearchSettings::default()),
                Some(SearchProvider::Linkup)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn search_provider_prefers_linkup_with_linkup_and_tavily_keys() {
        let chosen = |provider| SearchSettings {
            provider,
            ..Default::default()
        };
        with_keys(&["LINKUP_API_KEY", "TAVILY_API_KEY"], async {
            assert_eq!(search_provider(&chosen(None)), Some(SearchProvider::Linkup));
            // An explicit user choice still wins.
            let tavily = Some(SearchProvider::Tavily);
            assert_eq!(search_provider(&chosen(tavily)), tavily);
        })
        .await;
    }

    // OBJ-4 edge cases below
    #[tokio::test]
    async fn search_provider_prefers_linkup_with_all_three_keys() {
        with_keys(
            &["LINKUP_API_KEY", "TAVILY_API_KEY", "STAAN_API_KEY"],
            async {
                assert_eq!(
                    search_provider(&SearchSettings::default()),
                    Some(SearchProvider::Linkup)
                );
            },
        )
        .await;
    }

    #[tokio::test]
    async fn search_provider_prefers_linkup_with_linkup_and_staan_keys() {
        with_keys(&["LINKUP_API_KEY", "STAAN_API_KEY"], async {
            assert_eq!(
                search_provider(&SearchSettings::default()),
                Some(SearchProvider::Linkup)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn search_provider_explicit_choice_wins_with_multiple_keys() {
        with_keys(&["LINKUP_API_KEY", "TAVILY_API_KEY"], async {
            let settings = SearchSettings {
                provider: Some(SearchProvider::Tavily),
                ..Default::default()
            };
            assert_eq!(search_provider(&settings), Some(SearchProvider::Tavily));
            let settings = SearchSettings {
                provider: Some(SearchProvider::Staan),
                ..Default::default()
            };
            assert_eq!(search_provider(&settings), Some(SearchProvider::Staan));
        })
        .await;
    }

    #[test]
    fn the_reasons_of_staan_are_shown() {
        let refused = json!({
            "message": ["offset must be a factor of 10", "count must be equal to 10"],
            "error": "Bad Request", "statusCode": 400,
        });
        let shown = error_message(&refused);
        let expected = "offset must be a factor of 10. count must be equal to 10";
        assert_eq!(shown.as_deref(), Some(expected));
        let unknown = json!({"code": "INVALID_CREDENTIALS", "message": "Unknown API key"});
        assert_eq!(error_message(&unknown).as_deref(), Some("Unknown API key"));
    }

    #[test]
    fn the_user_sees_who_is_asked() {
        let settings = SearchSettings {
            provider: Some(SearchProvider::Linkup),
            ..Default::default()
        };
        assert_eq!(web_search_title(&settings), "Linkup web_search");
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
    fn long_results_share_what_the_short_ones_leave() {
        let shortened = |contents: &[&str], max| {
            let results = contents.iter().map(|v| SearchResult {
                title: String::new(),
                url: String::new(),
                content: v.to_string(),
                date: None,
            });
            let mut results: Vec<_> = results.collect();
            shorten(&mut results, max);
            results.into_iter().map(|v| v.content).collect::<Vec<_>>()
        };
        assert_eq!(shortened(&["éééééééééé", "ok"], 10), ["éééééééé…", "ok"]);
        assert_eq!(shortened(&["aaaa", "bb"], 10), ["aaaa", "bb"]);
        assert_eq!(
            shortened(&["aaaaaa", "bbbbbb"], 6),
            ["aaa…", "bb…"].map(|v| v.to_string())
        );
        assert!(shortened(&[], 10).is_empty());
    }

    #[test]
    fn every_option_the_model_is_told_about_is_used() {
        for provider in SearchProvider::ALL {
            let api = api(provider);
            let declaration = api.declaration(&SearchSettings::default());
            assert_eq!(declaration.name, "web_search");
            let source = match provider {
                SearchProvider::Tavily => include_str!("tavily.rs"),
                SearchProvider::Linkup => include_str!("linkup.rs"),
                SearchProvider::Staan => include_str!("staan.rs"),
            };
            for name in declaration.parameters.properties.unwrap().keys() {
                let is_used = source.contains(&format!("(\"{name}\""));
                // Cut here for the providers that cannot.
                assert!(is_used || name == "max_results", "{}: {name}", api.name);
            }
        }
    }

    #[tokio::test]
    async fn the_model_is_told_the_options_of_the_provider_used() {
        let described = |settings: &SearchSettings| {
            let mut functions = [web_search_declaration()];
            describe_web_search(&mut functions, settings);
            let [function] = functions;
            let names = function.parameters.properties.unwrap();
            names.keys().cloned().collect::<Vec<_>>()
        };
        with_keys(&["LINKUP_API_KEY"], async {
            let mut settings = SearchSettings::default();
            assert!(described(&settings).contains(&"max_tokens_per_result".to_string()));
            settings.provider = Some(SearchProvider::Tavily);
            assert!(described(&settings).contains(&"topic".to_string()));
        })
        .await;
        with_keys(&[], async {
            assert_eq!(
                described(&SearchSettings::default()),
                ["query", "max_results"]
            );
        })
        .await;
    }
}

//! `web_fetch`: reads one page. Never from this machine or its network, whose services trust
//! whoever can reach them.
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::{FileSettings, Shared, ToolSettings};
use crate::infra::sys::read_response;

use anyhow::{Context, Result, bail};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use serde_json::{Value, json};

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

pub const WEB_FETCH: &str = "web_fetch";
const DECLARATION: &str = include_str!("../../../assets/harness/tools/web_fetch.yaml");
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BYTES: u64 = 10_000_000;
const MAX_REDIRECTS: usize = 5;
/// An address is also a way to send something out.
const MAX_URL_CHARS: usize = 1000;
const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; penpen/",
    env!("CARGO_PKG_VERSION"),
    ")"
);

pub fn web_fetch_declaration() -> FunctionDeclaration {
    serde_yaml_ng::from_str(DECLARATION).expect("a valid declaration")
}

pub async fn eval_web_fetch(
    tools: &Shared<ToolSettings>,
    files: &Shared<FileSettings>,
    arguments: &Value,
) -> Result<Value> {
    let url = arguments["url"].as_str().unwrap_or_default().trim();
    if url.is_empty() {
        bail!("Missing required parameter `url` for {WEB_FETCH}");
    }
    let offset = match &arguments["offset"] {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_u64(),
    };
    let url = check_url(url)?;
    // The line that shows the call cuts long ones.
    crate::domain::ui_port::note(crate::domain::ui_port::Kind::Dim, &format!("GET {url}"));
    let client = Client::builder()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .dns_resolver(Arc::new(PublicResolver))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.error("too many redirections");
            }
            match check_host(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(err) => attempt.error(err.to_string()),
            }
        }))
        .build()?;
    let loaders = files.read().loaders.clone();
    let response = client.get(url.clone()).send().await;
    let response = response.with_context(|| format!("Unable to read {url}"))?;
    let final_url = response.url().to_string();
    if response.content_length().is_some_and(|v| v > MAX_BYTES) {
        bail!("{url} is too big to read");
    }
    let (text, _) = read_response(response, &loaders, url.as_str(), false).await?;
    let max_chars = tools.read().max_tool_output_chars;
    Ok(page(
        &final_url,
        &text,
        offset.unwrap_or(0) as usize,
        max_chars,
    ))
}

fn page(url: &str, text: &str, offset: usize, max_chars: usize) -> Value {
    let text = tidy(text);
    let total = text.chars().count();
    let part: String = text.chars().skip(offset).take(max_chars).collect();
    let end = offset.saturating_add(part.chars().count());
    let mut output = json!({"url": url, "content": part});
    if total == 0 {
        output["note"] = "The page has no text: it may be built by JavaScript".into();
    } else if offset >= total {
        output["note"] = format!("The page only has {total} characters").into();
    } else if end < total {
        output["note"] =
            format!("Cut at {end} of {total} characters. To go on: `offset` {end}").into();
    }
    output
}

/// Pages come with a lot of space around lists and menus.
fn tidy(text: &str) -> String {
    let mut lines: Vec<String> = vec![];
    for line in text.trim().lines() {
        let line = match line.split_once("- ") {
            Some((indent, item)) if indent.trim().is_empty() => {
                format!("{indent}- {}", item.trim_start())
            }
            _ => line.to_string(),
        };
        let line = line.trim_end();
        if !line.is_empty() || lines.last().is_some_and(|v| !v.is_empty()) {
            lines.push(line.to_string());
        }
    }
    lines.join("\n")
}

fn check_url(text: &str) -> Result<Url> {
    if text.chars().count() > MAX_URL_CHARS {
        bail!("The address has more than {MAX_URL_CHARS} characters");
    }
    let url = Url::parse(text).with_context(|| format!("`{text}` is not a full address"))?;
    check_host(&url)?;
    Ok(url)
}

/// Names are checked once resolved.
fn check_host(url: &Url) -> Result<()> {
    if !["http", "https"].contains(&url.scheme()) {
        bail!("Only http and https addresses can be read");
    }
    // `Url` writes numbers such as 2130706433 or 127.1 as the addresses they are.
    let host = url.host_str().unwrap_or_default();
    let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() else {
        return Ok(());
    };
    if !is_public(ip) {
        bail!("{ip} is on this machine or its network, which cannot be read");
    }
    Ok(())
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4() {
            // Also `::1` and `::`.
            Some(ip) => is_public_v4(ip),
            None => !(ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_multicast()),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    let is_shared = a == 100 && (64..128).contains(&b);
    !(a == 0
        || is_shared
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast())
}

/// What is checked is what is connected to, whatever the name says a moment later.
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_string();
            let found = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|v| is_public(v.ip())).collect();
            if public.is_empty() {
                let error = format!("{host} is on this machine or its network");
                return Err(error.into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{check_url, eval_web_fetch, is_public, page, tidy};

    use serde_json::json;

    #[test]
    fn only_public_addresses_are_read() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "100.128.0.1", "172.32.0.1", "2606:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for url in [
            "http://127.1/",
            "http://2130706433/",
            "http://[::1]:80/",
            "file:///etc/hosts",
            "docs.rs",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
        assert!(check_url(&format!("https://a.test/{}", "x".repeat(1000))).is_err());
        assert!(check_url("https://docs.rs/reedline").is_ok());
    }

    #[tokio::test]
    async fn a_name_of_this_machine_is_refused() {
        let arguments = json!({"url": "http://localhost:1/"});
        let (tools, files) = (Default::default(), Default::default());
        let error = eval_web_fetch(&tools, &files, &arguments)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("on this machine"),
            "{error:#}"
        );
    }

    #[test]
    fn the_empty_space_of_a_page_is_left_out() {
        let text = " \nTitle   \n  \n \n\n-      item\n    code - x\n";
        assert_eq!(tidy(text), "Title\n\n- item\n    code - x");
    }

    #[test]
    fn a_long_page_is_read_in_parts() {
        let first = page("u", "ééééé", 0, 3);
        assert_eq!(first["content"], "ééé");
        assert!(first["note"].as_str().unwrap().contains("`offset` 3"));
        assert_eq!(
            page("u", "ééééé", 3, 3),
            json!({"url": "u", "content": "éé"})
        );
        assert!(
            page("u", "ab", 5, 3)["note"]
                .as_str()
                .unwrap()
                .contains("only has 2")
        );
        assert!(
            page("u", " ", 0, 3)["note"]
                .as_str()
                .unwrap()
                .contains("JavaScript")
        );
    }
}

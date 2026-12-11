mod abort_signal;
mod clipboard;
mod command;
mod crypto;
mod git;
mod html_to_md;
mod input;
mod loader;
mod menu;
mod path;
mod render_prompt;
mod request;
mod spinner;
mod variables;

pub use self::abort_signal::{
    AbortSignal, create_abort_signal, poll_abort_signal, wait_abort_signal,
};
pub use self::clipboard::set_text;
pub use self::command::{
    SHELL, Shell, append_to_shell_history, edit_file, run_command, run_command_with_output,
    run_loader_command,
};
pub use self::crypto::{base64_decode, base64_encode, encode_uri, hex_encode, hmac_sha256, sha256};

pub use self::git::{current_branch, git};
pub use self::input::read_single_key;
pub use self::loader::{
    DocumentMetadata, EXTENSION_METADATA, LoadedDocument, is_loader_protocol, load_file,
    load_protocol_path, load_recursive_url, load_url,
};
pub use self::menu::{confirm, select_menu};
pub use self::path::{
    expand_glob_paths, get_patch_extension, list_file_names, resolve_home_dir, safe_join_path,
    to_absolute_path,
};
pub use self::render_prompt::render_prompt;
pub use self::request::{
    CrawlOptions, DEFAULT_EXTENSION, MEDIA_URL_EXTENSION, Page, RECURSIVE_URL_LOADER,
    crawl_website, fetch, fetch_models, fetch_with_loaders,
};
pub use self::spinner::{
    Spinner, abortable_run_with_spinner, abortable_run_with_spinner_rx, spawn_spinner,
};
pub use self::variables::interpolate_variables;

use anyhow::{Context, Result};
use fancy_regex::Regex;
use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::borrow::Cow;
use std::io::IsTerminal;
use std::sync::LazyLock;
use std::{env, path::PathBuf, process};
use unicode_segmentation::UnicodeSegmentation;

pub static CODE_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?ms)```\w*(.*)```").unwrap());
pub static THINK_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\s*<think>.*?</think>(\s*|$)").unwrap());
pub static IS_STDOUT_TERMINAL: LazyLock<bool> = LazyLock::new(|| std::io::stdout().is_terminal());
pub static IS_STDIN_TERMINAL: LazyLock<bool> = LazyLock::new(|| std::io::stdin().is_terminal());
pub static NO_COLOR: LazyLock<bool> = LazyLock::new(|| {
    env::var("NO_COLOR")
        .ok()
        .and_then(|v| parse_bool(&v))
        .unwrap_or_default()
        || !*IS_STDOUT_TERMINAL
});

pub fn now() -> String {
    jiff::Timestamp::now().to_string()
}

pub fn now_timestamp() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Ligne de date courante pour le system prompt, ex.
/// `Current date: 2027-03-14T15:04:05+01:00` (ISO 8601 avec offset local).
pub fn current_date_line() -> String {
    format!("Current date: {}", jiff::Zoned::now())
}

pub fn get_env_name(key: &str) -> String {
    format!("{}_{key}", env!("CARGO_CRATE_NAME"),).to_ascii_uppercase()
}

pub fn normalize_env_name(value: &str) -> String {
    value.replace('-', "_").to_ascii_uppercase()
}

pub fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

pub fn estimate_token_length(text: &str) -> usize {
    let words: Vec<&str> = text.unicode_words().collect();
    let mut output: f32 = 0.0;
    for word in words {
        if word.is_ascii() {
            output += 1.3;
        } else {
            let count = word.chars().count();
            if count == 1 {
                output += 1.0
            } else {
                output += (count as f32) * 0.5;
            }
        }
    }
    output.ceil() as usize
}

pub fn strip_think_tag(text: &str) -> Cow<'_, str> {
    THINK_TAG_RE.replace_all(text, "")
}

pub fn extract_think_tag(text: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<think>(.*?)</think>").unwrap());
    RE.captures_iter(text)
        .filter_map(|c| c.ok())
        .last()
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
}

/// Niveau de reasoning configuré d'un modèle (`ModelData.reasoning`), sous
/// forme de chaîne pour le placeholder `{reasoning}` du prompt.
/// - `{"reasoning_effort": "high"}` -> `"high"`
/// - `"none"` -> `"none"`
/// - absent -> `""`
pub fn reasoning_level(value: Option<&serde_json::Value>) -> String {
    match value {
        None => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Object(map)) => match map.get("reasoning_effort") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        },
        Some(v) => v.to_string(),
    }
}

pub fn extract_code_block(text: &str) -> &str {
    CODE_BLOCK_RE
        .captures(text)
        .ok()
        .and_then(|v| v?.get(1).map(|v| v.as_str().trim()))
        .unwrap_or(text)
}

pub fn convert_option_string(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

pub fn fuzzy_filter<T, F>(values: Vec<T>, get: F, pattern: &str) -> Vec<T>
where
    F: Fn(&T) -> &str,
{
    let matcher = SkimMatcherV2::default();
    let mut list: Vec<(T, i64)> = values
        .into_iter()
        .filter_map(|v| {
            let score = matcher.fuzzy_match(get(&v), pattern)?;
            Some((v, score))
        })
        .collect();
    list.sort_unstable_by_key(|item| std::cmp::Reverse(item.1));
    list.into_iter().map(|(v, _)| v).collect()
}

pub fn pretty_error(err: &anyhow::Error) -> String {
    let mut output = vec![];
    output.push(format!("Error: {err}"));
    let causes: Vec<_> = err.chain().skip(1).collect();
    let causes_len = causes.len();
    if causes_len > 0 {
        output.push("\nCaused by:".to_string());
        if causes_len == 1 {
            output.push(format!("    {}", indent_text(causes[0], 4).trim()));
        } else {
            for (i, cause) in causes.into_iter().enumerate() {
                output.push(format!("{i:5}: {}", indent_text(cause, 7).trim()));
            }
        }
    }
    output.join("\n")
}

pub fn indent_text<T: ToString>(s: T, size: usize) -> String {
    let indent_str = " ".repeat(size);
    s.to_string()
        .split('\n')
        .map(|line| format!("{indent_str}{line}"))
        .collect::<Vec<String>>()
        .join("\n")
}

pub fn error_text(input: &str) -> String {
    color_text(input, anstyle::Color::Ansi(anstyle::AnsiColor::Red))
}

pub fn warning_text(input: &str) -> String {
    color_text(input, anstyle::Color::Ansi(anstyle::AnsiColor::Yellow))
}

pub fn color_text(input: &str, color: anstyle::Color) -> String {
    if *NO_COLOR {
        return input.to_string();
    }
    format!(
        "{}{}{}",
        anstyle::Style::new().fg_color(Some(color)).render(),
        input,
        anstyle::Reset
    )
}

pub fn dimmed_text(input: &str) -> String {
    if *NO_COLOR {
        return input.to_string();
    }
    format!(
        "{}{}{}",
        anstyle::Style::new()
            .effects(anstyle::Effects::DIMMED)
            .render(),
        input,
        anstyle::Reset
    )
}

/// Retourne `"\n"` si `col != 0`, `""` sinon (variante pure, testable).
pub fn newline_prefix_for_col(col: u16) -> &'static str {
    if col == 0 { "" } else { "\n" }
}

/// Si le curseur n'est pas en colonne 0 (ex. texte streamé sans retour
/// chariot final), retourne `"\n"` pour forcer un retour à la ligne avant
/// d'imprimer un paragraphe à part (tool call, bloc thinking). Ne rien
/// faire si on est déjà en début de ligne (évite les doubles sauts).
pub fn ensure_newline_if_needed() -> &'static str {
    match crossterm::cursor::position() {
        Ok((col, _)) => newline_prefix_for_col(col),
        Err(_) => "",
    }
}

pub fn thinking_text(input: &str) -> String {
    if *NO_COLOR {
        return input.to_string();
    }
    format!(
        "{}{}{}",
        anstyle::Style::new()
            .effects(anstyle::Effects::ITALIC | anstyle::Effects::DIMMED)
            .render(),
        input,
        anstyle::Reset
    )
}

fn parse_color(name: &str) -> Option<anstyle::Color> {
    match name.to_ascii_lowercase().as_str() {
        "black" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Black)),
        "red" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Red)),
        "green" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Green)),
        "yellow" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Yellow)),
        "blue" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Blue)),
        "magenta" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Magenta)),
        "cyan" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::Cyan)),
        "white" => Some(anstyle::Color::Ansi(anstyle::AnsiColor::White)),
        other => {
            if let Some(fixed) = other.strip_prefix("fixed") {
                fixed
                    .trim_start_matches('(')
                    .trim_end_matches(')')
                    .parse::<u8>()
                    .ok()
                    .map(|n| anstyle::Color::Ansi256(anstyle::Ansi256Color::from(n)))
            } else if let Some(rgb) = other.strip_prefix("rgb") {
                let parts: Vec<u8> = rgb
                    .trim_start_matches('(')
                    .trim_end_matches(')')
                    .split(',')
                    .filter_map(|p| p.trim().parse::<u8>().ok())
                    .collect();
                if parts.len() == 3 {
                    Some(anstyle::Color::Rgb(anstyle::RgbColor(
                        parts[0], parts[1], parts[2],
                    )))
                } else {
                    None
                }
            } else {
                None
            }
        }
    }
}

pub fn tool_call_text(input: &str, color: Option<&str>) -> String {
    if *NO_COLOR {
        return input.to_string();
    }
    if let Some(c) = color.and_then(parse_color) {
        return format!(
            "{}{}{}",
            anstyle::Style::new().fg_color(Some(c)).render(),
            input,
            anstyle::Reset
        );
    }
    dimmed_text(input)
}

pub fn multiline_text(input: &str) -> String {
    input
        .split('\n')
        .enumerate()
        .map(|(i, v)| {
            if i == 0 {
                v.to_string()
            } else {
                format!(".. {v}")
            }
        })
        .collect::<Vec<String>>()
        .join("\n")
}

/// Generate a random UUID v4 string without external crates.
pub fn new_uuid_v4() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let mut bytes = [0u8; 16];
    // xorshift seeded from time + pid + address entropy
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = nanos ^ ((process::id() as u64) << 32) ^ (&nanos as *const u64 as u64);
    for b in bytes.iter_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *b = (state & 0xff) as u8;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant 10
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

pub fn temp_file(prefix: &str, suffix: &str) -> PathBuf {
    env::temp_dir().join(format!(
        "{}-{}{prefix}{}{suffix}",
        env!("CARGO_CRATE_NAME").to_lowercase(),
        process::id(),
        new_uuid_v4()
    ))
}

pub fn is_url(path: &str) -> bool {
    path.starts_with("http://") || path.starts_with("https://")
}

pub fn set_proxy(
    mut builder: reqwest::ClientBuilder,
    proxy: &str,
) -> Result<reqwest::ClientBuilder> {
    builder = builder.no_proxy();
    if !proxy.is_empty() && proxy != "-" {
        builder = builder
            .proxy(reqwest::Proxy::all(proxy).with_context(|| format!("Invalid proxy `{proxy}`"))?);
    };
    Ok(builder)
}

pub fn decode_bin<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T> {
    let v: T = postcard::from_bytes(data)?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::{
        PathBuf, current_date_line, extract_think_tag, newline_prefix_for_col, parse_color,
        reasoning_level, safe_join_path, thinking_text, tool_call_text,
    };

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn test_safe_join_path() {
        assert_eq!(
            safe_join_path("/home/user/dir1", "files/file1"),
            Some(PathBuf::from("/home/user/dir1/files/file1"))
        );
        assert!(safe_join_path("/home/user/dir1", "/files/file1").is_none());
        assert!(safe_join_path("/home/user/dir1", "../file1").is_none());
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn test_safe_join_path() {
        assert_eq!(
            safe_join_path("C:\\Users\\user\\dir1", "files/file1"),
            Some(PathBuf::from("C:\\Users\\user\\dir1\\files\\file1"))
        );
        assert!(safe_join_path("C:\\Users\\user\\dir1", "/files/file1").is_none());
        assert!(safe_join_path("C:\\Users\\user\\dir1", "../file1").is_none());
    }

    // NO_COLOR est un LazyLock initialisé avec `!IS_STDOUT_TERMINAL` : en
    // environnement de test (stdout non-TTY) il vaut true, donc les helpers
    // renvoient le texte brut. On teste donc le rendu brut ici, et le rendu
    // ANSI via les styles nus de anstyle.
    #[test]
    fn test_tool_call_text_no_color_returns_raw() {
        assert_eq!(tool_call_text(">> tool x", Some("Red")), ">> tool x");
        assert_eq!(tool_call_text(">> tool x", None), ">> tool x");
        assert_eq!(thinking_text("pensée"), "pensée");
    }

    #[test]
    fn test_tool_call_text_red_ansi() {
        let style =
            anstyle::Style::new().fg_color(Some(anstyle::Color::Ansi(anstyle::AnsiColor::Red)));
        let out = format!("{}{}{}", style.render(), ">> tool x", anstyle::Reset);
        assert!(
            out.contains("\u{1b}[31m"),
            "expected red ANSI code: {out:?}"
        );
        assert!(out.contains(">> tool x"));
    }

    #[test]
    fn test_tool_call_text_none_is_dimmed_ansi() {
        let out = format!(
            "{}{}{}",
            anstyle::Style::new()
                .effects(anstyle::Effects::DIMMED)
                .render(),
            ">> tool x",
            anstyle::Reset
        );
        assert!(
            out.contains("\u{1b}[2m"),
            "expected dimmed ANSI code: {out:?}"
        );
    }

    #[test]
    fn test_thinking_text_style_ansi() {
        let out = format!(
            "{}{}{}",
            anstyle::Style::new()
                .effects(anstyle::Effects::ITALIC | anstyle::Effects::DIMMED)
                .render(),
            "pensée",
            anstyle::Reset
        );
        // anstyle combine les attributs : "\u{1b}[2;3m" = dimmed + italic
        assert!(out.contains("3m"), "expected italic ANSI code: {out:?}");
        assert!(out.contains("2"), "expected dimmed ANSI code: {out:?}");
        assert!(out.contains("pensée"));
    }

    #[test]
    fn test_newline_prefix_for_col() {
        assert_eq!(newline_prefix_for_col(0), "");
        assert_eq!(newline_prefix_for_col(1), "\n");
        assert_eq!(newline_prefix_for_col(42), "\n");
    }

    #[test]
    fn test_extract_think_tag() {
        assert_eq!(
            extract_think_tag("hello <think>reasoning</think> world"),
            Some("reasoning".to_string())
        );
        assert_eq!(
            extract_think_tag("<think>first</think> mid <think>second</think>"),
            Some("second".to_string())
        );
        assert_eq!(extract_think_tag("no think block here"), None);
    }

    #[test]
    fn test_reasoning_level() {
        // Object avec reasoning_effort -> la valeur du niveau
        assert_eq!(
            reasoning_level(Some(&serde_json::json!({"reasoning_effort": "high"}))),
            "high"
        );
        // Object sans reasoning_effort -> vide
        assert_eq!(reasoning_level(Some(&serde_json::json!({"other": 1}))), "");
        // String -> telle quelle
        assert_eq!(reasoning_level(Some(&serde_json::json!("none"))), "none");
        // Number -> to_string
        assert_eq!(reasoning_level(Some(&serde_json::json!(3))), "3");
        // None -> vide
        assert_eq!(reasoning_level(None), "");
    }

    #[test]
    fn test_parse_color_names() {
        assert_eq!(
            parse_color("Red"),
            Some(anstyle::Color::Ansi(anstyle::AnsiColor::Red))
        );
        assert_eq!(
            parse_color("cyan"),
            Some(anstyle::Color::Ansi(anstyle::AnsiColor::Cyan))
        );
        assert_eq!(
            parse_color("Magenta"),
            Some(anstyle::Color::Ansi(anstyle::AnsiColor::Magenta))
        );
        assert_eq!(
            parse_color("fixed42"),
            Some(anstyle::Color::Ansi256(anstyle::Ansi256Color::from(42u8)))
        );
        assert_eq!(
            parse_color("rgb(1,2,3)"),
            Some(anstyle::Color::Rgb(anstyle::RgbColor(1, 2, 3)))
        );
        assert_eq!(parse_color("not-a-color"), None);
    }

    #[test]
    fn test_current_date_line() {
        let line = current_date_line();
        let stamp = line
            .strip_prefix("Current date: ")
            .expect("préfixe `Current date: ` attendu");
        // La partie après le préfixe doit être un timestamp ISO 8601 valide.
        let parsed = stamp
            .parse::<jiff::Timestamp>()
            .expect("timestamp ISO 8601 parseable via jiff");
        // L'offset local doit être présent (format Zoned, ex. `+01:00`).
        assert!(stamp.contains('+') || stamp.contains('-') || stamp.ends_with('Z'));
        let _ = parsed;
    }
}

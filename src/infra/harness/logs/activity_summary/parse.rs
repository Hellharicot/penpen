use serde_json::Value;

pub(super) fn non_empty_or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

pub(super) fn safe_int(value: &str) -> u64 {
    value.trim().parse::<u64>().unwrap_or(0)
}

pub(super) fn safe_float(value: &str) -> f64 {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

pub(super) fn pct(part: u64, whole: u64) -> f64 {
    if whole > 0 {
        part as f64 / whole as f64 * 100.0
    } else {
        0.0
    }
}

pub(super) fn round1(value: f64) -> f64 {
    let scaled = value * 10.0;
    if !scaled.is_finite() {
        return value;
    }
    scaled.round_ties_even() / 10.0
}

pub(super) fn round6(value: f64) -> f64 {
    let scaled = value * 1_000_000.0;
    if !scaled.is_finite() {
        return value;
    }
    scaled.round_ties_even() / 1_000_000.0
}

/// Replaces C0/C1 control characters (including ESC/OSC) so terminal output stays safe.
pub(super) fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\n' | '\r' | '\t') {
            out.push(' ');
        } else if matches!(ch, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}') {
            out.push('\u{fffd}');
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn flatten(text: &str, limit: usize) -> String {
    let clean = sanitize_text(text);
    let flat = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let mut out: String = flat.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Returns the error message from a `tool_result` preview, or `None` if ok.
///
/// `tool_result` rows store `preview(&result.output, 200)` which may truncate
/// a JSON object mid-string, so both complete JSON and truncated forms are handled.
pub(super) fn extract_tool_error(detail: &str) -> Option<String> {
    let stripped = detail.trim_start();
    if !stripped.starts_with('{') {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(stripped) {
        return match parsed {
            Value::Object(map) => map.get("error").map(|err| match err {
                Value::String(s) => s.clone(),
                other => format_json_spaced(other),
            }),
            _ => None,
        };
    }
    extract_truncated_json_error(stripped)
}

/// Formats JSON with `", "` and `": "` separators to match Python's `json.dumps`.
fn format_json_spaced(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(format_json_spaced).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    let key = serde_json::to_string(k).unwrap_or_default();
                    format!("{key}: {}", format_json_spaced(v))
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Matches `^\s*\{\s*"error"\s*:\s*"((?:[^"\\]|\\.)*)` without a regex dependency.
fn extract_truncated_json_error(stripped: &str) -> Option<String> {
    let rest = stripped.strip_prefix('{')?.trim_start();
    let rest = rest.strip_prefix("\"error\"")?.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;

    let mut raw = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => break,
            '\\' => {
                // Match `\\.` — stop before a dangling backslash at the truncation boundary.
                let Some(escaped) = chars.next() else {
                    break;
                };
                raw.push('\\');
                raw.push(escaped);
            }
            other => raw.push(other),
        }
    }
    let quoted = format!("\"{raw}\"");
    serde_json::from_str::<String>(&quoted)
        .ok()
        .or_else(|| Some(raw.replace("\\\"", "\"").replace("\\n", " ")))
}

pub(super) fn parse_rss(detail: &str) -> Option<(String, u64)> {
    let trimmed = detail.trim();
    let (label, rest) = trimmed.rsplit_once(':')?;
    let kb_str = rest.trim();
    if kb_str.is_empty() || !kb_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let kb = kb_str.parse::<u64>().ok()?;
    Some((label.trim().to_string(), kb))
}

pub(super) fn fmt_duration(seconds: Option<i64>) -> String {
    let Some(secs_total) = seconds else {
        return "n/a".to_string();
    };
    if secs_total < 0 {
        return format!("{secs_total}s");
    }
    let hours = secs_total / 3600;
    let rem = secs_total % 3600;
    let minutes = rem / 60;
    let secs = rem % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m{secs:02}s")
    } else if minutes > 0 {
        format!("{minutes}m{secs:02}s")
    } else {
        format!("{secs}s")
    }
}

pub(super) fn fmt_int(value: u64) -> String {
    let s = value.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// Matches only the exact informational notice emitted by `blackboard.rs` when a
/// phase document does not exist yet (not arbitrary tool errors containing the phrase).
pub(super) fn is_not_created_yet(err: &str) -> bool {
    let trimmed = err.trim();
    trimmed.starts_with('`')
        && (trimmed
            .contains("` has not been created yet — it will be created automatically on entering ")
            || trimmed.contains(
                "` has not been created yet — it is initialized automatically on entering ",
            ))
}

pub(super) fn parse_round_number(detail: &str) -> Option<u64> {
    let rest = detail.trim_start().strip_prefix("round ")?;
    let digits = rest.split([',', ' ']).next()?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()
}

/// Parses `from <before> to <after> tokens` from a `compress` event detail string.
pub(super) fn parse_compress_detail(detail: &str) -> Option<(u64, u64)> {
    let (_, rest) = detail.split_once("from ")?;
    let (before_str, after_part) = rest.split_once(" to ")?;
    let after_str = after_part.split_whitespace().next().unwrap_or("");
    Some((
        before_str.trim().parse::<u64>().ok()?,
        after_str.trim().parse::<u64>().ok()?,
    ))
}

pub(super) fn fmt_signed_int(value: i64) -> String {
    if value > 0 {
        format!("+{}", fmt_int(value as u64))
    } else if value < 0 {
        format!("-{}", fmt_int(value.unsigned_abs()))
    } else {
        "0".to_string()
    }
}

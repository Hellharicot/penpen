use crate::config::settings::{Shared, ToolSettings};

const MAX_COMMAND_PREVIEW_CHARS: usize = 300;
const MAX_FIELD_PREVIEW_CHARS: usize = 120;
const MAX_DISPLAY_FIELDS: usize = 6;

const DIRECT_SINGLE_KEYS: &[&str] = &["command", "query", "url", "path", "name", "symbol"];
const PRIORITY_KEYS: &[&str] = &[
    "command",
    "path",
    "from",
    "to",
    "query",
    "url",
    "task_id",
    "deliverable",
    "name",
    "symbol",
    "file",
];

pub fn truncate_tool_output_with(output: String, max_chars: usize) -> String {
    match output.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => {
            let omitted = output.chars().count() - max_chars;
            format!(
                "{}\n\n[TRUNCATED: {} characters omitted (limit: {}). Narrow your query or use line ranges.]",
                &output[..byte_idx],
                omitted,
                max_chars
            )
        }
        None => output,
    }
}

pub fn truncate_tool_output(output: String, tools: &Shared<ToolSettings>) -> String {
    let max_chars = tools.read().max_tool_output_chars;
    truncate_tool_output_with(output, max_chars)
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let single = text.replace("\r\n", " ↵ ").replace(['\n', '\r'], " ↵ ");
    match single.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &single[..end]),
        None => single,
    }
}

/// Formats tool arguments for display under the tool name line.
pub fn format_tool_detail(args: &serde_json::Value) -> String {
    match args {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Object(map) if map.is_empty() => String::new(),
        serde_json::Value::Object(map) => {
            if map.len() == 1
                && let Some((key, serde_json::Value::String(val))) = map.iter().next()
                && DIRECT_SINGLE_KEYS.contains(&key.as_str())
            {
                let limit = if key == "command" {
                    MAX_COMMAND_PREVIEW_CHARS
                } else {
                    MAX_FIELD_PREVIEW_CHARS
                };
                return truncate_preview(val, limit);
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by_key(|k| {
                let prio = PRIORITY_KEYS
                    .iter()
                    .position(|p| *p == k.as_str())
                    .unwrap_or(PRIORITY_KEYS.len());
                (prio, k.as_str())
            });
            let mut lines = Vec::new();
            for key in keys.iter().take(MAX_DISPLAY_FIELDS) {
                let val = &map[*key];
                let limit = if key.as_str() == "command" {
                    MAX_COMMAND_PREVIEW_CHARS
                } else {
                    MAX_FIELD_PREVIEW_CHARS
                };
                let rendered = match val {
                    serde_json::Value::String(s) => truncate_preview(s, limit),
                    other => truncate_preview(&other.to_string(), limit),
                };
                lines.push(format!("{key}: {rendered}"));
            }
            if keys.len() > MAX_DISPLAY_FIELDS {
                lines.push(format!("… (+{} more)", keys.len() - MAX_DISPLAY_FIELDS));
            }
            lines.join("\n")
        }
        other => truncate_preview(&other.to_string(), MAX_FIELD_PREVIEW_CHARS),
    }
}

pub fn print_tool_call(name: &str, args: &serde_json::Value) {
    crate::utils::ui::start_line();
    let detail = format_tool_detail(args);
    crate::utils::ui::tool_call(name, &detail);
    // The next block could stick to this line: always leave a blank one.
    crate::utils::ui::text("");
}

#[cfg(test)]
mod tests {
    use super::format_tool_detail;

    use serde_json::json;

    #[test]
    fn formats_command_and_structured_params_for_indented_display() {
        assert_eq!(format_tool_detail(&json!({})), "");
        assert_eq!(
            format_tool_detail(&json!({"command": "rg foo src"})),
            "rg foo src"
        );
        let detail = format_tool_detail(&json!({
            "content": "é\n".repeat(200),
            "path": "src/main.rs"
        }));
        let lines: Vec<&str> = detail.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "path: src/main.rs");
        assert!(lines[1].starts_with("content: ") && lines[1].ends_with('…'));
        assert!(lines[1].chars().count() < 150, "{detail}");
    }
}

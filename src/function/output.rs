use crate::config::settings::{DisplaySettings, Shared, ToolSettings};
use crate::utils::icons::TOOLS;
use crate::utils::{ensure_newline_if_needed, tool_call_text};

use std::io::Write;

const MAX_PREVIEW_CHARS: usize = 120;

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

/// Indented, as it is a part of what the agent is doing.
fn describe_tool_call(name: &str, args: &serde_json::Value) -> String {
    let args = args.to_string();
    let preview = match args.char_indices().nth(MAX_PREVIEW_CHARS) {
        Some((end, _)) => format!("{}…", &args[..end]),
        None => args,
    };
    format!("  {TOOLS} {name} {preview}")
}

pub fn print_tool_call(display: &Shared<DisplaySettings>, name: &str, args: &serde_json::Value) {
    print!("{}", ensure_newline_if_needed());
    println!(
        "{}",
        tool_call_text(
            &describe_tool_call(name, args),
            display.read().tool_color.as_deref()
        )
    );
    // `cursor::position()` is unreliable when stdout is buffered or not a TTY, so the
    // next block could stick to this line: always leave a blank one.
    let _ = std::io::stdout().flush();
    println!();
}

#[cfg(test)]
mod tests {
    use super::{TOOLS, describe_tool_call};

    use serde_json::json;

    #[test]
    fn a_tool_call_is_one_short_line() {
        let line = describe_tool_call("run_read", &json!({"command": "ls"}));
        assert_eq!(line, format!("  {TOOLS} run_read {{\"command\":\"ls\"}}"));
        let line = describe_tool_call("write_file", &json!({"content": "é\n".repeat(200)}));
        assert!(line.ends_with('…') && line.chars().count() < 150, "{line}");
    }
}

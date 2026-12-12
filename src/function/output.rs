use crate::config::settings::{DisplaySettings, Shared, ToolSettings};
use crate::utils::{ensure_newline_if_needed, tool_call_text};

use std::io::Write;

/// Truncates tool outputs to the configured cap
/// (`Conversation::max_tool_output_chars`, default 12,000 characters).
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

/// Prints `>> tool <name> <args>` in the REPL with the configured color
/// (`DisplaySettings::tool_color`, dimmed by default), args truncated to 120 characters.
pub fn print_tool_call(display: &Shared<DisplaySettings>, name: &str, args: &serde_json::Value) {
    let raw = args.to_string();
    let chars: Vec<char> = raw.chars().collect();
    let args_preview = if chars.len() > 120 {
        format!("{}…", chars[..120].iter().collect::<String>())
    } else {
        raw
    };
    // Always on its own line: if the cursor is not in column 0 (e.g. text
    // streamed without a final newline), force a line break.
    print!("{}", ensure_newline_if_needed());
    println!(
        "{}",
        tool_call_text(
            &format!(">> tool {name} {args_preview}"),
            display.read().tool_color.as_deref()
        )
    );
    // Unconditional blank line after the displayed tool call:
    // `cursor::position()` is not enough (buffered stdout / non-TTY /
    // misreported cursor), and the next block (e.g. `<think>`) would stick
    // to the `>> tool ...` line. Explicit flush before the line break to
    // empty any stdout buffer.
    let _ = std::io::stdout().flush();
    println!();
}

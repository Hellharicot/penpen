use crate::config::settings::{DisplaySettings, Shared, ToolSettings};
use crate::utils::{ensure_newline_if_needed, tool_call_text};

use std::io::Write;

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

pub fn print_tool_call(display: &Shared<DisplaySettings>, name: &str, args: &serde_json::Value) {
    let raw = args.to_string();
    let chars: Vec<char> = raw.chars().collect();
    let args_preview = if chars.len() > 120 {
        format!("{}…", chars[..120].iter().collect::<String>())
    } else {
        raw
    };
    print!("{}", ensure_newline_if_needed());
    println!(
        "{}",
        tool_call_text(
            &format!(">> tool {name} {args_preview}"),
            display.read().tool_color.as_deref()
        )
    );
    // `cursor::position()` is unreliable when stdout is buffered or not a TTY, so the
    // next block could stick to this line: always leave a blank one.
    let _ = std::io::stdout().flush();
    println!();
}

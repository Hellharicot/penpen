//! How a past message is shown in the terminal: as the user would have typed it.
use crate::base::{dimmed_text, multiline_text};
use crate::domain::client::{
    MessageContent, MessageContentPart, MessageContentToolCalls, ToolResult,
};

/// `resolve_url_fn` turns an image URL into what the user typed for it.
pub fn render_input(content: &MessageContent, resolve_url_fn: impl Fn(&str) -> String) -> String {
    match content {
        MessageContent::Text(text) => multiline_text(text),
        MessageContent::Array(parts) => render_parts(parts, resolve_url_fn),
        MessageContent::ToolCalls(calls) => render_tool_calls(calls),
    }
}

fn render_parts(parts: &[MessageContentPart], resolve_url_fn: impl Fn(&str) -> String) -> String {
    let files: Vec<String> = parts
        .iter()
        .filter_map(|v| v.as_image_url())
        .map(resolve_url_fn)
        .collect();
    let files = files.join(" ");
    let texts: Vec<&str> = parts.iter().filter_map(|v| v.as_text()).collect();
    if texts.is_empty() {
        return format!(":file {files}");
    }
    let text = format!(" {}", texts.join(" "));
    format!(":file {files} -- {}", multiline_text(&text))
}

fn render_tool_calls(calls: &MessageContentToolCalls) -> String {
    let mut lines = vec![];
    if !calls.text.is_empty() {
        lines.push(calls.text.clone());
    }
    for ToolResult { call, .. } in &calls.tool_results {
        let line = format!("Call {} {}", call.name, call.arguments);
        lines.push(dimmed_text(&line));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::render_input;
    use crate::base::dimmed_text;
    use crate::domain::client::{
        ImageUrl, MessageContent, MessageContentPart, MessageContentToolCalls, ToolCall, ToolResult,
    };

    use serde_json::json;

    fn text_part(text: &str) -> MessageContentPart {
        MessageContentPart::Text { text: text.into() }
    }

    fn image_part(url: &str) -> MessageContentPart {
        MessageContentPart::ImageUrl {
            image_url: ImageUrl { url: url.into() },
        }
    }

    fn tool_calls(text: &str) -> MessageContent {
        let result = |name: &str| {
            let call = ToolCall::new(name.into(), json!({"a": 1}), None);
            ToolResult::new(call, json!("out"))
        };
        let results = vec![result("mine"), result("other")];
        MessageContent::ToolCalls(MessageContentToolCalls::new(results, text.into()))
    }

    #[test]
    fn inputs_are_rendered_for_the_terminal() {
        let render = |content: MessageContent| render_input(&content, |url| format!("<{url}>"));
        let list = vec![
            text_part("a"),
            image_part("u"),
            image_part("v"),
            text_part("b"),
        ];
        assert_eq!(render(MessageContent::Array(list)), ":file <u> <v> --  a b");
        let images = MessageContent::Array(vec![image_part("u")]);
        assert_eq!(render(images), ":file <u>");

        let mine = dimmed_text("Call mine {\"a\":1}");
        let other = dimmed_text("Call other {\"a\":1}");
        assert_eq!(render(tool_calls("x")), format!("x\n{mine}\n{other}"));
    }
}

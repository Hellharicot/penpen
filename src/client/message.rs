use super::Model;
use crate::client::ToolResult;
use crate::utils::{dimmed_text, multiline_text};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Message {
    pub role: MessageRole,
    pub content: MessageContent,
}

impl Default for Message {
    fn default() -> Self {
        Self {
            role: MessageRole::User,
            content: MessageContent::Text(String::new()),
        }
    }
}

impl Message {
    pub fn new(role: MessageRole, content: MessageContent) -> Self {
        Self { role, content }
    }

    /// Puts the system message ahead of this one. Tool calls cannot hold it.
    pub fn merge_system(&mut self, system: MessageContent) {
        if let (Some(mut parts), Some(own_parts)) = (system.to_parts(), self.content.to_parts()) {
            parts.extend(own_parts);
            self.content = MessageContent::Array(parts);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    Assistant,
    User,
    Tool,
}

#[allow(dead_code)]
impl MessageRole {
    pub fn is_system(&self) -> bool {
        matches!(self, MessageRole::System)
    }

    pub fn is_user(&self) -> bool {
        matches!(self, MessageRole::User)
    }

    pub fn is_assistant(&self) -> bool {
        matches!(self, MessageRole::Assistant)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Array(Vec<MessageContentPart>),
    // Note: This type is primarily for convenience and does not exist in OpenAI's API.
    ToolCalls(MessageContentToolCalls),
}

impl MessageContent {
    pub fn render_input(
        &self,
        resolve_url_fn: impl Fn(&str) -> String,
        agent_info: &Option<(String, Vec<String>)>,
    ) -> String {
        match self {
            MessageContent::Text(text) => multiline_text(text),
            MessageContent::Array(parts) => render_parts(parts, resolve_url_fn),
            MessageContent::ToolCalls(calls) => render_tool_calls(calls, agent_info),
        }
    }

    pub fn merge_prompt(&mut self, replace_fn: impl Fn(&str) -> String) {
        match self {
            MessageContent::Text(text) => *text = replace_fn(text),
            MessageContent::Array(parts) if parts.is_empty() => {
                let text = replace_fn("");
                parts.push(MessageContentPart::Text { text });
            }
            MessageContent::Array(parts) => {
                if let MessageContentPart::Text { text } = &mut parts[0] {
                    *text = replace_fn(text);
                }
            }
            MessageContent::ToolCalls(_) => {}
        }
    }

    pub fn to_text(&self) -> String {
        match self {
            MessageContent::Text(text) => text.to_string(),
            MessageContent::Array(parts) => join_texts(parts, "\n\n"),
            MessageContent::ToolCalls(_) => String::new(),
        }
    }

    fn to_parts(&self) -> Option<Vec<MessageContentPart>> {
        match self {
            MessageContent::Text(text) => Some(vec![MessageContentPart::Text {
                text: text.to_string(),
            }]),
            MessageContent::Array(parts) => Some(parts.clone()),
            MessageContent::ToolCalls(_) => None,
        }
    }

    pub fn image_urls(&self) -> impl Iterator<Item = &str> {
        let parts = match self {
            MessageContent::Array(parts) => parts.as_slice(),
            _ => &[],
        };
        parts.iter().filter_map(|v| v.as_image_url())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
}

impl MessageContentPart {
    pub fn as_text(&self) -> Option<&str> {
        match self {
            MessageContentPart::Text { text } => Some(text),
            MessageContentPart::ImageUrl { .. } => None,
        }
    }

    pub fn as_image_url(&self) -> Option<&str> {
        match self {
            MessageContentPart::Text { .. } => None,
            MessageContentPart::ImageUrl { image_url } => Some(&image_url.url),
        }
    }
}

fn join_texts(parts: &[MessageContentPart], separator: &str) -> String {
    let texts: Vec<&str> = parts.iter().filter_map(|v| v.as_text()).collect();
    texts.join(separator)
}

fn render_parts(parts: &[MessageContentPart], resolve_url_fn: impl Fn(&str) -> String) -> String {
    let files: Vec<String> = parts
        .iter()
        .filter_map(|v| v.as_image_url())
        .map(resolve_url_fn)
        .collect();
    let files = files.join(" ");
    if !parts.iter().any(|v| v.as_text().is_some()) {
        return format!(":file {files}");
    }
    let text = format!(" {}", join_texts(parts, " "));
    format!(":file {files} -- {}", multiline_text(&text))
}

fn render_tool_calls(
    calls: &MessageContentToolCalls,
    agent_info: &Option<(String, Vec<String>)>,
) -> String {
    let mut lines = vec![];
    if !calls.text.is_empty() {
        lines.push(calls.text.clone());
    }
    for ToolResult { call, .. } in &calls.tool_results {
        let agent = match agent_info {
            Some((agent, functions)) if functions.contains(&call.name) => format!("{agent} "),
            _ => String::new(),
        };
        let line = format!("Call {agent}{} {}", call.name, call.arguments);
        lines.push(dimmed_text(&line));
    }
    lines.join("\n")
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ImageUrl {
    pub url: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MessageContentToolCalls {
    pub tool_results: Vec<ToolResult>,
    pub text: String,
    pub sequence: bool,
}

impl MessageContentToolCalls {
    pub fn new(tool_results: Vec<ToolResult>, text: String) -> Self {
        Self {
            tool_results,
            text,
            sequence: false,
        }
    }

    pub fn merge(&mut self, tool_results: Vec<ToolResult>, _text: String) {
        self.tool_results.extend(tool_results);
        self.text.clear();
        self.sequence = true;
    }
}

pub fn patch_messages(messages: &mut Vec<Message>, model: &Model) {
    if messages.is_empty() {
        return;
    }
    if let Some(prefix) = model.system_prompt_prefix() {
        add_system_prefix(messages, MessageContent::Text(prefix.to_string()));
    }
    if model.no_system_message() && messages[0].role.is_system() {
        let system = messages.remove(0);
        if let Some(message) = messages.first_mut() {
            message.merge_system(system.content);
        }
    }
}

fn add_system_prefix(messages: &mut Vec<Message>, prefix: MessageContent) {
    if messages[0].role.is_system() {
        messages[0].merge_system(prefix);
    } else {
        messages.insert(0, Message::new(MessageRole::System, prefix));
    }
}

pub fn extract_system_message(messages: &mut Vec<Message>) -> Option<String> {
    if messages[0].role.is_system() {
        let system_message = messages.remove(0);
        return Some(system_message.content.to_text());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        ImageUrl, Message, MessageContent, MessageContentPart, MessageContentToolCalls,
        MessageRole, patch_messages,
    };
    use crate::client::{Model, ToolCall, ToolResult};
    use crate::utils::dimmed_text;

    use serde_json::{Value, json};

    fn text(text: &str) -> MessageContent {
        MessageContent::Text(text.into())
    }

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

    fn merged(content: MessageContent, system: MessageContent) -> Value {
        let mut message = Message::new(MessageRole::User, content);
        message.merge_system(system);
        json!(message.content)
    }

    #[test]
    fn the_system_message_goes_first_when_merged() {
        let part = |v: &str| json!({"type": "text", "text": v});
        let list = |v: &[&str]| MessageContent::Array(v.iter().map(|v| text_part(v)).collect());
        let all = |v: &[&str]| -> Value { v.iter().map(|v| part(v)).collect() };
        assert_eq!(merged(text("u"), text("s")), all(&["s", "u"]));
        assert_eq!(merged(list(&["u", "v"]), text("s")), all(&["s", "u", "v"]));
        assert_eq!(merged(text("u"), list(&["s", "t"])), all(&["s", "t", "u"]));
        assert_eq!(merged(list(&["u"]), list(&["s"])), all(&["s", "u"]));
        assert_eq!(merged(tool_calls("x"), text("s")), json!(tool_calls("x")));
    }

    #[test]
    fn prompts_are_merged_into_the_first_text() {
        let merge = |mut content: MessageContent| {
            content.merge_prompt(|v| format!("[{v}]"));
            json!(content)
        };
        assert_eq!(merge(text("a")), json!("[a]"));
        let empty = MessageContent::Array(vec![]);
        assert_eq!(merge(empty), json!([{"type": "text", "text": "[]"}]));
        let list = MessageContent::Array(vec![text_part("a"), text_part("b")]);
        assert_eq!(merge(list)[0]["text"], "[a]");
        let image = MessageContent::Array(vec![image_part("u"), text_part("b")]);
        assert_eq!(merge(image.clone()), json!(image));
    }

    #[test]
    fn text_is_extracted_from_every_kind_of_content() {
        assert_eq!(text("a").to_text(), "a");
        let list = vec![text_part("a"), image_part("u"), text_part("b")];
        assert_eq!(MessageContent::Array(list).to_text(), "a\n\nb");
        assert_eq!(tool_calls("x").to_text(), "");
    }

    #[test]
    fn inputs_are_rendered_for_the_terminal() {
        let render = |content: MessageContent, agent: Option<(String, Vec<String>)>| {
            content.render_input(|url| format!("<{url}>"), &agent)
        };
        let list = vec![
            text_part("a"),
            image_part("u"),
            image_part("v"),
            text_part("b"),
        ];
        assert_eq!(
            render(MessageContent::Array(list), None),
            ":file <u> <v> --  a b"
        );
        let images = MessageContent::Array(vec![image_part("u")]);
        assert_eq!(render(images, None), ":file <u>");

        let agent = Some(("bot".to_string(), vec!["mine".to_string()]));
        let mine = dimmed_text("Call bot mine {\"a\":1}");
        let other = dimmed_text("Call other {\"a\":1}");
        assert_eq!(
            render(tool_calls("x"), agent),
            format!("x\n{mine}\n{other}")
        );
    }

    #[test]
    fn messages_are_patched_for_models_with_special_needs() {
        let patched = |messages: &[(MessageRole, &str)], data: Value| {
            let mut model = Model::new("c", "m");
            *model.data_mut() = serde_json::from_value(data).unwrap();
            let new = |(role, v): &(MessageRole, &str)| Message::new(*role, text(v));
            let mut messages: Vec<Message> = messages.iter().map(new).collect();
            patch_messages(&mut messages, &model);
            let show = |v: &Message| json!([v.role, v.content.to_text()]);
            messages.iter().map(show).collect::<Value>()
        };
        let (system, user) = (MessageRole::System, MessageRole::User);
        let prefix = json!({"name": "m", "system_prompt_prefix": "p"});
        assert_eq!(
            patched(&[(user, "u")], prefix.clone()),
            json!([["system", "p"], ["user", "u"]])
        );
        assert_eq!(
            patched(&[(system, "s"), (user, "u")], prefix),
            json!([["system", "p\n\ns"], ["user", "u"]])
        );
        let no_system = json!({"name": "m", "no_system_message": true});
        assert_eq!(
            patched(&[(system, "s"), (user, "u")], no_system),
            json!([["user", "s\n\nu"]])
        );
        assert_eq!(patched(&[], json!({"name": "m"})), json!([]));
    }
}

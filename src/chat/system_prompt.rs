//! Adjusts a conversation's system prompt for the model it is sent to, just before
//! sending: the model's prefix, the current date, and models that take no system
//! message.
use crate::client::{Message, MessageContent, MessageContentPart, MessageRole, Model};

pub fn patch_messages(messages: &mut Vec<Message>, model: &Model, system_prompt_date: bool) {
    if messages.is_empty() {
        return;
    }
    if let Some(prefix) = model.system_prompt_prefix() {
        add_system_prefix(messages, MessageContent::Text(prefix.to_string()));
    }
    if system_prompt_date {
        patch_current_date_line(messages);
    }
    if model.no_system_message() && messages[0].role.is_system() {
        let system = messages.remove(0);
        if let Some(message) = messages.first_mut() {
            message.merge_system(system.content);
        }
    }
}

/// Replaces an existing `Current date:` line in `text` by `date_line`.
/// Returns whether a line was replaced.
fn replace_date_line(text: &mut String, date_line: &str) -> bool {
    if !text.lines().any(|line| line.starts_with("Current date:")) {
        return false;
    }
    let lines: Vec<String> = text
        .lines()
        .map(|line| {
            if line.starts_with("Current date:") {
                date_line.to_string()
            } else {
                line.to_string()
            }
        })
        .collect();
    *text = lines.join("\n");
    true
}

/// Injects the current date into the system message, idempotently:
/// an existing `Current date:` line is replaced, otherwise the line is
/// prepended via `add_system_prefix`.
fn patch_current_date_line(messages: &mut Vec<Message>) {
    let date_line = crate::utils::current_date_line();
    if messages[0].role.is_system() {
        let replaced = match &mut messages[0].content {
            MessageContent::Text(text) => replace_date_line(text, &date_line),
            MessageContent::Array(parts) => parts.iter_mut().any(|part| {
                let MessageContentPart::Text { text } = part else {
                    return false;
                };
                replace_date_line(text, &date_line)
            }),
            MessageContent::ToolCalls(_) => false,
        };
        if replaced {
            return;
        }
    }
    add_system_prefix(messages, MessageContent::Text(date_line));
}

fn add_system_prefix(messages: &mut Vec<Message>, prefix: MessageContent) {
    if messages[0].role.is_system() {
        messages[0].merge_system(prefix);
    } else {
        messages.insert(0, Message::new(MessageRole::System, prefix));
    }
}

#[cfg(test)]
mod tests {
    use super::patch_messages;
    use crate::client::{Message, MessageContent, MessageRole, Model};

    use serde_json::{Value, json};

    fn text(text: &str) -> MessageContent {
        MessageContent::Text(text.into())
    }

    fn date_line_count(content: &MessageContent) -> usize {
        content
            .to_text()
            .lines()
            .filter(|line| line.starts_with("Current date:"))
            .count()
    }

    /// Replaces the volatile `Current date:` line by a placeholder for comparisons.
    fn normalize_dates(content: &MessageContent) -> String {
        content
            .to_text()
            .lines()
            .map(|line| {
                if line.starts_with("Current date:") {
                    "Current date: <date>"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn patched_model(data: Value) -> Model {
        let mut model = Model::new("c", "m");
        *model.data_mut() = serde_json::from_value(data).unwrap();
        model
    }

    #[test]
    fn messages_are_patched_for_models_with_special_needs() {
        let patched = |messages: &[(MessageRole, &str)], data: Value| {
            let model = patched_model(data);
            let new = |(role, v): &(MessageRole, &str)| Message::new(*role, text(v));
            let mut messages: Vec<Message> = messages.iter().map(new).collect();
            patch_messages(&mut messages, &model, true);
            let show = |v: &Message| json!([v.role, normalize_dates(&v.content)]);
            messages.iter().map(show).collect::<Value>()
        };
        let (system, user) = (MessageRole::System, MessageRole::User);
        let prefix = json!({"name": "m", "system_prompt_prefix": "p"});
        assert_eq!(
            patched(&[(user, "u")], prefix.clone()),
            json!([["system", "Current date: <date>\n\np"], ["user", "u"]])
        );
        assert_eq!(
            patched(&[(system, "s"), (user, "u")], prefix),
            json!([["system", "Current date: <date>\n\np\n\ns"], ["user", "u"]])
        );
        let no_system = json!({"name": "m", "no_system_message": true});
        assert_eq!(
            patched(&[(system, "s"), (user, "u")], no_system),
            json!([["user", "Current date: <date>\n\ns\n\nu"]])
        );
        assert_eq!(patched(&[], json!({"name": "m"})), json!([]));
    }

    #[test]
    fn patching_twice_keeps_a_single_date_line() {
        let model = patched_model(json!({"name": "m"}));
        let mut messages = vec![
            Message::new(MessageRole::System, text("s")),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages(&mut messages, &model, true);
        patch_messages(&mut messages, &model, true);
        assert_eq!(messages.len(), 2);
        assert!(messages[0].role.is_system());
        assert_eq!(date_line_count(&messages[0].content), 1);
        assert!(normalize_dates(&messages[0].content).contains("Current date: <date>\n\ns"));
        assert_eq!(messages[1].content.to_text(), "u");
    }

    #[test]
    fn date_line_survives_no_system_message_merge() {
        let model = patched_model(json!({"name": "m", "no_system_message": true}));
        let mut messages = vec![
            Message::new(MessageRole::System, text("s")),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages(&mut messages, &model, true);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].role.is_user());
        assert_eq!(date_line_count(&messages[0].content), 1);
        let merged = normalize_dates(&messages[0].content);
        assert!(merged.starts_with("Current date: <date>"));
        assert!(merged.ends_with("s\n\nu"));
    }

    #[test]
    fn date_line_is_added_on_top_without_initial_system_message() {
        let model = patched_model(json!({"name": "m"}));
        let mut messages = vec![Message::new(MessageRole::User, text("u"))];
        patch_messages(&mut messages, &model, true);
        assert_eq!(messages.len(), 2);
        assert!(messages[0].role.is_system());
        assert!(messages[0].content.to_text().starts_with("Current date: "));
        assert_eq!(date_line_count(&messages[0].content), 1);
        assert_eq!(messages[1].content.to_text(), "u");

        let mut empty: Vec<Message> = vec![];
        patch_messages(&mut empty, &model, true);
        assert!(empty.is_empty());
    }

    #[test]
    fn date_line_is_skipped_when_system_prompt_date_is_disabled() {
        let model = patched_model(json!({"name": "m"}));
        let mut messages = vec![
            Message::new(MessageRole::System, text("s")),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages(&mut messages, &model, false);
        assert_eq!(messages.len(), 2);
        assert_eq!(date_line_count(&messages[0].content), 0);
        assert_eq!(messages[0].content.to_text(), "s");
        assert_eq!(messages[1].content.to_text(), "u");

        // Idempotent in both modes: patching again with the flag off adds nothing.
        patch_messages(&mut messages, &model, false);
        assert_eq!(date_line_count(&messages[0].content), 0);

        // No system message in front: nothing is injected either.
        let mut messages = vec![Message::new(MessageRole::User, text("u"))];
        patch_messages(&mut messages, &model, false);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content.to_text(), "u");

        let mut empty: Vec<Message> = vec![];
        patch_messages(&mut empty, &model, false);
        assert!(empty.is_empty());
    }
}

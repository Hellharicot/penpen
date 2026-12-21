//! Adjusts a conversation's system prompt for the model it is sent to, just before
//! sending: the model's prefix, the current date, and models that take no system
//! message.
use crate::client::{Message, MessageContent, MessageContentPart, MessageRole, Model};

pub fn patch_messages(messages: &mut Vec<Message>, model: &Model, system_prompt_date: bool) {
    if system_prompt_date {
        let date = crate::utils::current_date();
        patch_messages_with_date(messages, model, true, &date);
    } else {
        patch_messages_with_date(messages, model, false, "");
    }
}

pub(crate) fn patch_messages_with_date(
    messages: &mut Vec<Message>,
    model: &Model,
    enabled: bool,
    date: &str,
) {
    if messages.is_empty() {
        return;
    }
    if let Some(prefix) = model.system_prompt_prefix() {
        add_system_prefix(messages, MessageContent::Text(prefix.to_string()));
    }
    if enabled {
        patch_current_date_line(messages, date);
    }
    if model.no_system_message() && messages[0].role.is_system() {
        let system = messages.remove(0);
        if let Some(message) = messages.first_mut() {
            message.merge_system(system.content);
        }
    }
}

/// Returns whether the text already contains a `Current date:` line.
fn has_date_line(text: &str) -> bool {
    text.lines().any(|line| line.starts_with("Current date:"))
}

/// Keeps an existing `Current date:` line as-is (frozen at the first patch of the
/// session, e.g. when the session was loaded from YAML); inserts the supplied date
/// line only if raw history contains none.
fn patch_current_date_line(messages: &mut Vec<Message>, date: &str) {
    let has_date = messages.iter().any(|message| match &message.content {
        MessageContent::Text(text) => has_date_line(text),
        MessageContent::Array(parts) => parts.iter().any(|part| {
            let MessageContentPart::Text { text } = part else {
                return false;
            };
            has_date_line(text)
        }),
        MessageContent::ToolCalls(_) => false,
    });
    if has_date {
        return;
    }
    add_system_prefix(
        messages,
        MessageContent::Text(format!("Current date: {date}")),
    );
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
    use super::{patch_messages, patch_messages_with_date};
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
    fn patching_twice_produces_an_identical_prefix() {
        let model = patched_model(json!({"name": "m"}));
        let mut messages = vec![
            Message::new(MessageRole::System, text("s")),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages(&mut messages, &model, true);
        let first = messages[0].content.to_text();
        patch_messages(&mut messages, &model, true);
        assert_eq!(messages[0].content.to_text(), first);
    }

    #[test]
    fn date_line_is_byte_stable_across_patches() {
        // The whole point of the frozen date: the system prompt prefix must be
        // byte-identical turn after turn so the provider's prompt cache can hit.
        let model = patched_model(json!({"name": "m"}));
        let mut messages = vec![
            Message::new(MessageRole::System, text("system prompt body")),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages(&mut messages, &model, true);
        let first = messages[0].content.to_text();
        for _ in 0..10 {
            patch_messages(&mut messages, &model, true);
        }
        assert_eq!(messages[0].content.to_text(), first);
        // The date line must be date-only: no time, no timezone, no nanoseconds.
        let date_line = first
            .lines()
            .find(|l| l.starts_with("Current date:"))
            .expect("a date line");
        assert!(
            date_line.starts_with("Current date: 20")
                && date_line.len() == "Current date: ".len() + 10,
            "date line must be YYYY-MM-DD only, got: {date_line}"
        );
    }

    #[test]
    fn existing_date_line_is_kept_as_is() {
        let model = patched_model(json!({"name": "m"}));
        let frozen = "Current date: 2000-01-01";
        let mut messages = vec![
            Message::new(MessageRole::System, text(&format!("s\n\n{frozen}"))),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages(&mut messages, &model, true);
        assert_eq!(messages[0].content.to_text(), format!("s\n\n{frozen}"));
        patch_messages(&mut messages, &model, true);
        assert_eq!(messages[0].content.to_text(), format!("s\n\n{frozen}"));
        assert!(
            !messages[0]
                .content
                .to_text()
                .contains(&crate::utils::current_date_line())
        );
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
    fn explicit_date_session_date() {
        let model = patched_model(json!({"name": "m"}));
        let raw_history = || {
            vec![
                Message::new(MessageRole::System, text("s")),
                Message::new(MessageRole::User, text("u")),
            ]
        };
        let mut messages = raw_history();
        patch_messages_with_date(&mut messages, &model, true, "2026-12-21");
        assert_eq!(date_line_count(&messages[0].content), 1);
        assert!(messages[0]
            .content
            .to_text()
            .contains("Current date: 2026-12-21"));
        let first_patch = messages[0].content.to_text();

        patch_messages_with_date(&mut messages, &model, true, "2026-12-22");
        assert_eq!(messages[0].content.to_text(), first_patch);
        assert_eq!(date_line_count(&messages[0].content), 1);
        assert!(!messages[0].content.to_text().contains("2026-12-22"));

        let mut later_session = raw_history();
        patch_messages_with_date(&mut later_session, &model, true, "2026-12-22");
        assert_eq!(date_line_count(&later_session[0].content), 1);
        assert!(later_session[0]
            .content
            .to_text()
            .contains("Current date: 2026-12-22"));
    }

    #[test]
    fn no_system_repeated_session_date() {
        let model = patched_model(json!({"name": "m", "no_system_message": true}));
        let mut messages = vec![
            Message::new(MessageRole::System, text("s")),
            Message::new(MessageRole::User, text("u")),
        ];
        patch_messages_with_date(&mut messages, &model, true, "2026-12-21");
        patch_messages_with_date(&mut messages, &model, true, "2026-12-22");
        assert_eq!(messages.len(), 1);
        assert!(messages[0].role.is_user());
        assert_eq!(date_line_count(&messages[0].content), 1);
        assert!(messages[0]
            .content
            .to_text()
            .contains("Current date: 2026-12-21"));
        assert!(!messages[0].content.to_text().contains("2026-12-22"));
    }

    #[test]
    fn explicit_date_provider_prefix_session_date() {
        let model = patched_model(json!({"name": "m", "system_prompt_prefix": "p"}));
        let mut messages = vec![Message::new(MessageRole::User, text("u"))];
        patch_messages_with_date(&mut messages, &model, true, "2026-12-21");
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0].content.to_text(),
            "Current date: 2026-12-21\n\np"
        );
    }

    #[test]
    fn explicit_date_disabled_session_date() {
        let model = patched_model(json!({"name": "m"}));
        let mut messages = vec![Message::new(MessageRole::User, text("u"))];
        patch_messages_with_date(&mut messages, &model, false, "2026-12-21");
        assert_eq!(messages.len(), 1);
        assert_eq!(date_line_count(&messages[0].content), 0);

        let mut empty = vec![];
        patch_messages_with_date(&mut empty, &model, true, "2026-12-21");
        assert!(empty.is_empty());
    }
}

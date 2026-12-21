//! The messages of a session, and what is sent to the model.
use super::Session;
use crate::chat::input::Input;
use crate::client::{Message, MessageContent, MessageRole};

use anyhow::Result;

impl Session {
    pub fn messages(&self) -> &Vec<Message> {
        &self.messages
    }

    pub fn messages_mut(&mut self) -> &mut Vec<Message> {
        &mut self.messages
    }

    pub fn push_message(&mut self, message: Message) {
        self.messages.push(message);
    }

    pub fn has_user_messages(&self) -> bool {
        self.messages.iter().any(|v| v.role.is_user())
    }

    pub fn user_messages_len(&self) -> usize {
        self.messages.iter().filter(|v| v.role.is_user()).count()
    }

    /// Total rounds of the session: user messages still in `messages`
    /// plus user messages moved into `compressed_messages`.
    pub fn session_rounds(&self) -> usize {
        self.user_messages_len()
            + self
                .compressed_messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count()
    }

    /// Rounds still visible uncompressed in `messages`.
    pub fn uncompressed_rounds(&self) -> usize {
        self.user_messages_len()
    }

    /// Whether a summary stands for the start of the session.
    pub fn has_compressed_messages(&self) -> bool {
        !self.compressed_messages.is_empty()
    }

    /// All messages moved into the compressed history.
    pub(crate) fn compressed_messages(&self) -> &[Message] {
        &self.compressed_messages
    }

    /// Mutable access to the compressed history (tests only).
    #[cfg(test)]
    pub(crate) fn compressed_messages_mut_for_test(&mut self) -> &mut Vec<Message> {
        &mut self.compressed_messages
    }

    pub fn add_message(&mut self, input: &Input, output: &str) -> Result<()> {
        if input.regenerate() {
            self.messages.truncate(self.len_without_answer());
            self.push_rounds_and_answer(input, output);
        } else {
            if self.messages.is_empty() {
                self.messages.extend(input.role().build_messages(input));
            } else {
                self.messages
                    .push(Message::new(MessageRole::User, input.message_content()));
            }
            self.data_urls.extend(input.data_urls());
            self.push_rounds_and_answer(input, output);
        }
        self.dirty = true;
        self.update_tokens();
        Ok(())
    }

    fn push_rounds_and_answer(&mut self, input: &Input, output: &str) {
        for round in input.tool_rounds() {
            let content = MessageContent::ToolCalls(round.clone());
            self.messages.push(Message::new(MessageRole::Tool, content));
        }
        self.messages.push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text(output.to_string()),
        ));
    }

    /// Without the answer to do again. The tools before it ran: they stay.
    fn len_without_answer(&self) -> usize {
        let is_answer = self.messages.last().is_some_and(|v| {
            v.role.is_assistant() && !matches!(v.content, MessageContent::ToolCalls(_))
        });
        self.messages.len() - usize::from(is_answer)
    }

    pub fn clear_messages(&mut self) {
        self.messages.clear();
        self.compressed_messages.clear();
        self.data_urls.clear();
        self.total_input_tokens = 0;
        self.total_cached_tokens = 0;
        self.total_output_tokens = 0;
        self.total_cost_usd = None;
        self.subagent_input_tokens = 0;
        self.subagent_cached_tokens = 0;
        self.subagent_output_tokens = 0;
        self.subagent_cost_usd = 0.0;
        self.cost_is_incomplete = false;
        self.cost_is_estimated = false;
        self.context_tokens = None;
        self.prompt_date = None;
        self.dirty = true;
        self.update_tokens();
    }

    pub fn build_messages(&self, input: &Input) -> Vec<Message> {
        let mut messages = self.messages.clone();
        if input.regenerate() {
            messages.truncate(self.len_without_answer());
            return messages;
        }
        let mut need_add_msg = true;
        if messages.is_empty() {
            messages = input.role().build_messages(input);
            need_add_msg = false;
        }
        if need_add_msg {
            messages.push(Message::new(MessageRole::User, input.message_content()));
        }
        messages
    }
}

/// Masks the outputs of tool results that sit before the `keep_last_n`-th
/// `User` message from the end, so old (potentially huge) tool outputs are
/// not re-sent to the model on every turn.
///
/// `keep_last_n == 0` disables masking entirely: nothing is masked.
pub fn mask_old_tool_outputs(messages: &mut [Message], keep_last_n: usize) {
    if keep_last_n == 0 {
        return;
    }

    let user_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == MessageRole::User)
        .map(|(i, _)| i)
        .collect();

    if user_indices.len() < keep_last_n {
        return;
    }
    let threshold = user_indices[user_indices.len() - keep_last_n];

    for message in messages.iter_mut().take(threshold) {
        if let MessageContent::ToolCalls(tc) = &mut message.content {
            for result in tc.tool_results.iter_mut() {
                let output_before = result.output.to_string();
                result.output = serde_json::Value::String(format!(
                    "[MASKED: output of {}, {} chars — re-run with line ranges if needed]",
                    result.call.name,
                    output_before.len()
                ));
            }
        }
    }
}

#[cfg(test)]
impl Session {
    pub fn masked_for_send(&self, keep_last_n: usize) -> Vec<Message> {
        let mut messages = self.messages.clone();
        mask_old_tool_outputs(&mut messages, keep_last_n);
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{MessageContentPart, MessageContentToolCalls, ToolCall, ToolResult};
    use serde_json::Value;

    fn session_with_turns(turns: usize) -> Session {
        let mut session = Session::default();
        for i in 0..turns {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("question {i}")),
            ));
            let output = Value::String("x".repeat(i + 1));
            let call = ToolCall::new(format!("tool_{i}"), serde_json::json!({}), None);
            let tool_calls =
                MessageContentToolCalls::new(vec![ToolResult::new(call, output)], String::new());
            session.messages.push(Message::new(
                MessageRole::Tool,
                MessageContent::ToolCalls(tool_calls),
            ));
        }
        session
    }

    fn expected_masked(tool_name: &str, output: &Value) -> Value {
        Value::String(format!(
            "[MASKED: output of {}, {} chars — re-run with line ranges if needed]",
            tool_name,
            output.to_string().len()
        ))
    }

    fn tool_outputs(messages: &[Message]) -> Vec<Value> {
        messages
            .iter()
            .filter_map(|m| match &m.content {
                MessageContent::ToolCalls(tc) => Some(tc.tool_results[0].output.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn masks_all_but_last_n_tool_outputs() {
        let session = session_with_turns(8);
        let masked = session.masked_for_send(2);
        let outputs = tool_outputs(&masked);
        assert_eq!(outputs.len(), 8);
        for (i, output) in outputs.iter().enumerate().take(6) {
            let original = Value::String("x".repeat(i + 1));
            assert_eq!(*output, expected_masked(&format!("tool_{i}"), &original));
        }
        assert_eq!(outputs[6], Value::String("x".repeat(7)));
        assert_eq!(outputs[7], Value::String("x".repeat(8)));
    }

    #[test]
    fn keeps_everything_when_keep_last_n_covers_all_users() {
        let session = session_with_turns(8);
        for keep in [8, 100] {
            let masked = session.masked_for_send(keep);
            let outputs = tool_outputs(&masked);
            for (i, output) in outputs.iter().enumerate() {
                assert_eq!(*output, Value::String("x".repeat(i + 1)));
            }
        }
    }

    #[test]
    fn keep_last_n_zero_disables_masking() {
        let session = session_with_turns(8);
        let masked = session.masked_for_send(0);
        let outputs = tool_outputs(&masked);
        assert_eq!(outputs.len(), 8);
        for (i, output) in outputs.iter().enumerate() {
            assert_eq!(*output, Value::String("x".repeat(i + 1)));
        }
    }

    #[test]
    fn session_messages_are_not_mutated() {
        let session = session_with_turns(8);
        let before = serde_json::to_string(&session.messages).unwrap();
        let _ = session.masked_for_send(2);
        let after = serde_json::to_string(&session.messages).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn session_rounds_count_user_messages_across_messages_and_compressed() {
        let mut session = Session::default();
        for i in 1..=5 {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("msg{i}")),
            ));
            session.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("reply{i}")),
            ));
        }
        assert_eq!(session.session_rounds(), 5);
        assert_eq!(session.uncompressed_rounds(), 5);

        // keep_last counts messages (not rounds): keep 6 -> the 2 oldest
        // user messages (with their replies) move to compressed_messages.
        session.compress("summary".into(), 6);
        assert_eq!(session.user_messages_len(), 3);
        assert_eq!(session.uncompressed_rounds(), 3);
        assert_eq!(session.session_rounds(), 5);
    }

    #[test]
    fn what_was_compressed_is_never_sent_again() {
        use crate::chat::input::Input;

        let mut session = Session::default();
        for i in 1..=6 {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("msg{i}")),
            ));
            session.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("reply{i}")),
            ));
        }
        session.compress("summary".into(), 2);
        // 12 messages ; keep = 2 -> messages = [résumé, msg6, reply6],
        // compressed_messages = [msg1, reply1, ..., msg5, reply5] (10 messages)
        assert_eq!(session.messages.len(), 3);
        assert_eq!(session.compressed_messages.len(), 10);

        let input = Input::from_str(&crate::AppContext::default(), "nouveau", None);
        let built = session.build_messages(&input);

        let texts: Vec<String> = built.iter().map(|m| m.content.to_text()).collect();
        assert_eq!(texts, ["summary", "msg6", "reply6", "nouveau"]);
        assert_eq!(built.last().unwrap().role, MessageRole::User);
        assert_eq!(built.last().unwrap().content.to_text(), "nouveau");
    }

    #[test]
    fn session_date_metadata() {
        let mut session = Session::default();
        session.role_prompt = "unchanged role prompt".into();
        session.messages = vec![
            Message::new(
                MessageRole::System,
                MessageContent::Text("Current date: 2026-12-21\nsystem prompt".into()),
            ),
            Message::new(
                MessageRole::User,
                MessageContent::Text("raw question".into()),
            ),
        ];
        let raw_messages = serde_json::to_string(&session.messages).unwrap();

        assert_eq!(session.prompt_date(), None);
        assert!(!session.dirty());
        assert_eq!(
            session.adopt_prompt_date(),
            Some("2026-12-21".to_string())
        );
        assert!(session.dirty());
        assert_eq!(serde_json::to_string(&session.messages).unwrap(), raw_messages);
        assert_eq!(session.role_prompt, "unchanged role prompt");

        // Once frozen, later dates and repeated operations neither replace it nor dirty it.
        session.dirty = false;
        assert_eq!(
            session.initialize_prompt_date("2026-12-22"),
            Some("2026-12-21".to_string())
        );
        assert_eq!(session.adopt_prompt_date(), Some("2026-12-21".to_string()));
        assert!(!session.dirty());
        let mut cloned_date = session.prompt_date().unwrap();
        cloned_date.push_str(" changed");
        assert_eq!(session.prompt_date(), Some("2026-12-21".to_string()));
        assert!(!session.dirty());
        assert_eq!(serde_json::to_string(&session.messages).unwrap(), raw_messages);
        assert_eq!(session.role_prompt, "unchanged role prompt");

        session.clear_messages();
        assert_eq!(session.prompt_date(), None);
        assert!(session.messages.is_empty());
        assert!(session.dirty());
        assert_eq!(session.role_prompt, "unchanged role prompt");

        session.dirty = false;
        assert_eq!(
            session.initialize_prompt_date("2026-12-22"),
            Some("2026-12-22".to_string())
        );
        assert!(session.dirty());
        assert_eq!(session.prompt_date(), Some("2026-12-22".to_string()));
        session.dirty = false;
        assert_eq!(
            session.initialize_prompt_date("2026-12-23"),
            Some("2026-12-22".to_string())
        );
        assert!(!session.dirty());
    }

    #[test]
    fn session_date_array_adoption_validates_without_touching_prompts() {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("Current date: 2026-02-30".into()),
        ));
        assert_eq!(session.adopt_prompt_date(), None);
        assert!(!session.dirty());

        session.messages[0].content = MessageContent::Array(vec![
            MessageContentPart::Text {
                text: "system prompt".into(),
            },
            MessageContentPart::Text {
                text: "Current date: 2026-12-21".into(),
            },
        ]);
        let raw_messages = serde_json::to_string(&session.messages).unwrap();
        assert_eq!(
            session.adopt_prompt_date(),
            Some("2026-12-21".to_string())
        );
        assert!(session.dirty());
        assert_eq!(serde_json::to_string(&session.messages).unwrap(), raw_messages);
    }

    #[test]
    fn session_date_serde_default_and_round_trip() {
        let old_yaml = serde_yaml_ng::to_string(&Session::default()).unwrap();
        assert!(!old_yaml.contains("prompt_date"));
        let loaded: Session = serde_yaml_ng::from_str(&old_yaml).unwrap();
        assert_eq!(loaded.prompt_date(), None);
        assert!(!loaded.dirty());

        let mut persisted = loaded;
        persisted.initialize_prompt_date("2026-12-21");
        let yaml = serde_yaml_ng::to_string(&persisted).unwrap();
        assert!(yaml.contains("prompt_date: 2026-12-21"));
        assert!(!yaml.contains("Current date:"));
        let round_tripped: Session = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(round_tripped.prompt_date(), Some("2026-12-21".to_string()));
        assert!(!round_tripped.dirty());
    }
}

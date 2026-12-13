//! The messages of a session, and what is sent to the model.
use super::{AutoName, Session};
use crate::chat::TEMP_SESSION_NAME;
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

    /// Whether any history has been moved into `compressed_messages`
    /// (i.e. will be reintegrated into the next request).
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

    /// Segment of `compressed_messages` that would be reintegrated into
    /// `build_messages` (from the last `User` message onwards), or `&[]` if
    /// there is nothing to reintegrate.
    pub(crate) fn reintegrated_compressed(&self) -> &[Message] {
        if self.compressed_messages.is_empty() {
            return &[];
        }
        match self
            .compressed_messages
            .iter()
            .rposition(|v| v.role == MessageRole::User)
        {
            Some(index) => &self.compressed_messages[index..],
            None => &[],
        }
    }

    pub fn add_message(&mut self, input: &Input, output: &str) -> Result<()> {
        if input.continue_output().is_some() {
            if let Some(message) = self.messages.last_mut()
                && let MessageContent::Text(text) = &mut message.content
            {
                *text = format!("{text}{output}");
            }
        } else if input.regenerate() {
            if let Some(message) = self.messages.last_mut()
                && let MessageContent::Text(text) = &mut message.content
            {
                *text = output.to_string();
            }
        } else {
            if self.messages.is_empty() {
                if self.name == TEMP_SESSION_NAME && self.save_session == Some(true) {
                    let raw_input = input.raw();
                    let chat_history = format!("USER: {raw_input}\nASSISTANT: {output}\n");
                    self.autoname = Some(AutoName::new_from_chat_history(chat_history));
                }
                self.messages.extend(input.role().build_messages(input));
            } else {
                self.messages
                    .push(Message::new(MessageRole::User, input.message_content()));
            }
            self.data_urls.extend(input.data_urls());
            if let Some(tool_calls) = input.tool_calls() {
                self.messages.push(Message::new(
                    MessageRole::Tool,
                    MessageContent::ToolCalls(tool_calls.clone()),
                ))
            }
            self.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(output.to_string()),
            ));
        }
        self.dirty = true;
        self.update_tokens();
        Ok(())
    }

    pub fn clear_messages(&mut self) {
        self.messages.clear();
        self.compressed_messages.clear();
        self.data_urls.clear();
        self.total_input_tokens = 0;
        self.total_cached_tokens = 0;
        self.total_output_tokens = 0;
        self.subagent_input_tokens = 0;
        self.subagent_cached_tokens = 0;
        self.subagent_output_tokens = 0;
        self.subagent_cost_usd = 0.0;
        self.autoname = None;
        self.dirty = true;
        self.update_tokens();
    }

    pub fn echo_messages(&self, input: &Input) -> String {
        let messages = self.build_messages(input);
        serde_yaml_ng::to_string(&messages).unwrap_or_else(|_| "Unable to echo message".into())
    }

    pub fn build_messages(&self, input: &Input) -> Vec<Message> {
        let mut messages = self.messages.clone();
        if input.continue_output().is_some() {
            return messages;
        } else if input.regenerate() {
            while let Some(last) = messages.last() {
                if !last.role.is_user() {
                    messages.pop();
                } else {
                    break;
                }
            }
            return messages;
        }
        let mut need_add_msg = true;
        let len = messages.len();
        if len == 0 {
            messages = input.role().build_messages(input);
            need_add_msg = false;
        } else if !self.compressed_messages.is_empty() {
            messages.extend(self.reintegrated_compressed().to_vec());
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
    use crate::client::{MessageContentToolCalls, ToolCall, ToolResult};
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
            session
                .messages
                .push(Message::new(MessageRole::Tool, MessageContent::ToolCalls(tool_calls)));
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
    fn build_messages_reintegrates_compressed_tail_from_last_user() {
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
        // 12 messages ; keep = 2 -> messages = [msg6, reply6, résumé],
        // compressed_messages = [msg1, reply1, ..., msg5, reply5] (10 messages)
        assert_eq!(session.messages.len(), 3);
        assert_eq!(session.compressed_messages.len(), 10);

        let input = Input::from_str(&crate::AppContext::default(), "nouveau", None);
        let built = session.build_messages(&input);

        let texts: Vec<String> = built.iter().map(|m| m.content.to_text()).collect();
        let summary = texts[2].clone();
        assert_eq!(
            texts,
            vec![
                "msg6".to_string(),
                "reply6".to_string(),
                summary, // le résumé : on ne touche pas à son format
                "msg5".to_string(), // dernier User de compressed_messages
                "reply5".to_string(),
                "nouveau".to_string(),
            ]
        );
        assert_eq!(built.last().unwrap().role, MessageRole::User);
        assert_eq!(built.last().unwrap().content.to_text(), "nouveau");
    }
}

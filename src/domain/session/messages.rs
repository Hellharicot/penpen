//! The messages of a session, and what is sent to the model.
use super::state::Session;
use crate::domain::client::{Message, MessageContent, MessageContentToolCalls, MessageRole};
use crate::domain::conversation::role::Role;

use anyhow::Result;

use std::collections::HashMap;

/// What a session takes from one input of the user.
pub struct Exchange<'a> {
    pub role: &'a Role,
    pub content: MessageContent,
    /// The tools that ran before the answer.
    pub tool_rounds: &'a [MessageContentToolCalls],
    pub data_urls: &'a HashMap<String, String>,
    /// The last answer is done again.
    pub regenerate: bool,
}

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

    pub fn add_message(&mut self, exchange: Exchange, output: &str) -> Result<()> {
        if exchange.regenerate {
            self.messages.truncate(self.len_without_answer());
            self.push_rounds_and_answer(exchange.tool_rounds, output);
        } else {
            if self.messages.is_empty() {
                let messages = exchange.role.build_messages(exchange.content);
                self.messages.extend(messages);
            } else {
                self.messages
                    .push(Message::new(MessageRole::User, exchange.content));
            }
            self.data_urls.extend(exchange.data_urls.clone());
            self.push_rounds_and_answer(exchange.tool_rounds, output);
        }
        self.dirty = true;
        self.update_tokens();
        Ok(())
    }

    fn push_rounds_and_answer(&mut self, tool_rounds: &[MessageContentToolCalls], output: &str) {
        for round in tool_rounds {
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
        self.next_compress_threshold = None;
        self.compress_gen = self.compress_gen.wrapping_add(1);
        self.dirty = true;
        self.update_tokens();
    }

    pub fn build_messages(&self, exchange: Exchange) -> Vec<Message> {
        let mut messages = self.messages.clone();
        if exchange.regenerate {
            messages.truncate(self.len_without_answer());
            return messages;
        }
        if messages.is_empty() {
            return exchange.role.build_messages(exchange.content);
        }
        messages.push(Message::new(MessageRole::User, exchange.content));
        messages
    }
}

/// Masks the outputs of old tool results before sending requests (without
/// mutating stored session history), so huge tool outputs are not re-sent on
/// every turn or round.
///
/// Combines two monotonic rules (taking the furthest cutoff index):
/// - **Turn-based**: masks tool results before the `keep_last_n`-th `User`
///   message from the end.
/// - **Round-based (prefix-cache friendly)**: within multi-round tool loops
///   (including a single-`User` turn), keeps at least the last `keep_last_n`
///   tool-call messages unmasked and advances the cutoff only in discrete steps
///   of `keep_last_n` so consecutive rounds share an identical prefix.
///
/// Outputs whose JSON representation is not strictly longer than the masked
/// placeholder are kept verbatim (avoiding token inflation and ensuring
/// idempotence). `keep_last_n == 0` disables masking entirely.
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
    let user_threshold = if user_indices.len() >= keep_last_n {
        user_indices[user_indices.len() - keep_last_n]
    } else {
        0
    };

    let tool_round_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            matches!(
                &m.content,
                MessageContent::ToolCalls(tc) if !tc.tool_results.is_empty()
            )
        })
        .map(|(i, _)| i)
        .collect();
    let round_threshold = if tool_round_indices.len() >= keep_last_n.saturating_mul(2) {
        let excess = tool_round_indices.len() - keep_last_n;
        let masked_rounds = (excess / keep_last_n) * keep_last_n;
        tool_round_indices[masked_rounds]
    } else {
        0
    };

    let threshold = user_threshold.max(round_threshold);

    for message in messages.iter_mut().take(threshold) {
        if let MessageContent::ToolCalls(tc) = &mut message.content {
            for result in tc.tool_results.iter_mut() {
                mask_tool_result(result);
            }
        }
    }
}

fn mask_tool_result(result: &mut crate::domain::client::ToolResult) {
    if result.output.as_str().is_some_and(|s| {
        s.starts_with("[MASKED: output of ") && s.ends_with(" — re-run with line ranges if needed]")
    }) {
        return;
    }
    let output_before = result.output.to_string();
    let placeholder = serde_json::Value::String(format!(
        "[MASKED: output of {}, {} chars — re-run with line ranges if needed]",
        result.call.name,
        output_before.len()
    ));
    if output_before.len() > placeholder.to_string().len() {
        result.output = placeholder;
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
    use crate::domain::client::{
        MessageContentPart, MessageContentToolCalls, ToolCall, ToolResult,
    };
    use serde_json::Value;

    fn session_with_turns(turns: usize) -> Session {
        let mut session = Session::default();
        for i in 0..turns {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("question {i}")),
            ));
            let output = Value::String("x".repeat(120 + i));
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
            let original = Value::String("x".repeat(120 + i));
            assert_eq!(*output, expected_masked(&format!("tool_{i}"), &original));
        }
        assert_eq!(outputs[6], Value::String("x".repeat(126)));
        assert_eq!(outputs[7], Value::String("x".repeat(127)));
    }

    #[test]
    fn keeps_everything_when_keep_last_n_covers_all_users() {
        let session = session_with_turns(8);
        for keep in [8, 100] {
            let masked = session.masked_for_send(keep);
            let outputs = tool_outputs(&masked);
            for (i, output) in outputs.iter().enumerate() {
                assert_eq!(*output, Value::String("x".repeat(120 + i)));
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
            assert_eq!(*output, Value::String("x".repeat(120 + i)));
        }
    }

    #[test]
    fn skips_short_tool_outputs_and_is_idempotent() {
        let mut session = Session::default();
        let short = Value::String("ok".into());
        let long = Value::String("y".repeat(200));
        session.messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("u0".into()),
        ));
        session.messages.push(Message::new(
            MessageRole::Tool,
            MessageContent::ToolCalls(MessageContentToolCalls::new(
                vec![
                    ToolResult::new(
                        ToolCall::new("short".into(), serde_json::json!({}), None),
                        short.clone(),
                    ),
                    ToolResult::new(
                        ToolCall::new("long".into(), serde_json::json!({}), None),
                        long.clone(),
                    ),
                ],
                String::new(),
            )),
        ));
        session.messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("u1".into()),
        ));
        let mut once = session.masked_for_send(1);
        let MessageContent::ToolCalls(tc) = &once[1].content else {
            panic!("expected tool calls");
        };
        assert_eq!(tc.tool_results[0].output, short);
        assert_eq!(tc.tool_results[1].output, expected_masked("long", &long));

        let before_second = serde_json::to_string(&once).unwrap();
        mask_old_tool_outputs(&mut once, 1);
        assert_eq!(serde_json::to_string(&once).unwrap(), before_second);
    }

    #[test]
    fn masks_single_user_tool_rounds_in_cache_preserving_steps() {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("long single-turn audit".into()),
        ));
        let masked_count_at = |s: &Session| {
            let masked = s.masked_for_send(6);
            tool_outputs(&masked)
                .iter()
                .filter(|v| v.as_str().is_some_and(|s| s.starts_with("[MASKED:")))
                .count()
        };
        let mut prev_masked = 0;
        let mut expected = vec![];
        for r in 1..=20 {
            let output = Value::String(format!("round-{r}-{}", "z".repeat(200)));
            let call = ToolCall::new(format!("tool_{r}"), serde_json::json!({}), None);
            session.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(MessageContentToolCalls::new(
                    vec![ToolResult::new(call, output)],
                    String::new(),
                )),
            ));
            let count = masked_count_at(&session);
            assert!(count >= prev_masked, "cutoff must never move backward");
            prev_masked = count;
            expected.push(count);
        }
        // Rounds 1..=11: 0 masked; 12..=17: 6 masked; 18..=20: 12 masked.
        assert_eq!(
            expected,
            vec![
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 6, 6, 6, 6, 6, 12, 12, 12
            ]
        );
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

        let role = Role::default();
        let data_urls = HashMap::new();
        let exchange = Exchange {
            role: &role,
            content: MessageContent::Text("nouveau".into()),
            tool_rounds: &[],
            data_urls: &data_urls,
            regenerate: false,
        };
        let built = session.build_messages(exchange);

        let texts: Vec<String> = built.iter().map(|m| m.content.to_text()).collect();
        assert_eq!(texts, ["summary", "msg6", "reply6", "nouveau"]);
        assert_eq!(built.last().unwrap().role, MessageRole::User);
        assert_eq!(built.last().unwrap().content.to_text(), "nouveau");
    }

    #[test]
    fn session_date_metadata_lifecycle() {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("Current date: 2026-02-30".into()),
        ));
        assert_eq!(session.adopt_prompt_date(), None);
        assert!(!session.dirty());

        session.messages[0].content = MessageContent::Array(vec![MessageContentPart::Text {
            text: "Current date: 2026-12-21".into(),
        }]);
        assert_eq!(session.adopt_prompt_date().as_deref(), Some("2026-12-21"));
        assert!(session.dirty());

        // Once frozen, a later date does not replace it.
        session.dirty = false;
        assert_eq!(
            session.initialize_prompt_date("2026-12-22").as_deref(),
            Some("2026-12-21")
        );
        assert!(!session.dirty());

        // A round-trip preserves prompt_date without injecting message text.
        let saved = serde_json::to_string(&session).unwrap();
        assert!(saved.contains(r#""prompt_date":"2026-12-21""#));
        let loaded: Session = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.prompt_date().as_deref(), Some("2026-12-21"));
        assert!(!loaded.dirty());

        session.clear_messages();
        assert_eq!(session.prompt_date(), None);
        assert_eq!(
            session.initialize_prompt_date("2026-12-22").as_deref(),
            Some("2026-12-22")
        );
    }
}

//! Compressing a long session into a summary.
use super::state::Session;
use crate::domain::client::{Message, MessageContent, MessageRole};

pub(in crate::chat) const SESSION_STATE_OPEN_TAG: &str = "<session_state>";
pub(in crate::chat) const SESSION_STATE_CLOSE_TAG: &str = "</session_state>";

/// Extracts the first `<session_state>…</session_state>` block of a text
/// (tags included), or `None` when the text holds no complete block.
pub(in crate::chat) fn extract_session_state_block(text: &str) -> Option<&str> {
    let open = text.find(SESSION_STATE_OPEN_TAG)?;
    let rest = &text[open + SESSION_STATE_OPEN_TAG.len()..];
    let end = rest.find(SESSION_STATE_CLOSE_TAG)?;
    Some(&text[open..open + SESSION_STATE_OPEN_TAG.len() + end + SESSION_STATE_CLOSE_TAG.len()])
}

impl Session {
    pub fn need_compress(&self, global_compress_threshold: usize) -> bool {
        if self.compressing {
            return false;
        }
        let threshold = self.compress_threshold.unwrap_or(global_compress_threshold);
        if threshold < 1 {
            return false;
        }
        self.tokens() > threshold
    }

    pub fn compressing(&self) -> bool {
        self.compressing
    }

    pub fn set_compressing(&mut self, compressing: bool) {
        self.compressing = compressing;
    }

    /// Whether compressing during a tool-call loop can free older messages.
    pub fn can_compress_tool_loop(&self, keep_last: usize) -> bool {
        let Some(last_user) = self.messages.iter().rposition(|m| m.role.is_user()) else {
            return false;
        };
        let len = self.messages.len();
        // Keep at least the latest message (the active tool round) during a tool loop.
        let keep = keep_last.max(1);
        let tail_start = len - keep.min(len.saturating_sub(1));
        if tail_start <= last_user {
            (tail_start..len)
                .find(|i| self.messages[*i].role.is_user())
                .is_some_and(|start| start > 1)
        } else {
            tail_start.saturating_sub(last_user + 1) >= 2
        }
    }

    /// Compresses older messages while keeping at least the latest user message and the
    /// active tool round so a multi-round tool loop can continue seamlessly.
    pub fn compress_tool_loop(&mut self, summary: String, keep_last: usize) -> bool {
        if !self.can_compress_tool_loop(keep_last) {
            return false;
        }
        let Some(last_user) = self.messages.iter().rposition(|m| m.role.is_user()) else {
            return false;
        };
        let len = self.messages.len();
        let keep = keep_last.max(1);
        let tail_start = len - keep.min(len.saturating_sub(1));
        if tail_start <= last_user {
            self.compress(summary, keep);
            return true;
        }
        let prompt = match self.system_prompt() {
            Some(system) => format!("{system}\n\n{summary}"),
            None => summary,
        };
        // Move everything before `last_user` and the older tool rounds between `last_user`
        // and `tail_start` into `compressed_messages`, keeping `last_user` active once.
        self.compressed_messages
            .extend(self.messages.drain(..last_user));
        let older_rounds = tail_start - (last_user + 1);
        self.compressed_messages
            .extend(self.messages.drain(1..1 + older_rounds));
        self.compressed_up_to += last_user + older_rounds;
        self.messages.insert(
            0,
            Message::new(MessageRole::System, MessageContent::Text(prompt)),
        );
        self.context_tokens = None;
        self.dirty = true;
        self.update_tokens();
        true
    }

    /// The summary takes the place of the system prompt, and includes it. About `keep_last`
    /// messages follow, from a message of the user: the model would answer one that comes
    /// after them.
    pub fn compress(&mut self, summary: String, keep_last: usize) {
        let prompt = match self.system_prompt() {
            Some(system) => format!("{system}\n\n{summary}"),
            None => summary,
        };
        let len = self.messages.len();
        let from = len - keep_last.min(len.saturating_sub(1));
        let start = (from..len)
            .find(|i| self.messages[*i].role.is_user())
            .unwrap_or(len);
        self.compressed_messages
            .extend(self.messages.drain(..start));
        self.compressed_up_to += start;
        self.messages.insert(
            0,
            Message::new(MessageRole::System, MessageContent::Text(prompt)),
        );
        // No request was made with it yet.
        self.context_tokens = None;
        self.dirty = true;
        self.update_tokens();
    }

    /// The one the session started with, without any summary.
    fn system_prompt(&self) -> Option<String> {
        let first = self.compressed_messages.first().or(self.messages.first())?;
        if first.role != MessageRole::System {
            return None;
        }
        let text = first.content.to_text();
        let prompt = match text.find(SESSION_STATE_OPEN_TAG) {
            Some(start) => text[..start].trim_end(),
            None => &text,
        };
        (!prompt.is_empty()).then(|| prompt.to_string())
    }

    /// Sessions compressed by an older PenPen have summaries among the messages it kept, some
    /// of them empty, and they can have lost the system prompt.
    pub(super) fn put_summary_first(&mut self) {
        if self.compressed_messages.is_empty() {
            return;
        }
        let is_system = |v: &Message| v.role == MessageRole::System;
        // Only a compression puts one after the first message.
        if !self.messages.iter().skip(1).any(is_system) {
            return;
        }
        let system_prompt = self.system_prompt();
        let (mut summaries, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.messages)
            .into_iter()
            .partition(|v| is_system(v));
        let has_state = |v: &Message| v.content.to_text().contains(SESSION_STATE_OPEN_TAG);
        let latest = summaries.iter().rposition(has_state);
        let mut summary = summaries.remove(latest.unwrap_or(summaries.len() - 1));
        if let Some(prompt) = system_prompt {
            let text = summary.content.to_text();
            if !text.starts_with(&prompt) {
                summary.content = MessageContent::Text(format!("{prompt}\n\n{text}"));
            }
        }
        // A conversation cannot start with an answer.
        let start = others.iter().position(|v| v.role.is_user());
        let start = start.unwrap_or(others.len());
        self.compressed_up_to += summaries.len() + start;
        self.compressed_messages.extend(summaries);
        let mut others = others.into_iter();
        self.compressed_messages.extend(others.by_ref().take(start));
        self.messages = std::iter::once(summary).chain(others).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::role::RoleLike;

    fn session_with_system_and_turns(turns: usize) -> Session {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        for i in 0..turns {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("msg{}", i + 1)),
            ));
        }
        session
    }

    #[test]
    fn compress_keeps_last_turns_and_counts_compressed_up_to() {
        let mut session = session_with_system_and_turns(6);
        assert_eq!(session.messages.len(), 7);
        session.compress("summary".into(), 2);
        // keep = min(2, 7-1) = 2 ; moved = 5 -> messages = [msg5, msg6, résumé]
        assert_eq!(session.messages.len(), 3); // keep + 1
        assert_eq!(session.compressed_up_to, 5);
        assert_eq!(session.compressed_messages.len(), 5);
        assert_eq!(session.compressed_up_to, session.compressed_messages.len());
        assert_eq!(session.messages[0].role, MessageRole::System);
        assert!(
            session.messages[0]
                .content
                .to_text()
                .contains("system prompt")
        );
        assert!(session.messages[0].content.to_text().contains("summary"));
        assert_eq!(session.messages[1].content.to_text(), "msg5");
        assert_eq!(session.messages[2].content.to_text(), "msg6");
        assert!(session.dirty());
    }

    #[test]
    fn compress_keeps_at_least_one_message_when_keep_last_is_large() {
        let mut session = session_with_system_and_turns(2);
        assert_eq!(session.messages.len(), 3);
        session.compress("summary".into(), 100);
        // keep = min(100, 3-1) = 2 ; moved = 1
        assert_eq!(session.messages.len(), 3); // keep + 1
        assert_eq!(session.compressed_up_to, 1);
        assert_eq!(session.compressed_messages.len(), 1);
    }

    #[test]
    fn need_compress_counts_what_is_sent() {
        let mut session = session_with_system_and_turns(1);
        session.compress("summary".into(), 0);
        assert!(!session.compressed_messages.is_empty());
        let sent = session.tokens();
        assert_eq!(sent, session.model().total_tokens(&session.messages));
        assert!(session.need_compress(sent - 1));
        assert!(!session.need_compress(sent));
        assert!(!session.need_compress(usize::MAX));
    }

    fn texts(session: &Session) -> Vec<String> {
        session
            .messages
            .iter()
            .map(|v| v.content.to_text())
            .collect()
    }

    #[test]
    fn what_is_kept_starts_with_the_user() {
        let mut session = Session::default();
        for (role, text) in [
            (MessageRole::User, "q1"),
            (MessageRole::Assistant, "a1"),
            (MessageRole::User, "q2"),
            (MessageRole::Assistant, "a2"),
        ] {
            let content = MessageContent::Text(text.into());
            session.messages.push(Message::new(role, content));
        }
        session.compress("summary".into(), 3);
        assert_eq!(texts(&session), ["summary", "q2", "a2"]);
    }

    #[test]
    fn the_system_prompt_outlives_each_compression() {
        let mut session = session_with_system_and_turns(2);
        for block in ["one", "two", "three"] {
            let summary = format!("{SESSION_STATE_OPEN_TAG}{block}");
            session.compress(summary.clone(), 0);
            assert_eq!(texts(&session), [format!("system prompt\n\n{summary}")]);
            let content = MessageContent::Text("next".into());
            session
                .messages
                .push(Message::new(MessageRole::User, content));
        }
    }

    #[test]
    fn a_session_compressed_by_an_older_penpen_gets_its_summary_first() {
        let message = |role, text: &str| Message::new(role, MessageContent::Text(text.into()));
        let summary = format!("{SESSION_STATE_OPEN_TAG}state");
        let mut session = Session {
            compressed_messages: vec![
                message(MessageRole::System, "system prompt"),
                message(MessageRole::User, "q0"),
            ],
            messages: vec![
                message(MessageRole::Assistant, "a0"),
                message(MessageRole::User, "q1"),
                message(
                    MessageRole::System,
                    &format!("{SESSION_STATE_OPEN_TAG}older"),
                ),
                message(MessageRole::Assistant, "a1"),
                message(MessageRole::System, &summary),
                message(MessageRole::User, "q2"),
                message(
                    MessageRole::System,
                    "This is a summary of the chat history: ",
                ),
            ],
            compressed_up_to: 1,
            ..Default::default()
        };
        let expected = format!("system prompt\n\n{summary}");
        session.put_summary_first();
        assert_eq!(texts(&session), [expected.as_str(), "q1", "a1", "q2"]);
        assert_eq!(session.compressed_up_to, 4);
        session.put_summary_first();
        assert_eq!(texts(&session), [expected.as_str(), "q1", "a1", "q2"]);
    }

    #[test]
    fn need_compress_without_compressed_messages_is_unchanged() {
        let mut session = session_with_system_and_turns(3);
        session.update_tokens();
        let tokens = session.tokens();
        assert!(tokens > 0);
        assert!(session.need_compress(tokens - 1));
        assert!(!session.need_compress(tokens));
        // Early returns are preserved.
        assert!(!session.need_compress(0));
        session.set_compressing(true);
        assert!(!session.need_compress(1));
    }

    #[test]
    fn compress_tool_loop_keeps_latest_user_and_tail_rounds() {
        let mut session = session_with_system_and_turns(1);
        for i in 1..=6 {
            session.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("tool-round-{i}")),
            ));
        }
        assert!(session.can_compress_tool_loop(2));
        assert!(
            session.compress_tool_loop("<session_state>\n- DONE: r1-4\n</session_state>".into(), 2)
        );
        assert_eq!(
            session.session_rounds(),
            1,
            "retained user message must not be duplicated"
        );
        assert_eq!(session.uncompressed_rounds(), 1);
        assert_eq!(session.compressed_up_to, session.compressed_messages.len());
        assert_eq!(
            texts(&session),
            [
                "system prompt\n\n<session_state>\n- DONE: r1-4\n</session_state>",
                "msg1",
                "tool-round-5",
                "tool-round-6",
            ]
        );
        // Does not re-compress until at least 2 older tool rounds exist before tail.
        assert!(!session.can_compress_tool_loop(2));
        session.messages.push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("tool-round-7".into()),
        ));
        assert!(!session.can_compress_tool_loop(2));
        session.messages.push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("tool-round-8".into()),
        ));
        assert!(session.can_compress_tool_loop(2));
        assert!(
            session.compress_tool_loop("<session_state>\n- DONE: r5-6\n</session_state>".into(), 2)
        );
        assert_eq!(
            session.session_rounds(),
            1,
            "repeated tool-loop compression preserves round count"
        );
        assert_eq!(session.compressed_up_to, session.compressed_messages.len());

        // `keep_last = 0` still retains the active latest tool round during a tool loop.
        let mut zero_session = session_with_system_and_turns(1);
        for i in 1..=3 {
            zero_session.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("round-{i}")),
            ));
        }
        assert!(
            zero_session
                .compress_tool_loop("<session_state>\n- DONE: r1-2\n</session_state>".into(), 0)
        );
        assert_eq!(
            texts(&zero_session),
            [
                "system prompt\n\n<session_state>\n- DONE: r1-2\n</session_state>",
                "msg1",
                "round-3",
            ]
        );
        assert_eq!(zero_session.session_rounds(), 1);
    }
}

//! Compressing a long session into a summary.
use super::Session;
use crate::chat::conversation::SESSION_STATE_OPEN_TAG;
use crate::client::{Message, MessageContent, MessageRole};

impl Session {
    pub fn set_compress_threshold(&mut self, value: Option<usize>) {
        if self.compress_threshold != value {
            self.compress_threshold = value;
            self.dirty = true;
        }
    }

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
}

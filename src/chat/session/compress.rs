//! Compressing a long session into a summary.
use super::Session;
use crate::chat::role::RoleLike;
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
        let mut tokens = self.tokens();
        let reintegrated = self.reintegrated_compressed();
        if !reintegrated.is_empty() {
            tokens += self.model().total_tokens(reintegrated);
        }
        tokens > threshold
    }

    pub fn compressing(&self) -> bool {
        self.compressing
    }

    pub fn set_compressing(&mut self, compressing: bool) {
        self.compressing = compressing;
    }

    pub fn compress(&mut self, mut prompt: String, keep_last: usize) {
        if let Some(system_prompt) = self.messages.first().and_then(|v| {
            if MessageRole::System == v.role {
                let content = v.content.to_text();
                if !content.is_empty() {
                    return Some(content);
                }
            }
            None
        }) {
            prompt = format!("{system_prompt}\n\n{prompt}",);
        }
        let len = self.messages.len();
        let keep = keep_last.min(len.saturating_sub(1));
        let moved = len - keep;
        self.compressed_messages
            .extend(self.messages.drain(..moved));
        self.compressed_up_to += moved;
        self.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text(prompt),
        ));
        self.dirty = true;
        self.update_tokens();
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
        assert_eq!(session.messages[0].content.to_text(), "msg5");
        assert_eq!(session.messages[1].content.to_text(), "msg6");
        assert_eq!(session.messages[2].role, MessageRole::System);
        assert!(
            session.messages[2]
                .content
                .to_text()
                .contains("system prompt")
        );
        assert!(session.messages[2].content.to_text().contains("summary"));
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
    fn need_compress_counts_reintegrated_compressed_messages() {
        let mut session = session_with_system_and_turns(1);
        // Move history into `compressed_messages` so a segment will be
        // reintegrated on the next request.
        session.compress("summary".into(), 0);
        assert!(!session.compressed_messages.is_empty());
        let live_tokens = session.tokens();
        let reintegrated_tokens = session
            .model()
            .total_tokens(session.reintegrated_compressed());
        assert!(reintegrated_tokens > 0);
        let combined = live_tokens + reintegrated_tokens;
        // Threshold just below the combined total (>= live tokens alone):
        // compression triggers only because the reintegrated segment counts.
        assert!(session.need_compress(combined - 1));
        // Threshold at/above the combined total: no compression.
        assert!(!session.need_compress(combined));
        assert!(!session.need_compress(usize::MAX));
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

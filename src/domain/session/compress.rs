//! Compressing a long session into a summary.
use super::state::Session;
use crate::domain::client::{Message, MessageContent, MessageRole};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_COMPRESSING_ID: AtomicU64 = AtomicU64::new(1);

fn next_compressing_id() -> u64 {
    loop {
        let id = NEXT_COMPRESSING_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

pub(crate) const SESSION_STATE_OPEN_TAG: &str = "<session_state>";
pub(crate) const SESSION_STATE_CLOSE_TAG: &str = "</session_state>";

/// Extracts the first `<session_state>…</session_state>` block of a text
/// (tags included), or `None` when the text holds no complete block.
pub(crate) fn extract_session_state_block(text: &str) -> Option<&str> {
    let open = text.find(SESSION_STATE_OPEN_TAG)?;
    let rest = &text[open + SESSION_STATE_OPEN_TAG.len()..];
    let end = rest.find(SESSION_STATE_CLOSE_TAG)?;
    Some(&text[open..open + SESSION_STATE_OPEN_TAG.len() + end + SESSION_STATE_CLOSE_TAG.len()])
}

/// Exact ranges moved into `compressed_messages` by a compression step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompressionCut {
    /// Everything in `0..prefix_end` moves into `compressed_messages`.
    pub prefix_end: usize,
    /// Optional extra range `mid_start..mid_end` (older tool rounds kept past `last_user`).
    pub mid_start: usize,
    pub mid_end: usize,
}

impl CompressionCut {
    /// Total number of messages evicted (including a leading system message if present).
    pub(crate) fn evicted_count(self) -> usize {
        self.prefix_end + self.mid_end.saturating_sub(self.mid_start)
    }

    /// Number of non-system messages actually removed from the conversation.
    pub(crate) fn evicted_non_system_count(self, messages: &[Message]) -> usize {
        let prefix = messages
            .iter()
            .take(self.prefix_end)
            .filter(|m| m.role != MessageRole::System)
            .count();
        let mid = messages
            .get(self.mid_start..self.mid_end)
            .map(|slice| {
                slice
                    .iter()
                    .filter(|m| m.role != MessageRole::System)
                    .count()
            })
            .unwrap_or(0);
        prefix + mid
    }

    /// Extracts the evicted slice from `messages` (same length as `self.messages`).
    pub(crate) fn slice_evicted(self, messages: &[Message]) -> Vec<Message> {
        let mut out = Vec::with_capacity(self.evicted_count());
        out.extend(messages.iter().take(self.prefix_end).cloned());
        if self.mid_end > self.mid_start
            && let Some(slice) = messages.get(self.mid_start..self.mid_end)
        {
            out.extend(slice.iter().cloned());
        }
        out
    }

    /// Builds the post-compression message list from a snapshot (e.g. masked messages)
    /// without mutating the session, so token savings can be checked before committing.
    pub(crate) fn preview_messages(
        self,
        messages: &[Message],
        system_prompt: String,
    ) -> Vec<Message> {
        let mut out = Vec::with_capacity(messages.len().saturating_sub(self.evicted_count()) + 1);
        out.push(Message::new(
            MessageRole::System,
            MessageContent::Text(system_prompt),
        ));
        if self.mid_end > self.mid_start {
            if let Some(kept_user) = messages.get(self.prefix_end..self.mid_start) {
                out.extend(kept_user.iter().cloned());
            }
            if let Some(tail) = messages.get(self.mid_end..) {
                out.extend(tail.iter().cloned());
            }
        } else if let Some(tail) = messages.get(self.prefix_end..) {
            out.extend(tail.iter().cloned());
        }
        out
    }
}

impl Session {
    #[cfg(test)]
    pub fn need_compress(&self, global_compress_threshold: usize) -> bool {
        if self.compressing() {
            return false;
        }
        let threshold = self.compress_threshold.unwrap_or(global_compress_threshold);
        if threshold < 1 {
            return false;
        }
        self.tokens() > self.effective_compress_threshold(threshold)
    }

    /// Returns the configured threshold raised by any active post-compression cooldown
    /// matching `configured_threshold`.
    pub fn effective_compress_threshold(&self, configured_threshold: usize) -> usize {
        if configured_threshold < 1 {
            return 0;
        }
        match self.next_compress_threshold {
            Some((cfg, cooldown)) if cfg == configured_threshold => {
                configured_threshold.max(cooldown)
            }
            _ => configured_threshold,
        }
    }

    /// Updates cooldown state after a compression attempt.
    ///
    /// When a compression is skipped or barely shrinks the context (less than 20%
    /// *and* less than half of `configured_threshold`), raises the next trigger
    /// threshold so the session does not thrash every two tool rounds.
    /// Bound to `configured_threshold`, so changing or disabling the threshold clears it.
    /// Weak outcomes never lower an already active cooldown for the same threshold.
    pub fn record_compress_outcome(
        &mut self,
        configured_threshold: usize,
        before: usize,
        after: usize,
        applied: bool,
    ) {
        if configured_threshold < 1 {
            self.next_compress_threshold = None;
            return;
        }
        let saved = before.saturating_sub(after);
        let effective_shrink =
            applied && after < before && (saved >= before / 5 || saved >= configured_threshold / 2);
        if effective_shrink {
            self.next_compress_threshold = None;
        } else {
            let min_growth = (configured_threshold / 2).max(1);
            let candidate = before.max(configured_threshold).saturating_add(min_growth);
            let next = match self.next_compress_threshold {
                Some((cfg, existing)) if cfg == configured_threshold => existing.max(candidate),
                _ => candidate,
            };
            self.next_compress_threshold = Some((configured_threshold, next));
        }
    }

    pub fn compressing(&self) -> bool {
        self.compressing_id != 0
    }

    pub fn begin_compressing(&mut self) -> u64 {
        let id = next_compressing_id();
        self.compressing_id = id;
        id
    }

    pub fn end_compressing(&mut self, id: u64) {
        if self.compressing_id == id {
            self.compressing_id = 0;
        }
    }

    #[cfg(test)]
    pub fn set_compressing(&mut self, compressing: bool) {
        if compressing {
            if !self.compressing() {
                self.begin_compressing();
            }
        } else {
            self.compressing_id = 0;
        }
    }

    /// Computes the exact cut for a normal (turn-boundary) compression.
    pub(crate) fn turn_compression_cut(&self, keep_last: usize) -> CompressionCut {
        let len = self.messages.len();
        let from = len - keep_last.min(len.saturating_sub(1));
        let start = (from..len)
            .find(|i| self.messages[*i].role.is_user())
            .unwrap_or(len);
        CompressionCut {
            prefix_end: start,
            mid_start: 0,
            mid_end: 0,
        }
    }

    /// Computes the exact cut for a compression in the requested mode, if automatic
    /// compression is actually able to evict messages.
    pub(crate) fn compression_cut(
        &self,
        keep_last: usize,
        in_tool_loop: bool,
    ) -> Option<CompressionCut> {
        let len = self.messages.len();
        if len == 0 || !self.has_user_messages() || keep_last >= len {
            return None;
        }
        if !in_tool_loop {
            let cut = self.turn_compression_cut(keep_last);
            return (cut.evicted_non_system_count(&self.messages) > 0).then_some(cut);
        }
        let last_user = self.messages.iter().rposition(|m| m.role.is_user())?;
        // Keep at least the latest message (the active tool round) during a tool loop.
        let keep = keep_last.max(1);
        let tail_start = len - keep.min(len.saturating_sub(1));
        if tail_start <= last_user {
            let start = (tail_start..len).find(|i| self.messages[*i].role.is_user())?;
            let cut = CompressionCut {
                prefix_end: start,
                mid_start: 0,
                mid_end: 0,
            };
            (cut.evicted_non_system_count(&self.messages) > 0).then_some(cut)
        } else if tail_start.saturating_sub(last_user + 1) >= 2 {
            Some(CompressionCut {
                prefix_end: last_user,
                mid_start: last_user + 1,
                mid_end: tail_start,
            })
        } else {
            None
        }
    }

    /// Whether automatic turn-boundary compression would actually evict at least one
    /// non-system message. Returns `false` when `keep_last >= messages.len()`.
    pub fn can_compress(&self, keep_last: usize) -> bool {
        self.compression_cut(keep_last, false).is_some()
    }

    /// Whether compressing during a tool-call loop can free older messages.
    #[cfg(test)]
    pub fn can_compress_tool_loop(&self, keep_last: usize) -> bool {
        self.compression_cut(keep_last, true).is_some()
    }

    /// Builds the system message text combining the original system prompt and `summary`.
    pub(crate) fn merged_system_prompt(&self, summary: String) -> String {
        match self.system_prompt() {
            Some(system) => format!("{system}\n\n{summary}"),
            None => summary,
        }
    }

    /// Compresses older messages while keeping at least the latest user message and the
    /// active tool round so a multi-round tool loop can continue seamlessly.
    pub fn compress_tool_loop(&mut self, summary: String, keep_last: usize) -> bool {
        let Some(cut) = self.compression_cut(keep_last, true) else {
            return false;
        };
        if cut.mid_end == 0 {
            self.compress(summary, keep_last.max(1));
            return true;
        }
        let prompt = self.merged_system_prompt(summary);
        // Move everything before `last_user` and the older tool rounds between `last_user`
        // and `tail_start` into `compressed_messages`, keeping `last_user` active once.
        self.compressed_messages
            .extend(self.messages.drain(..cut.prefix_end));
        let older_rounds = cut.mid_end - cut.mid_start;
        self.compressed_messages
            .extend(self.messages.drain(1..1 + older_rounds));
        self.compressed_up_to += cut.evicted_count();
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
        let prompt = self.merged_system_prompt(summary);
        let cut = self.turn_compression_cut(keep_last);
        self.compressed_messages
            .extend(self.messages.drain(..cut.prefix_end));
        self.compressed_up_to += cut.prefix_end;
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
    pub(crate) fn put_summary_first(&mut self) {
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
        assert_eq!(
            sent,
            crate::domain::client::Model::total_tokens(&session.messages)
        );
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

    #[test]
    fn can_compress_returns_false_when_keep_last_covers_conversation() {
        let one_turn = session_with_system_and_turns(1);
        assert!(!one_turn.can_compress(6));
        assert!(!one_turn.can_compress(2));
        assert!(!one_turn.can_compress(1));
        assert!(one_turn.can_compress(0));

        let mut two_turns = Session::default();
        two_turns.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        for i in 1..=2 {
            two_turns.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("u{i}")),
            ));
            two_turns.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("a{i}")),
            ));
        }
        // len = 5: keep_last = 6 or 5 must not trigger auto-compress.
        assert!(!two_turns.can_compress(6));
        assert!(!two_turns.can_compress(5));
        assert!(two_turns.can_compress(2));
    }

    #[test]
    fn record_compress_outcome_raises_cooldown_on_weak_shrink_and_clears_on_strong_shrink() {
        let mut session = Session::default();
        assert_eq!(session.effective_compress_threshold(32_000), 32_000);

        // Weak shrink: 91_645 -> 85_688 (5_957 saved: < 20% and < 16_000).
        session.record_compress_outcome(32_000, 91_645, 85_688, true);
        assert_eq!(session.effective_compress_threshold(32_000), 107_645);

        // Rejected (did not shrink): also raises cooldown.
        session.record_compress_outcome(32_000, 110_000, 112_000, false);
        assert_eq!(session.effective_compress_threshold(32_000), 126_000);

        // Strong shrink clears cooldown.
        session.record_compress_outcome(32_000, 130_000, 50_000, true);
        assert_eq!(session.effective_compress_threshold(32_000), 32_000);

        // Cooldown is bound to the configured threshold and never lowered by a smaller weak outcome.
        session.record_compress_outcome(32_000, 91_645, 85_688, true);
        assert_eq!(session.effective_compress_threshold(32_000), 107_645);
        session.record_compress_outcome(32_000, 50_000, 49_000, false);
        assert_eq!(session.effective_compress_threshold(32_000), 107_645);
        assert_eq!(session.effective_compress_threshold(1_000), 1_000);
        assert_eq!(session.effective_compress_threshold(0), 0);

        // No-system tool loop must also honor `keep_last >= len`.
        let mut no_sys = Session::default();
        for i in 1..=2 {
            no_sys.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("u{i}")),
            ));
            no_sys.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("a{i}")),
            ));
        }
        assert!(no_sys.compression_cut(4, true).is_none());
        assert!(no_sys.compression_cut(4, false).is_none());
    }

    #[test]
    fn compression_cut_slices_only_evicted_messages_in_tool_loop() {
        let mut session = session_with_system_and_turns(1);
        for i in 1..=4 {
            session.messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(format!("round-{i}")),
            ));
        }
        let cut = session.compression_cut(1, true).expect("cut expected");
        let evicted: Vec<String> = cut
            .slice_evicted(&session.messages)
            .into_iter()
            .map(|m| m.content.to_text())
            .collect();
        assert_eq!(evicted, ["system prompt", "round-1", "round-2", "round-3"]);
    }
}

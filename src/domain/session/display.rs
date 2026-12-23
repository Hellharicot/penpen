//! Showing a session's history in the terminal, and how full its context is.
use crate::base::{extract_think_tag, sha256, strip_think_tag};
use crate::domain::client::{Message, MessageContent, MessageRole};
use crate::domain::conversation::message_display::render_input;
#[cfg(test)]
use crate::domain::conversation::role::RoleLike;
#[cfg(test)]
use crate::domain::conversation::usage::format_cost;
use crate::domain::session::compress::{
    SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG, extract_session_state_block,
};
use crate::domain::session::state::Session;
use crate::domain::tools::format_tool_detail;
use crate::domain::ui_port::{self as ui, Message as UiMessage};

#[cfg(test)]
use anyhow::Result;

use std::collections::HashMap;

fn resolve_data_url(data_urls: &HashMap<String, String>, data_url: String) -> String {
    if !data_url.starts_with("data:") {
        return data_url;
    }
    data_urls
        .get(&sha256(&data_url))
        .cloned()
        .unwrap_or(data_url)
}

/// Extracts the inner bullets of a `<session_state>…</session_state>` block from a system message.
fn extract_summary_body(messages: &[Message]) -> Option<String> {
    let first = messages.iter().find(|m| m.role == MessageRole::System)?;
    let text = first.content.to_text();
    let block = extract_session_state_block(&text)?;
    let inner = block
        .strip_prefix(SESSION_STATE_OPEN_TAG)?
        .strip_suffix(SESSION_STATE_CLOSE_TAG)?
        .trim();
    (!inner.is_empty()).then(|| inner.to_string())
}

impl Session {
    /// Formats the metadata header lines (path, model, usage, compression stats) without messages.
    #[cfg(test)]
    pub fn render_metadata(&self) -> String {
        let mut items = vec![];

        if let Some(path) = &self.path {
            items.push(("path", path.to_string()));
        }

        items.push(("model", self.model().id()));

        if let Some(role_name) = self.role_name() {
            items.push(("agent", role_name.to_string()));
        }

        if let Some(temperature) = self.temperature() {
            items.push(("temperature", temperature.to_string()));
        }
        if let Some(top_p) = self.top_p() {
            items.push(("top_p", top_p.to_string()));
        }

        if let Some(use_tools) = self.use_tools() {
            items.push(("use_tools", use_tools));
        }

        if let Some(save_session) = self.save_session() {
            items.push(("save_session", save_session.to_string()));
        }

        if let Some(compress_threshold) = self.compress_threshold {
            items.push(("compress_threshold", compress_threshold.to_string()));
        }
        if let Some(compress_keep_last) = self.compress_keep_last {
            items.push(("compress_keep_last", compress_keep_last.to_string()));
        }
        if let Some(compress_merge) = self.compress_merge {
            items.push(("compress_merge", compress_merge.to_string()));
        }

        if self.compressed_up_to > 0 {
            items.push(("compressed_up_to", self.compressed_up_to.to_string()));
        }

        if let Some(max_input_tokens) = self.model().max_input_tokens() {
            items.push(("max_input_tokens", max_input_tokens.to_string()));
        }

        if self.total_input_tokens > 0
            || self.total_output_tokens > 0
            || self.subagent_cost_usd > 0.0
        {
            items.push(("billed_input_tokens", self.total_input_tokens.to_string()));
            items.push(("billed_cached_tokens", self.total_cached_tokens.to_string()));
            items.push(("billed_output_tokens", self.total_output_tokens.to_string()));
            items.push((
                "cache_hit_rate",
                format!(
                    "{:.0}%",
                    crate::domain::conversation::usage::cache_hit_rate(
                        self.total_input_tokens,
                        self.total_cached_tokens
                    ) * 100.0
                ),
            ));
            if self.subagent_input_tokens > 0 || self.subagent_output_tokens > 0 {
                items.push((
                    "subagent_tokens",
                    format!(
                        "{} in ({} cached) / {} out",
                        self.subagent_input_tokens,
                        self.subagent_cached_tokens,
                        self.subagent_output_tokens
                    ),
                ));
                items.push((
                    "subagent_cost_usd",
                    format!("${}", format_cost(self.subagent_cost_usd)),
                ));
            }
            if let Some(cost) = self.total_cost() {
                items.push(("total_cost_usd", format!("${}", format_cost(cost))));
            }
            let notes = self.cost_notes();
            if !notes.is_empty() {
                items.push(("cost_note", notes.join(", ")));
            }
        }

        items
            .iter()
            .map(|(name, value)| format!("{name:<23}{value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Replays the session's full conversation history (compressed + summary + active turns)
    /// through `utils::ui` so the TUI displays structured User blocks, Markdown replies,
    /// foldable tool calls, and clearly distinguished compressed history.
    pub fn replay_history(&self) {
        if self.is_empty() {
            return;
        }
        let resolve_url_fn = |url: &str| resolve_data_url(&self.data_urls, url.to_string());

        let has_compressed = !self.compressed_messages.is_empty();
        if has_compressed {
            let compressed_turns = self
                .compressed_messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count();
            let label = if compressed_turns > 0 {
                let unit = if compressed_turns == 1 {
                    "turn"
                } else {
                    "turns"
                };
                format!("Compressed history ({compressed_turns} {unit})")
            } else {
                "Compressed history".to_string()
            };
            ui::show_message(UiMessage::HistoryDivider {
                label,
                compressed: true,
            });
            for message in &self.compressed_messages {
                emit_history_message(message, true, &resolve_url_fn);
            }
            if let Some(summary) = extract_summary_body(&self.messages) {
                ui::show_message(UiMessage::HistoryCompressedSummary(summary));
            }
            let active_turns = self
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count();
            let active_label = if active_turns > 0 {
                let unit = if active_turns == 1 { "turn" } else { "turns" };
                format!("Active context ({active_turns} {unit})")
            } else {
                "Active context".to_string()
            };
            ui::show_message(UiMessage::HistoryDivider {
                label: active_label,
                compressed: false,
            });
        }

        for message in &self.messages {
            emit_history_message(message, false, &resolve_url_fn);
        }
    }

    #[cfg(test)]
    pub fn render(&self, render: &mut impl FnMut(&str) -> String) -> Result<String> {
        let mut lines: Vec<String> = self
            .render_metadata()
            .lines()
            .map(ToString::to_string)
            .collect();

        lines.push(String::new());

        if !self.is_empty() {
            let resolve_url_fn = |url: &str| resolve_data_url(&self.data_urls, url.to_string());

            if !self.compressed_messages.is_empty() {
                lines.push("───── Compressed history ─────".into());
                for message in &self.compressed_messages {
                    if message.role == MessageRole::System {
                        continue;
                    }
                    render_plain_message(message, render, &resolve_url_fn, &mut lines);
                }
                if let Some(summary) = extract_summary_body(&self.messages) {
                    lines.push("───── Compressed summary ─────".into());
                    lines.push(render(&summary));
                    lines.push(String::new());
                }
                lines.push("───── Active context ─────".into());
            }

            for message in &self.messages {
                if message.role == MessageRole::System {
                    if self.compressed_messages.is_empty() {
                        lines.push(render(&render_input(&message.content, resolve_url_fn)));
                    }
                    continue;
                }
                render_plain_message(message, render, &resolve_url_fn, &mut lines);
            }
        }

        Ok(lines.join("\n"))
    }
}

fn emit_history_message(
    message: &Message,
    compressed: bool,
    resolve_url_fn: &impl Fn(&str) -> String,
) {
    match message.role {
        MessageRole::System => {}
        MessageRole::User => {
            let text = match &message.content {
                MessageContent::Text(t) => t.clone(),
                other => render_input(other, resolve_url_fn),
            };
            ui::show_message(UiMessage::HistoryUser { text, compressed });
        }
        MessageRole::Assistant => {
            if let MessageContent::Text(text) = &message.content {
                let thinking = extract_think_tag(text).unwrap_or_default();
                let answer = strip_think_tag(text).to_string();
                ui::show_message(UiMessage::HistoryAssistant {
                    thinking,
                    answer,
                    compressed,
                });
            }
        }
        MessageRole::Tool => {
            if let MessageContent::ToolCalls(calls) = &message.content {
                if !calls.text.trim().is_empty() {
                    let thinking = extract_think_tag(&calls.text).unwrap_or_default();
                    let answer = strip_think_tag(&calls.text).to_string();
                    ui::show_message(UiMessage::HistoryAssistant {
                        thinking,
                        answer,
                        compressed,
                    });
                }
                for result in &calls.tool_results {
                    let detail = format_tool_detail(&result.call.arguments);
                    ui::show_message(UiMessage::HistoryToolCall {
                        name: result.call.name.clone(),
                        detail,
                        compressed,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
fn render_plain_message(
    message: &Message,
    render: &mut impl FnMut(&str) -> String,
    resolve_url_fn: &impl Fn(&str) -> String,
    lines: &mut Vec<String>,
) {
    match message.role {
        MessageRole::System => {
            lines.push(render(&render_input(&message.content, resolve_url_fn)));
        }
        MessageRole::Assistant => {
            if let MessageContent::Text(text) = &message.content {
                lines.push(render(text));
            }
            lines.push(String::new());
        }
        MessageRole::User => {
            lines.push(format!(
                ">> {}",
                render_input(&message.content, resolve_url_fn)
            ));
        }
        MessageRole::Tool => {
            lines.push(render_input(&message.content, resolve_url_fn));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::client::Message;
    use crate::domain::ui_port::recorder::record;

    fn render_session(session: &Session) -> String {
        session
            .render(&mut |text| text.to_string())
            .expect("render failed")
    }

    #[test]
    fn render_shows_compressed_up_to_after_compression() {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        for i in 0..4 {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("msg{}", i + 1)),
            ));
        }
        session.compress("summary".into(), 2);
        assert_eq!(session.compressed_up_to, 3);

        let output = render_session(&session);
        let line = output
            .lines()
            .find(|line| line.starts_with("compressed_up_to"))
            .unwrap_or_else(|| panic!("expected `compressed_up_to` in the output, got:\n{output}"));
        assert!(
            line.trim_end().ends_with('3'),
            "expected value 3 on `compressed_up_to` line, got: {line:?}"
        );
        // Compressed messages are included instead of truncated away.
        assert!(output.contains("Compressed history"), "{output}");
        assert!(output.contains("msg1"), "{output}");
        assert!(output.contains("msg2"), "{output}");
        assert!(output.contains("Active context"), "{output}");
        assert!(output.contains("msg3"), "{output}");
        assert!(output.contains("msg4"), "{output}");
    }

    #[test]
    fn render_omits_compressed_up_to_when_nothing_compressed() {
        let session = Session::default();
        let output = render_session(&session);
        assert!(!output.contains("compressed_up_to"));
    }

    #[test]
    fn replay_history_distinguishes_compressed_and_active_messages_with_summary() {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        session.messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("old question".into()),
        ));
        session.messages.push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("<think>old thought</think>old answer".into()),
        ));
        session.messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("recent question".into()),
        ));
        session.messages.push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("recent answer".into()),
        ));
        session.compress(
            "<session_state>\n- INTENT: test replay\n</session_state>".into(),
            2,
        );

        let shown = record(&[], || session.replay_history());
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryDivider {
                compressed: true,
                ..
            }
        )));
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryUser { text, compressed: true } if text == "old question"
        )));
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryAssistant { thinking, answer, compressed: true }
                if thinking == "old thought" && answer == "old answer"
        )));
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryCompressedSummary(s) if s.contains("INTENT: test replay")
        )));
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryDivider {
                compressed: false,
                ..
            }
        )));
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryUser { text, compressed: false } if text == "recent question"
        )));
        assert!(shown.iter().any(|m| matches!(
            m,
            UiMessage::HistoryAssistant { answer, compressed: false, .. } if answer == "recent answer"
        )));
    }
}

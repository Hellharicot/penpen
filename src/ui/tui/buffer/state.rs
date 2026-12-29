use super::super::event::StreamChunk;
use super::blocks::{ReplyChunkTarget, apply_stream_chunk};
use super::circuit::{BufferRenderCache, CircuitBuffer};
use super::types::Entry;
use crate::base::style::Line as StyledLine;
use crate::domain::ui_port::Message;

use std::time::Instant;

impl CircuitBuffer {
    fn mark_dirty_from(&mut self, idx: usize) {
        self.render_cache.dirty_from = Some(match self.render_cache.dirty_from {
            Some(prev) => prev.min(idx),
            None => idx,
        });
    }

    pub fn is_active(&self) -> bool {
        self.busy || self.spinner.is_some() || self.is_streaming()
    }

    pub fn is_streaming(&self) -> bool {
        matches!(
            self.entries.last(),
            Some(Entry::Reply {
                streaming: true,
                ..
            })
        )
    }

    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    pub fn bump_unread(&mut self, is_visible: bool) {
        if !is_visible {
            self.unread = self.unread.saturating_add(1);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.scroll_from_bottom = 0;
        self.last_scroll_top = 0;
        self.last_total_lines = 0;
        self.last_copy_lines.clear();
        self.fold_anchors.clear();
        self.unread = 0;
        self.render_cache = BufferRenderCache::default();
    }

    pub fn push_user(&mut self, text: String) {
        let idx = self.entries.len();
        self.entries.push(Entry::User {
            text,
            compressed: false,
        });
        self.mark_dirty_from(idx);
        self.scroll_from_bottom = 0;
    }

    pub fn push_command(&mut self, text: String) {
        let idx = self.entries.len();
        self.entries.push(Entry::Command(text));
        self.mark_dirty_from(idx);
        self.scroll_from_bottom = 0;
    }

    pub fn push_message(&mut self, message: Message) {
        let idx = self.entries.len();
        match message {
            Message::ToolCall { name, detail } => {
                self.entries.push(Entry::ToolCall {
                    name,
                    detail,
                    folded: self.default_fold_tools,
                    started_at: Instant::now(),
                    duration: None,
                    compressed: false,
                    historical: false,
                });
            }
            Message::HistoryUser { text, compressed } => {
                self.entries.push(Entry::User { text, compressed });
            }
            Message::HistoryAssistant {
                thinking,
                answer,
                compressed,
            } => {
                self.entries.push(Entry::Reply {
                    thinking,
                    answer,
                    streaming: false,
                    thinking_folded: None,
                    started_at: Instant::now(),
                    thinking_started: None,
                    thinking_duration: None,
                    finished_duration: None,
                    compressed,
                    historical: true,
                    cache: None,
                });
            }
            Message::HistoryToolCall {
                name,
                detail,
                compressed,
            } => {
                self.entries.push(Entry::ToolCall {
                    name,
                    detail,
                    folded: compressed || self.default_fold_tools,
                    started_at: Instant::now(),
                    duration: None,
                    compressed,
                    historical: true,
                });
            }
            Message::HistoryCompressedSummary(summary) => {
                self.entries.push(Entry::CompressedSummary {
                    summary,
                    folded: false,
                });
            }
            Message::HistoryDivider { label, compressed } => {
                self.entries
                    .push(Entry::HistoryDivider { label, compressed });
            }
            other => self.entries.push(Entry::Message(other)),
        }
        self.mark_dirty_from(idx);
    }

    /// Freezes the elapsed duration of the most recent unfinished tool call (LIFO for nested calls).
    pub fn tool_end(&mut self) {
        let mut updated = None;
        for (idx, entry) in self.entries.iter_mut().enumerate().rev() {
            if let Entry::ToolCall {
                started_at,
                duration,
                historical: false,
                ..
            } = entry
                && duration.is_none()
            {
                *duration = Some(started_at.elapsed());
                updated = Some(idx);
                break;
            }
        }
        if let Some(idx) = updated {
            self.mark_dirty_from(idx);
        }
    }

    /// Safety net when a turn ends: ensures no tool call remains stuck in the running state.
    pub fn finish_active_tools(&mut self) {
        let mut first_updated = None;
        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if let Entry::ToolCall {
                started_at,
                duration,
                historical: false,
                ..
            } = entry
                && duration.is_none()
            {
                *duration = Some(started_at.elapsed());
                first_updated.get_or_insert(idx);
            }
        }
        if let Some(idx) = first_updated {
            self.mark_dirty_from(idx);
        }
    }

    /// Returns all currently running non-historical tool calls `(name, started_at)` in start order.
    pub fn active_tools(&self) -> Vec<(&str, Instant)> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::ToolCall {
                    name,
                    started_at,
                    duration: None,
                    historical: false,
                    ..
                } => Some((name.as_str(), *started_at)),
                _ => None,
            })
            .collect()
    }

    /// Returns live streaming phase label and start time when a reply is actively streaming.
    pub fn live_stream_status(&self) -> Option<(&'static str, Instant)> {
        let Entry::Reply {
            streaming: true,
            answer,
            started_at,
            thinking_started,
            ..
        } = self.entries.last()?
        else {
            return None;
        };
        if !answer.is_empty() {
            return Some(("Responding", *started_at));
        }
        match thinking_started {
            Some(ts) => Some(("Thinking", *ts)),
            None => Some(("Generating", *started_at)),
        }
    }

    pub fn push_styled(&mut self, lines: Vec<StyledLine>) {
        let idx = self.entries.len();
        self.entries.push(Entry::Styled(lines));
        self.mark_dirty_from(idx);
    }

    pub fn push_step(&mut self, text: String) {
        let idx = self.entries.len();
        self.entries.push(Entry::Step(text));
        self.mark_dirty_from(idx);
    }

    pub fn push_error(&mut self, text: String) {
        let idx = self.entries.len();
        self.entries.push(Entry::Error(text));
        self.mark_dirty_from(idx);
    }

    pub fn start_line(&mut self) {
        let mut updated = false;
        if let Some(Entry::Reply {
            streaming,
            started_at,
            thinking_started,
            thinking_duration,
            finished_duration,
            ..
        }) = self.entries.last_mut()
            && *streaming
        {
            *streaming = false;
            if thinking_duration.is_none()
                && let Some(ts) = *thinking_started
            {
                *thinking_duration = Some(ts.elapsed());
            }
            if finished_duration.is_none() {
                *finished_duration = Some(started_at.elapsed());
            }
            updated = true;
        }
        if updated {
            self.mark_dirty_from(self.entries.len() - 1);
        }
    }

    pub fn stream_start(&mut self) {
        let idx = self.entries.len();
        self.entries.push(Entry::Reply {
            thinking: String::new(),
            answer: String::new(),
            streaming: true,
            thinking_folded: None,
            started_at: Instant::now(),
            thinking_started: None,
            thinking_duration: None,
            finished_duration: None,
            compressed: false,
            historical: false,
            cache: None,
        });
        self.mark_dirty_from(idx);
    }

    pub fn stream_chunk(&mut self, chunk: StreamChunk) {
        if !self.is_streaming() && !matches!(chunk, StreamChunk::Done) {
            self.stream_start();
        }
        let mut updated = false;
        if let Some(Entry::Reply {
            thinking,
            answer,
            streaming,
            started_at,
            thinking_started,
            thinking_duration,
            finished_duration,
            cache,
            ..
        }) = self.entries.last_mut()
        {
            apply_stream_chunk(
                chunk,
                ReplyChunkTarget {
                    streaming,
                    thinking,
                    answer,
                    started_at: *started_at,
                    thinking_started,
                    thinking_duration,
                    finished_duration,
                },
            );
            *cache = None;
            updated = true;
        }
        if updated {
            self.mark_dirty_from(self.entries.len() - 1);
        }
    }

    pub fn stream_end(&mut self) {
        let last_idx = self.entries.len().checked_sub(1);
        let mut updated = false;
        if let Some(Entry::Reply {
            thinking,
            answer,
            streaming,
            started_at,
            thinking_started,
            thinking_duration,
            finished_duration,
            cache,
            ..
        }) = self.entries.last_mut()
        {
            *streaming = false;
            if thinking_duration.is_none()
                && let Some(ts) = *thinking_started
            {
                *thinking_duration = Some(ts.elapsed());
            }
            if finished_duration.is_none() {
                *finished_duration = Some(started_at.elapsed());
            }
            *cache = None;
            updated = true;
            if thinking.is_empty() && answer.is_empty() {
                self.entries.pop();
            }
        }
        if updated && let Some(idx) = last_idx {
            self.mark_dirty_from(idx);
        }
    }

    pub fn set_spinner(&mut self, message: Option<String>) {
        self.spinner = message.map(|msg| (msg, Instant::now()));
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    /// Computes `scroll_top` for the current frame while anchoring the viewport whenever the
    /// user has scrolled up: new lines streaming in below never pull the view downward.
    pub fn resolve_scroll_top(
        &mut self,
        total_lines: usize,
        view_height: usize,
        width: u16,
    ) -> usize {
        if self.scroll_from_bottom > 0
            && self.last_render_width == width
            && total_lines > self.last_total_lines
        {
            self.scroll_from_bottom = self
                .scroll_from_bottom
                .saturating_add(total_lines - self.last_total_lines);
        }
        let max_scroll = total_lines.saturating_sub(view_height);
        if self.scroll_from_bottom > max_scroll {
            self.scroll_from_bottom = max_scroll;
        }
        let scroll_top = max_scroll.saturating_sub(self.scroll_from_bottom);
        self.last_scroll_top = scroll_top;
        self.last_total_lines = total_lines;
        self.last_render_width = width;
        scroll_top
    }

    /// Toggles the fold state of a reasoning or tool-call header rendered at `visual_line`.
    /// Returns `true` if a foldable header was found and toggled.
    pub fn toggle_fold_at_visual_line(
        &mut self,
        visual_line: usize,
        global_show_thinking: bool,
    ) -> bool {
        let Some(&(_, entry_idx)) = self
            .fold_anchors
            .iter()
            .find(|&&(line_idx, _)| line_idx == visual_line)
        else {
            return false;
        };
        let changed = match self.entries.get_mut(entry_idx) {
            Some(Entry::ToolCall { detail, folded, .. }) if !detail.is_empty() => {
                *folded = !*folded;
                true
            }
            Some(Entry::Reply {
                thinking,
                thinking_folded,
                cache,
                ..
            }) if !thinking.trim().is_empty() => {
                let currently_shown = thinking_folded.map(|f| !f).unwrap_or(global_show_thinking);
                *thinking_folded = Some(currently_shown);
                *cache = None;
                true
            }
            Some(Entry::CompressedSummary { folded, .. }) => {
                *folded = !*folded;
                true
            }
            _ => false,
        };
        if changed {
            self.mark_dirty_from(entry_idx);
        }
        changed
    }

    /// Folds or unfolds all tool-call detail blocks and sets the default for new tool calls (`Alt+T`).
    pub fn set_all_tools_folded(&mut self, folded: bool) {
        self.default_fold_tools = folded;
        let mut first_changed = None;
        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if let Entry::ToolCall {
                detail, folded: f, ..
            } = entry
                && !detail.is_empty()
                && *f != folded
            {
                *f = folded;
                first_changed.get_or_insert(idx);
            }
        }
        if let Some(idx) = first_changed {
            self.mark_dirty_from(idx);
        }
    }

    /// Resets per-reply reasoning fold overrides when the user toggles global `Alt+R`.
    pub fn clear_thinking_fold_overrides(&mut self) {
        let mut first_changed = None;
        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if let Entry::Reply {
                thinking_folded,
                cache,
                ..
            } = entry
                && thinking_folded.take().is_some()
            {
                *cache = None;
                first_changed.get_or_insert(idx);
            }
        }
        if let Some(idx) = first_changed {
            self.mark_dirty_from(idx);
        }
    }
}

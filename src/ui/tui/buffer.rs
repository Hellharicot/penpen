//! Per-circuit structured conversation buffer with cached Markdown rendering,
//! live reasoning folding, and manual-vs-auto-follow scrolling.
use super::event::StreamChunk;
use super::style::{ansi_to_lines, to_ratatui_lines, to_ratatui_style};
use crate::base::icons::{
    ARCHIVE, CLOCK, FAILED, HOURGLASS, NEXT, OK, PAUSED, REASONING, TOOLS, WARNING,
};
use crate::base::style::{Color, Line as StyledLine, Palette, Role, Style};
use crate::domain::ui_port::{Kind, Message};
use crate::ui::mascot;
use crate::ui::render::{MarkdownRender, RenderOptions, WrapJoin, highlight_code_lines};

use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use unicode_width::UnicodeWidthChar;

use std::time::{Duration, Instant};

/// Formats an elapsed duration compactly (`0.4s`, `12s`, `1m 05s`).
pub fn format_elapsed(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 10 {
        format!("{:.1}s", d.as_secs_f64())
    } else if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// Copy-extraction metadata for one visual line in a rendered buffer or viewer.
/// Tracks which columns contain genuine text (excluding borders, gutters, and padding)
/// and how wrapped visual lines should be rejoined when copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyLine {
    /// Full rendered plain text of the visual line (display columns match screen cells).
    pub text: String,
    /// First display column belonging to copyable text.
    pub content_start: usize,
    /// Exclusive end display column of copyable text.
    pub content_end: usize,
    /// True for pure UI chrome lines (e.g. code-box borders `╭─...╮`, `╰...╯`, dividers, spinners).
    pub chrome_only: bool,
    /// How this line joins with the preceding visual line when selected continuously.
    pub wrap_join: WrapJoin,
}

impl CopyLine {
    pub fn plain(text: String) -> Self {
        let w = display_width(&text);
        Self {
            text,
            content_start: 0,
            content_end: w,
            chrome_only: false,
            wrap_join: WrapJoin::Newline,
        }
    }

    pub fn chrome(text: String) -> Self {
        Self {
            text,
            content_start: 0,
            content_end: 0,
            chrome_only: true,
            wrap_join: WrapJoin::Newline,
        }
    }

    pub fn with_bounds(
        text: String,
        content_start: usize,
        content_end: usize,
        wrap_join: WrapJoin,
    ) -> Self {
        Self {
            text,
            content_start,
            content_end: content_end.max(content_start),
            chrome_only: false,
            wrap_join,
        }
    }
}

#[derive(Debug, Clone)]
struct RenderedLine {
    rat: RatLine<'static>,
    copy: CopyLine,
}

impl RenderedLine {
    fn blank() -> Self {
        Self {
            rat: RatLine::default(),
            copy: CopyLine::plain(String::new()),
        }
    }

    fn plain(rat: RatLine<'static>) -> Self {
        let text = rat.to_string();
        Self {
            rat,
            copy: CopyLine::plain(text),
        }
    }

    fn chrome(rat: RatLine<'static>) -> Self {
        let text = rat.to_string();
        Self {
            rat,
            copy: CopyLine::chrome(text),
        }
    }

    fn with_bounds(
        rat: RatLine<'static>,
        content_start: usize,
        content_end: usize,
        wrap_join: WrapJoin,
    ) -> Self {
        let text = rat.to_string();
        Self {
            rat,
            copy: CopyLine::with_bounds(text, content_start, content_end, wrap_join),
        }
    }
}

#[derive(Debug, Clone)]
struct ReplyCache {
    width: u16,
    effective_show_thinking: bool,
    color: bool,
    palette: Palette,
    resolved_code_bg: Color,
    thinking_len: usize,
    answer_len: usize,
    thinking_body: Vec<RenderedLine>,
    answer_lines: Vec<RenderedLine>,
}

#[derive(Debug, Clone)]
enum Entry {
    User {
        text: String,
        compressed: bool,
    },
    Command(String),
    Reply {
        thinking: String,
        answer: String,
        streaming: bool,
        thinking_folded: Option<bool>,
        started_at: Instant,
        thinking_started: Option<Instant>,
        thinking_duration: Option<Duration>,
        finished_duration: Option<Duration>,
        compressed: bool,
        historical: bool,
        cache: Option<ReplyCache>,
    },
    ToolCall {
        name: String,
        detail: String,
        folded: bool,
        started_at: Instant,
        duration: Option<Duration>,
        compressed: bool,
        historical: bool,
    },
    CompressedSummary {
        summary: String,
        folded: bool,
    },
    HistoryDivider {
        label: String,
        compressed: bool,
    },
    Styled(Vec<StyledLine>),
    Message(Message),
    Step(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq)]
struct BufferRenderKey {
    width: u16,
    user_block_width: u16,
    palette: Palette,
    resolved_code_bg: Color,
    color: bool,
    show_thinking: bool,
}

#[derive(Debug, Default)]
struct BufferRenderCache {
    key: Option<BufferRenderKey>,
    lines: Vec<RatLine<'static>>,
    /// Starting visual line index in `lines` / `last_copy_lines` for each entry in `entries`.
    entry_offsets: Vec<usize>,
    /// Length of `last_copy_lines` matching `lines` (excluding transient idle/spinner lines).
    base_copy_len: usize,
    /// Formatted timer strings captured for live entries `(entry_idx, label)` so timers tick
    /// accurately without rebuilding earlier history.
    live_timers: Vec<(usize, String)>,
    /// Lowest entry index that needs to be re-rendered on the next draw, if any.
    dirty_from: Option<usize>,
}

fn live_entry_timer_label(entry: Option<&Entry>) -> Option<String> {
    match entry? {
        Entry::ToolCall {
            started_at,
            duration: None,
            historical: false,
            ..
        } => Some(format_elapsed(started_at.elapsed())),
        Entry::Reply {
            thinking,
            thinking_started: Some(ts),
            thinking_duration: None,
            ..
        } if !thinking.trim().is_empty() => Some(format_elapsed(ts.elapsed())),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub struct CircuitBuffer {
    entries: Vec<Entry>,
    pub scroll_from_bottom: usize,
    pub last_scroll_top: usize,
    pub last_total_lines: usize,
    pub last_render_width: u16,
    pub last_copy_lines: Vec<CopyLine>,
    pub fold_anchors: Vec<(usize, usize)>,
    pub default_fold_tools: bool,
    pub spinner: Option<(String, Instant)>,
    pub busy: bool,
    pub unread: usize,
    render_cache: BufferRenderCache,
}

impl CircuitBuffer {
    fn mark_dirty_from(&mut self, idx: usize) {
        self.render_cache.dirty_from = Some(match self.render_cache.dirty_from {
            Some(prev) => prev.min(idx),
            None => idx,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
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

    /// Returns the innermost currently running tool call `(name, started_at)`, if any.
    pub fn active_tool(&self) -> Option<(&str, Instant)> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::ToolCall {
                name,
                started_at,
                duration: None,
                historical: false,
                ..
            } => Some((name.as_str(), *started_at)),
            _ => None,
        })
    }

    /// Returns live streaming phase label and start time when a reply is actively streaming.
    pub fn live_stream_status(&self) -> Option<(&'static str, Instant)> {
        match self.entries.last()? {
            Entry::Reply {
                streaming: true,
                answer,
                started_at,
                thinking_started,
                ..
            } => {
                if answer.is_empty() {
                    if let Some(ts) = thinking_started {
                        Some(("Thinking", *ts))
                    } else {
                        Some(("Generating", *started_at))
                    }
                } else {
                    Some(("Responding", *started_at))
                }
            }
            _ => None,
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
            match chunk {
                StreamChunk::Thinking(text) => {
                    thinking_started.get_or_insert_with(Instant::now);
                    thinking.push_str(&text);
                    *cache = None;
                }
                StreamChunk::Text(text) => {
                    if thinking_duration.is_none()
                        && let Some(ts) = *thinking_started
                    {
                        *thinking_duration = Some(ts.elapsed());
                    }
                    answer.push_str(&text);
                    *cache = None;
                }
                StreamChunk::Done => {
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
                }
            }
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

    pub fn scroll_to_top(&mut self, total_lines: usize, view_height: usize) {
        self.scroll_from_bottom = total_lines.saturating_sub(view_height);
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

    /// Renders all entries into pre-wrapped visual lines of at most `width` cells.
    /// User prompts are rendered as right-aligned chat blocks of `user_block_width` cells.
    pub fn render_lines(
        &mut self,
        width: u16,
        user_block_width: u16,
        palette: &Palette,
        color: bool,
        show_thinking: bool,
    ) -> Vec<RatLine<'static>> {
        self.ensure_rendered(width, user_block_width, palette, color, show_thinking);
        self.render_cache.lines.clone()
    }

    /// Returns the number of cached visual lines for `self.entries` (without transient extras).
    pub fn rendered_line_count(&self) -> usize {
        self.render_cache.lines.len()
    }

    /// Replaces any transient trailing copy lines (e.g. idle notice or live spinner) without
    /// rebuilding the cached history copy lines.
    pub fn set_extra_copy_lines(&mut self, extras: &[CopyLine]) {
        self.last_copy_lines
            .truncate(self.render_cache.base_copy_len);
        self.last_copy_lines.extend_from_slice(extras);
    }

    /// Clones only the viewport slice `[scroll_top, scroll_top + height)` from the cached buffer
    /// lines followed by any transient trailing lines (e.g. idle notice or live spinner).
    pub fn rendered_slice_with_extras(
        &self,
        scroll_top: usize,
        height: usize,
        extras: &[RatLine<'static>],
    ) -> Vec<RatLine<'static>> {
        let end = scroll_top.saturating_add(height);
        let base_len = self.render_cache.lines.len();
        let mut visible = Vec::with_capacity(height.min(base_len.saturating_add(extras.len())));
        if scroll_top < base_len {
            let base_end = end.min(base_len);
            visible.extend_from_slice(&self.render_cache.lines[scroll_top..base_end]);
        }
        if end > base_len && !extras.is_empty() {
            let extra_start = scroll_top.saturating_sub(base_len);
            if extra_start < extras.len() {
                let extra_end = end.saturating_sub(base_len).min(extras.len());
                visible.extend_from_slice(&extras[extra_start..extra_end]);
            }
        }
        visible
    }

    /// Ensures the cached visual lines, `fold_anchors`, and base `last_copy_lines` are up to
    /// date for the given layout parameters. When nothing changed (or only the tail changed),
    /// earlier entries are reused without re-rendering or cloning.
    pub fn ensure_rendered(
        &mut self,
        width: u16,
        user_block_width: u16,
        palette: &Palette,
        color: bool,
        show_thinking: bool,
    ) {
        let resolved_code_bg = palette.color(Role::CodeBg);
        let key = BufferRenderKey {
            width,
            user_block_width,
            palette: palette.clone(),
            resolved_code_bg,
            color,
            show_thinking,
        };
        let key_changed = self.render_cache.key.as_ref() != Some(&key);
        let mut dirty_from = if key_changed {
            Some(0)
        } else {
            self.render_cache.dirty_from.take()
        };
        self.render_cache.dirty_from = None;

        // Check live elapsed timers only when not already rebuilding from an earlier entry.
        let cached_len = self.render_cache.entry_offsets.len();
        if cached_len < self.entries.len() {
            dirty_from = Some(dirty_from.map_or(cached_len, |p| p.min(cached_len)));
        } else if cached_len > self.entries.len() {
            dirty_from = Some(dirty_from.map_or(self.entries.len(), |p| p.min(self.entries.len())));
        }
        if dirty_from != Some(0) {
            for &(idx, ref prev_label) in &self.render_cache.live_timers {
                if dirty_from.is_some_and(|d| idx >= d) {
                    continue;
                }
                let cur_label = live_entry_timer_label(self.entries.get(idx));
                if cur_label.as_deref() != Some(prev_label.as_str()) {
                    dirty_from = Some(dirty_from.map_or(idx, |p| p.min(idx)));
                }
            }
        }

        let Some(raw_start) = dirty_from else {
            // Cache hit: drop any transient trailing copy lines left from a previous frame.
            self.last_copy_lines
                .truncate(self.render_cache.base_copy_len);
            return;
        };

        let start = if key_changed {
            0
        } else {
            raw_start
                .min(self.render_cache.entry_offsets.len())
                .min(self.entries.len())
        };

        if start == 0 {
            self.render_cache.lines.clear();
            self.last_copy_lines.clear();
            self.render_cache.entry_offsets.clear();
            self.fold_anchors.clear();
            self.render_cache.live_timers.clear();
        } else if start < self.render_cache.entry_offsets.len() {
            let cut_line = self.render_cache.entry_offsets[start];
            self.render_cache.lines.truncate(cut_line);
            self.last_copy_lines.truncate(cut_line);
            self.render_cache.entry_offsets.truncate(start);
            while self
                .fold_anchors
                .last()
                .is_some_and(|&(_, idx)| idx >= start)
            {
                self.fold_anchors.pop();
            }
            self.render_cache
                .live_timers
                .retain(|&(idx, _)| idx < start);
        } else {
            // Appending after the last cached entry: drop any transient trailing copy lines.
            self.last_copy_lines
                .truncate(self.render_cache.base_copy_len);
        }

        self.render_cache.key = Some(key);
        let max_w = width.max(10) as usize;
        let user_w = (user_block_width as usize).min(max_w).max(6.min(max_w));
        let mut out: Vec<RenderedLine> = Vec::new();
        let base_lines_len = self.render_cache.lines.len();
        for (offset, entry) in self.entries[start..].iter_mut().enumerate() {
            let entry_idx = start + offset;
            let entry_line_start = base_lines_len + out.len();
            self.render_cache.entry_offsets.push(entry_line_start);
            if let Some(label) = live_entry_timer_label(Some(entry)) {
                self.render_cache.live_timers.push((entry_idx, label));
            }
            let has_prior_lines = entry_line_start > 0;
            match entry {
                Entry::User { text, compressed } => {
                    if has_prior_lines {
                        out.push(RenderedLine::blank());
                    }
                    if *compressed {
                        let inner_w = max_w.saturating_sub(2).max(10);
                        let c_user_w = user_w.min(inner_w);
                        let lines = render_user_block(text, inner_w, c_user_w, palette, color);
                        out.extend(with_compressed_gutter(lines, palette, color));
                    } else {
                        out.extend(render_user_block(text, max_w, user_w, palette, color));
                    }
                    out.push(RenderedLine::blank());
                }
                Entry::Command(text) => {
                    let prefix_style =
                        to_ratatui_style(Style::role(Role::UiAccent), palette, color);
                    let cmd_style = to_ratatui_style(Style::role(Role::Dim), palette, color);
                    let line = RatLine::from(vec![
                        RatSpan::styled("› ", prefix_style),
                        RatSpan::styled(text.clone(), cmd_style),
                    ]);
                    out.extend(wrap_line_rendered(line, max_w, 2, WrapJoin::Newline));
                }
                Entry::Reply {
                    thinking,
                    answer,
                    streaming,
                    thinking_folded,
                    started_at: _,
                    thinking_started,
                    thinking_duration,
                    finished_duration,
                    compressed,
                    historical,
                    cache,
                } => {
                    let effective_show = thinking_folded.map(|f| !f).unwrap_or(show_thinking);
                    let trimmed_think = thinking.trim();
                    if !trimmed_think.is_empty() {
                        self.fold_anchors
                            .push((base_lines_len + out.len(), entry_idx));
                    }
                    let body_w = if *compressed {
                        max_w.saturating_sub(2).max(10)
                    } else {
                        max_w
                    };
                    let hit = cache.as_ref().is_some_and(|c| {
                        c.width == body_w as u16
                            && c.effective_show_thinking == effective_show
                            && c.color == color
                            && c.palette == *palette
                            && c.resolved_code_bg == resolved_code_bg
                            && c.thinking_len == thinking.len()
                            && c.answer_len == answer.len()
                    });
                    if !hit {
                        let (thinking_body, answer_lines) = render_reply_bodies(
                            trimmed_think,
                            answer,
                            body_w,
                            palette,
                            color,
                            effective_show,
                        );
                        *cache = Some(ReplyCache {
                            width: body_w as u16,
                            effective_show_thinking: effective_show,
                            color,
                            palette: palette.clone(),
                            resolved_code_bg,
                            thinking_len: thinking.len(),
                            answer_len: answer.len(),
                            thinking_body,
                            answer_lines,
                        });
                    }
                    let mut reply_lines = Vec::new();
                    if !trimmed_think.is_empty() {
                        let think_dur =
                            thinking_duration.or_else(|| thinking_started.map(|ts| ts.elapsed()));
                        let dur_str = think_dur.map(format_elapsed).unwrap_or_default();
                        let dim = to_ratatui_style(
                            Style {
                                italic: true,
                                ..Style::role(Role::Dim)
                            },
                            palette,
                            color,
                        );
                        if effective_show {
                            let label = if dur_str.is_empty() {
                                format!("▾ {REASONING} Reasoning")
                            } else {
                                format!("▾ {REASONING} Reasoning ({dur_str})")
                            };
                            reply_lines.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
                                label, dim,
                            ))));
                            if let Some(c) = cache.as_ref() {
                                reply_lines.extend(c.thinking_body.iter().cloned());
                            }
                            reply_lines.push(RenderedLine::blank());
                        } else {
                            let count = trimmed_think.lines().count();
                            let label = if dur_str.is_empty() {
                                format!("▸ {REASONING} Reasoning ({count} lines — Alt+R to show)")
                            } else {
                                format!(
                                    "▸ {REASONING} Reasoning ({count} lines · {dur_str} — Alt+R to show)"
                                )
                            };
                            reply_lines.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
                                label, dim,
                            ))));
                        }
                    }
                    if let Some(c) = cache.as_ref() {
                        reply_lines.extend(c.answer_lines.iter().cloned());
                    }
                    if !*streaming
                        && !*historical
                        && !answer.is_empty()
                        && let Some(total) = *finished_duration
                    {
                        let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
                        let summary = match *thinking_duration {
                            Some(td) => format!(
                                "  {CLOCK} {} (thinking {})",
                                format_elapsed(total),
                                format_elapsed(td)
                            ),
                            None => format!("  {CLOCK} {}", format_elapsed(total)),
                        };
                        reply_lines.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
                            summary, dim,
                        ))));
                    }
                    if *compressed {
                        out.extend(with_compressed_gutter(reply_lines, palette, color));
                    } else {
                        out.extend(reply_lines);
                    }
                }
                Entry::ToolCall {
                    name,
                    detail,
                    folded,
                    started_at,
                    duration,
                    compressed,
                    historical,
                } => {
                    if !detail.is_empty() {
                        self.fold_anchors
                            .push((base_lines_len + out.len(), entry_idx));
                    }
                    let tool_w = if *compressed {
                        max_w.saturating_sub(2).max(10)
                    } else {
                        max_w
                    };
                    let lines = render_tool_call(
                        name,
                        detail,
                        *folded,
                        *started_at,
                        *duration,
                        *historical,
                        tool_w,
                        palette,
                        color,
                    );
                    if *compressed {
                        out.extend(with_compressed_gutter(lines, palette, color));
                    } else {
                        out.extend(lines);
                    }
                }
                Entry::CompressedSummary { summary, folded } => {
                    if has_prior_lines {
                        out.push(RenderedLine::blank());
                    }
                    self.fold_anchors
                        .push((base_lines_len + out.len(), entry_idx));
                    let header_style = to_ratatui_style(
                        Style {
                            bold: true,
                            ..Style::role(Role::Warning)
                        },
                        palette,
                        color,
                    );
                    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
                    let count = summary.lines().filter(|l| !l.trim().is_empty()).count();
                    if *folded {
                        out.push(RenderedLine::chrome(RatLine::from(vec![RatSpan::styled(
                            format!(
                                "▸ {ARCHIVE} Compressed summary ({count} items — click to expand)"
                            ),
                            header_style,
                        )])));
                    } else {
                        out.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
                            format!("▾ {ARCHIVE} Compressed summary"),
                            header_style,
                        ))));
                        render_indented_block(summary, max_w, dim, dim, &mut out);
                    }
                    out.push(RenderedLine::blank());
                }
                Entry::HistoryDivider { label, compressed } => {
                    if has_prior_lines {
                        out.push(RenderedLine::blank());
                    }
                    let style = if *compressed {
                        to_ratatui_style(
                            Style {
                                italic: true,
                                ..Style::role(Role::Dim)
                            },
                            palette,
                            color,
                        )
                    } else {
                        to_ratatui_style(
                            Style {
                                bold: true,
                                ..Style::role(Role::UiAccent)
                            },
                            palette,
                            color,
                        )
                    };
                    let text = if *compressed {
                        format!("───── {ARCHIVE} {label} ─────")
                    } else {
                        format!("───── {label} ─────")
                    };
                    out.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
                        text, style,
                    ))));
                    out.push(RenderedLine::blank());
                }
                Entry::Styled(lines) => {
                    for line in to_ratatui_lines(lines, palette, color) {
                        out.extend(wrap_line_rendered(line, max_w, 0, WrapJoin::Newline));
                    }
                }
                Entry::Message(msg) => {
                    out.extend(render_message(msg, max_w, palette, color));
                }
                Entry::Step(text) => {
                    let badge = to_ratatui_style(Style::role(Role::UiAccent), palette, color);
                    let body = to_ratatui_style(Style::role(Role::Dim), palette, color);
                    let line = RatLine::from(vec![
                        RatSpan::styled("  build │ ", badge),
                        RatSpan::styled(text.clone(), body),
                    ]);
                    out.extend(wrap_line_rendered(line, max_w, 10, WrapJoin::Newline));
                }
                Entry::Error(text) => {
                    let err_style = to_ratatui_style(Style::role(Role::Error), palette, color);
                    for raw in text.split('\n') {
                        out.extend(wrap_line_rendered(
                            RatLine::from(RatSpan::styled(raw.to_string(), err_style)),
                            max_w,
                            0,
                            WrapJoin::Newline,
                        ));
                    }
                }
            }
        }
        self.last_copy_lines
            .extend(out.iter().map(|r| r.copy.clone()));
        self.render_cache
            .lines
            .extend(out.into_iter().map(|r| r.rat));
        self.render_cache.base_copy_len = self.render_cache.lines.len();
    }
}

fn render_reply_bodies(
    trimmed_think: &str,
    answer: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
    show_thinking: bool,
) -> (Vec<RenderedLine>, Vec<RenderedLine>) {
    let mut thinking_body = Vec::new();
    if !trimmed_think.is_empty() && show_thinking {
        let dim = to_ratatui_style(
            Style {
                italic: true,
                ..Style::role(Role::Dim)
            },
            palette,
            color,
        );
        let border = to_ratatui_style(Style::role(Role::Dim), palette, color);
        render_indented_block(trimmed_think, max_w, border, dim, &mut thinking_body);
    }
    let mut answer_lines = Vec::new();
    if !answer.is_empty() {
        render_markdown_with_code_boxes(answer, max_w, palette, color, &mut answer_lines);
    }
    (thinking_body, answer_lines)
}

/// Renders multi-line text with `"  │ "` on every visual line (including wrapped lines).
fn render_indented_block(
    text: &str,
    max_w: usize,
    border_style: RatStyle,
    body_style: RatStyle,
    out: &mut Vec<RenderedLine>,
) {
    let body_w = max_w.saturating_sub(4).max(1);
    for raw in text.split('\n') {
        for (seg, wrap_join) in wrap_plain_text_joined(raw, body_w) {
            let seg_w = display_width(&seg);
            let rat = RatLine::from(vec![
                RatSpan::styled("  │ ", border_style),
                RatSpan::styled(seg, body_style),
            ]);
            out.push(RenderedLine::with_bounds(rat, 4, 4 + seg_w, wrap_join));
        }
    }
}

enum AnswerSegment<'a> {
    Markdown(Vec<&'a str>),
    CodeBlock {
        lang: &'a str,
        lines: Vec<&'a str>,
        closed: bool,
    },
}

fn split_code_blocks(text: &str) -> Vec<AnswerSegment<'_>> {
    let mut segments: Vec<AnswerSegment<'_>> = Vec::new();
    let mut md_lines: Vec<&str> = Vec::new();
    let mut in_code: Option<(&str, &str, Vec<&str>)> = None;

    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if let Some((fence_char, lang, mut code_lines)) = in_code.take() {
            if trimmed.starts_with(fence_char)
                && trimmed
                    .trim_end()
                    .chars()
                    .all(|c| c == fence_char.chars().next().unwrap())
            {
                segments.push(AnswerSegment::CodeBlock {
                    lang,
                    lines: code_lines,
                    closed: true,
                });
            } else {
                code_lines.push(line);
                in_code = Some((fence_char, lang, code_lines));
            }
            continue;
        }
        if let Some(fence) = ["```", "~~~"].iter().find(|f| trimmed.starts_with(**f)) {
            if !md_lines.is_empty() {
                segments.push(AnswerSegment::Markdown(std::mem::take(&mut md_lines)));
            }
            let lang = trimmed[fence.len()..].trim();
            in_code = Some((*fence, lang, Vec::new()));
        } else {
            md_lines.push(line);
        }
    }

    if let Some((_, lang, code_lines)) = in_code {
        segments.push(AnswerSegment::CodeBlock {
            lang,
            lines: code_lines,
            closed: false,
        });
    } else if !md_lines.is_empty() {
        segments.push(AnswerSegment::Markdown(md_lines));
    }
    segments
}

fn render_markdown_with_code_boxes(
    answer: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RenderedLine>,
) {
    for segment in split_code_blocks(answer) {
        match segment {
            AnswerSegment::Markdown(md_lines) => {
                let text = md_lines.join("\n");
                let opts =
                    RenderOptions::new(palette.clone(), Some(max_w.to_string()), false, color);
                match MarkdownRender::init(opts) {
                    Ok(mut md) => {
                        let styled = md.render_styled_wrapped(&text);
                        for item in styled {
                            let rat = to_ratatui_lines(&[item.line], palette, color)
                                .into_iter()
                                .next()
                                .unwrap_or_default();
                            if item.chrome_only {
                                for r in wrap_line(rat, max_w) {
                                    out.push(RenderedLine::chrome(r));
                                }
                            } else {
                                out.extend(wrap_line_rendered(
                                    rat,
                                    max_w,
                                    item.content_start,
                                    item.wrap_join,
                                ));
                            }
                        }
                    }
                    Err(_) => {
                        for raw in md_lines {
                            out.extend(wrap_line_rendered(
                                RatLine::from(raw.to_string()),
                                max_w,
                                0,
                                WrapJoin::Newline,
                            ));
                        }
                    }
                }
            }
            AnswerSegment::CodeBlock {
                lang,
                lines,
                closed,
            } => {
                render_code_box(lang, &lines, closed, max_w, palette, color, out);
            }
        }
    }
}

fn render_code_box(
    lang: &str,
    code_lines: &[&str],
    closed: bool,
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RenderedLine>,
) {
    let box_w = max_w.max(12);
    let inner_w = box_w.saturating_sub(4).max(4);
    let code_bg_color = palette.color(Role::CodeBg);
    let code_bg = (code_bg_color != Color::Default).then_some(code_bg_color);
    let border_style = to_ratatui_style(
        Style {
            bg: code_bg,
            ..Style::role(Role::Dim)
        },
        palette,
        color,
    );
    let lang_style = to_ratatui_style(
        Style {
            bold: true,
            bg: code_bg,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let fill_style = to_ratatui_style(
        Style {
            bg: code_bg,
            ..Style::default()
        },
        palette,
        color,
    );

    // Top border: ╭─ lang ──────╮
    let label = lang.split_whitespace().next().unwrap_or("");
    let top_line = if label.is_empty() {
        RatLine::from(RatSpan::styled(
            format!("╭{}╮", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        ))
    } else {
        let label_w = display_width(label);
        let fill = box_w.saturating_sub(5 + label_w);
        RatLine::from(vec![
            RatSpan::styled("╭─ ", border_style),
            RatSpan::styled(label.to_string(), lang_style),
            RatSpan::styled(format!(" {}╮", "─".repeat(fill)), border_style),
        ])
    };
    out.push(RenderedLine::chrome(top_line));

    let highlighted = highlight_code_lines(lang, code_lines);
    let rat_lines = to_ratatui_lines(&highlighted, palette, color);
    if rat_lines.is_empty() {
        let rat = RatLine::from(vec![
            RatSpan::styled("│ ", border_style),
            RatSpan::styled(" ".repeat(inner_w), fill_style),
            RatSpan::styled(" │", border_style),
        ]);
        out.push(RenderedLine::with_bounds(rat, 2, 2, WrapJoin::Newline));
    } else {
        for rline in rat_lines {
            for (wrap_idx, wrapped) in wrap_line(rline, inner_w).into_iter().enumerate() {
                let w: usize = wrapped
                    .spans
                    .iter()
                    .map(|s| display_width(s.content.as_ref()))
                    .sum();
                let pad = inner_w.saturating_sub(w);
                let mut spans = Vec::with_capacity(wrapped.spans.len() + 3);
                spans.push(RatSpan::styled("│ ", border_style));
                for mut span in wrapped.spans {
                    if let Some(bg) = fill_style.bg {
                        span.style = span.style.bg(bg);
                    }
                    spans.push(span);
                }
                if pad > 0 {
                    spans.push(RatSpan::styled(" ".repeat(pad), fill_style));
                }
                spans.push(RatSpan::styled(" │", border_style));
                let join = if wrap_idx == 0 {
                    WrapJoin::Newline
                } else {
                    WrapJoin::Direct
                };
                out.push(RenderedLine::with_bounds(
                    RatLine::from(spans),
                    2,
                    2 + w,
                    join,
                ));
            }
        }
    }

    // Bottom border
    let bottom_line = if closed {
        RatLine::from(RatSpan::styled(
            format!("╰{}╯", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        ))
    } else {
        let fill = box_w.saturating_sub(6);
        RatLine::from(RatSpan::styled(
            format!("╰─ … {}╯", "─".repeat(fill)),
            border_style,
        ))
    };
    out.push(RenderedLine::chrome(bottom_line));
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal buffer helper takes display parameters directly"
)]
fn render_tool_call(
    name: &str,
    detail: &str,
    folded: bool,
    started_at: Instant,
    duration: Option<Duration>,
    historical: bool,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let (timer_text, timer_style) = if historical {
        (String::new(), dim)
    } else {
        match duration {
            Some(d) => (format!(" ({})", format_elapsed(d)), dim),
            None => {
                let elapsed = started_at.elapsed();
                let role = if elapsed >= Duration::from_secs(30) {
                    Role::Warning
                } else {
                    Role::UiAccent
                };
                let style = to_ratatui_style(Style::role(role), palette, color);
                (format!("  {HOURGLASS} {}", format_elapsed(elapsed)), style)
            }
        }
    };
    let mut out = Vec::new();
    if detail.is_empty() {
        let prefix = format!("  {TOOLS} ");
        let prefix_w = display_width(&prefix);
        out.extend(wrap_line_rendered(
            RatLine::from(vec![
                RatSpan::styled(format!("{prefix}{name}"), dim),
                RatSpan::styled(timer_text, timer_style),
            ]),
            max_w,
            prefix_w,
            WrapJoin::Newline,
        ));
    } else if folded {
        let prefix = format!("▸ {TOOLS} ");
        let prefix_w = display_width(&prefix);
        let count = detail.lines().count();
        let unit = if count == 1 { "line" } else { "lines" };
        out.extend(wrap_line_rendered(
            RatLine::from(vec![
                RatSpan::styled(format!("{prefix}{name} ({count} {unit})"), dim),
                RatSpan::styled(timer_text, timer_style),
            ]),
            max_w,
            prefix_w,
            WrapJoin::Newline,
        ));
    } else {
        let prefix = format!("▾ {TOOLS} ");
        let prefix_w = display_width(&prefix);
        out.extend(wrap_line_rendered(
            RatLine::from(vec![
                RatSpan::styled(format!("{prefix}{name}"), dim),
                RatSpan::styled(timer_text, timer_style),
            ]),
            max_w,
            prefix_w,
            WrapJoin::Newline,
        ));
        render_indented_block(detail, max_w, dim, dim, &mut out);
    }
    out
}

fn render_message(
    msg: &Message,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    if let Message::ToolCall { name, detail } = msg {
        return render_tool_call(
            name,
            detail,
            false,
            Instant::now(),
            Some(Duration::ZERO),
            false,
            max_w,
            palette,
            color,
        );
    }
    if let Message::Heading(title) = msg {
        let style = to_ratatui_style(
            Style {
                bold: true,
                ..Style::role(Role::Heading)
            },
            palette,
            color,
        );
        let prefix = "───── ";
        let full = format!("{prefix}{title} ─────");
        let start = display_width(prefix);
        let end = start + display_width(title);
        let mut out = vec![RenderedLine::blank()];
        let wrapped = wrap_line(RatLine::from(RatSpan::styled(full, style)), max_w);
        if wrapped.len() == 1 {
            out.push(RenderedLine::with_bounds(
                wrapped.into_iter().next().unwrap(),
                start,
                end,
                WrapJoin::Newline,
            ));
        } else {
            let suffix = " ─────";
            let suffix_w = display_width(suffix);
            let last_idx = wrapped.len().saturating_sub(1);
            for (idx, r) in wrapped.into_iter().enumerate() {
                let text = r.to_string();
                let w = display_width(&text);
                let (c0, join) = if idx == 0 {
                    (start.min(w), WrapJoin::Newline)
                } else {
                    (0, WrapJoin::Direct)
                };
                let c1 = if idx == last_idx && text.ends_with(suffix) {
                    w.saturating_sub(suffix_w).max(c0)
                } else {
                    w
                };
                out.push(RenderedLine::with_bounds(r, c0, c1, join));
            }
        }
        return out;
    }
    // `(RatLine, first_line_content_start)`
    let raw_lines: Vec<(RatLine<'static>, usize)> = match msg {
        Message::Note(Kind::Dim, text) => {
            let style = to_ratatui_style(Style::role(Role::Dim), palette, color);
            text.split('\n')
                .map(|l| (RatLine::from(RatSpan::styled(l.to_string(), style)), 0))
                .collect()
        }
        Message::Note(kind, text) => {
            let (icon, role) = match kind {
                Kind::Done => (OK, Role::Success),
                Kind::Next => (NEXT, Role::ListMarker),
                Kind::Paused => (PAUSED, Role::Warning),
                Kind::Warning => (WARNING, Role::Warning),
                Kind::Failed | Kind::Dim => (FAILED, Role::Error),
            };
            let icon_style = to_ratatui_style(Style::role(role), palette, color);
            let icon_prefix = format!("{icon} ");
            let icon_prefix_w = display_width(&icon_prefix);
            let mut out = Vec::new();
            for (idx, raw) in text.split('\n').enumerate() {
                let mut parsed = ansi_to_lines(raw);
                let mut line = parsed.pop().unwrap_or_default();
                let start = if idx == 0 {
                    line.spans
                        .insert(0, RatSpan::styled(icon_prefix.clone(), icon_style));
                    icon_prefix_w
                } else {
                    line.spans.insert(0, RatSpan::raw("  "));
                    2
                };
                out.push((line, start));
            }
            out
        }
        Message::Text(text) => ansi_to_lines(text).into_iter().map(|l| (l, 0)).collect(),
        Message::Mood {
            eye,
            fallback,
            text,
        } => {
            if text.is_empty() {
                return Vec::new();
            }
            let (default_icon, role) = match eye {
                mascot::Eye::Happy => (OK, Role::Success),
                mascot::Eye::Surprised | mascot::Eye::PokerFace | mascot::Eye::Annoyed => {
                    (WARNING, Role::Warning)
                }
                mascot::Eye::KnockedOut => (FAILED, Role::Error),
                _ => (NEXT, Role::UiAccent),
            };
            let icon = if fallback.is_whitespace() {
                default_icon
            } else {
                *fallback
            };
            let style = to_ratatui_style(Style::role(role), palette, color);
            let prefix = format!("{icon} ");
            let prefix_w = display_width(&prefix);
            let mut out = Vec::new();
            for (idx, raw) in text.split('\n').enumerate() {
                if idx == 0 {
                    out.push((
                        RatLine::from(vec![
                            RatSpan::styled(prefix.clone(), style),
                            RatSpan::raw(raw.to_string()),
                        ]),
                        prefix_w,
                    ));
                } else {
                    out.push((RatLine::from(format!("  {raw}")), 2));
                }
            }
            out
        }
        Message::Hello(lines) => {
            let accent = to_ratatui_style(
                Style {
                    bold: true,
                    ..Style::role(Role::UiAccent)
                },
                palette,
                color,
            );
            let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
            let mut out = Vec::new();
            for (idx, raw) in lines.iter().enumerate() {
                if raw.is_empty() && idx == 0 {
                    continue;
                }
                let style = if idx <= 1 { accent } else { dim };
                out.push((RatLine::from(RatSpan::styled(raw.clone(), style)), 0));
            }
            out.push((
                RatLine::from(RatSpan::styled(
                    "Keys: Shift+Tab mode · Alt+1..4 tabs · Alt+S split · Alt+R reasoning · Alt+T tools · Alt+A prompt · Drag to copy",
                    RatStyle::default().add_modifier(Modifier::DIM),
                )),
                0,
            ));
            out.push((RatLine::default(), 0));
            out
        }
        Message::Heading(_)
        | Message::ToolCall { .. }
        | Message::HistoryUser { .. }
        | Message::HistoryAssistant { .. }
        | Message::HistoryToolCall { .. }
        | Message::HistoryCompressedSummary(_)
        | Message::HistoryDivider { .. } => unreachable!(),
    };
    let mut wrapped = Vec::with_capacity(raw_lines.len());
    for (line, content_start) in raw_lines {
        wrapped.extend(wrap_line_rendered(
            line,
            max_w,
            content_start,
            WrapJoin::Newline,
        ));
    }
    wrapped
}

/// Prefixes every visual line of a compressed history entry with a dimmed gutter (`"┆ "`)
/// and applies `Modifier::DIM` so compressed history stands apart from active context.
fn with_compressed_gutter(
    lines: Vec<RenderedLine>,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let gutter_style = to_ratatui_style(Style::role(Role::Dim), palette, color);
    lines
        .into_iter()
        .map(|mut item| {
            let mut spans = Vec::with_capacity(item.rat.spans.len() + 1);
            spans.push(RatSpan::styled("┆ ", gutter_style));
            for mut span in item.rat.spans {
                span.style = span.style.add_modifier(Modifier::DIM);
                spans.push(span);
            }
            item.rat = RatLine::from(spans);
            item.copy.text.insert_str(0, "┆ ");
            if !item.copy.chrome_only {
                item.copy.content_start += 2;
                item.copy.content_end += 2;
            }
            item
        })
        .collect()
}

pub(crate) fn display_width(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Renders a user prompt as a right-aligned, colored-background chat block matching
/// the width of the input box.
fn render_user_block(
    text: &str,
    max_w: usize,
    block_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let left_pad = max_w.saturating_sub(block_w);
    let text_w = block_w.saturating_sub(3).max(1);
    let bg_color = palette.color(Role::UserBg);
    let bg = (bg_color != Color::Default).then_some(bg_color);
    let bar_style = to_ratatui_style(
        Style {
            bg,
            ..Style::role(Role::UserBar)
        },
        palette,
        color,
    );
    let text_style = to_ratatui_style(
        Style {
            bg,
            ..Style::role(Role::UserText)
        },
        palette,
        color,
    );
    let pad_style = to_ratatui_style(
        Style {
            bg,
            ..Style::default()
        },
        palette,
        color,
    );

    let mut out = Vec::new();
    for raw in text.split('\n') {
        for (seg, wrap_join) in wrap_plain_text_joined(raw, text_w) {
            let seg_w = display_width(&seg);
            let right_fill = block_w.saturating_sub(2 + seg_w);
            let mut spans = Vec::with_capacity(4);
            if left_pad > 0 {
                spans.push(RatSpan::raw(" ".repeat(left_pad)));
            }
            spans.push(RatSpan::styled("▌ ", bar_style));
            if !seg.is_empty() {
                spans.push(RatSpan::styled(seg, text_style));
            }
            if right_fill > 0 {
                spans.push(RatSpan::styled(" ".repeat(right_fill), pad_style));
            }
            let content_start = left_pad + 2;
            out.push(RenderedLine::with_bounds(
                RatLine::from(spans),
                content_start,
                content_start + seg_w,
                wrap_join,
            ));
        }
    }
    out
}

/// Word-wraps plain text to lines of at most `max_width` display cells, preserving
/// leading indentation, falling back to character breaks for overlong words, and
/// recording how each wrapped line rejoins its predecessor on copy.
fn wrap_plain_text_joined(text: &str, max_width: usize) -> Vec<(String, WrapJoin)> {
    let max_width = max_width.max(1);
    if text.is_empty() || display_width(text) <= max_width {
        return vec![(text.to_string(), WrapJoin::Newline)];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;
    let mut last_space_byte: Option<usize> = None;
    let mut current_join = WrapJoin::Newline;

    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if current_w + w > max_width && current_w > 0 {
            if let Some(split_at) = last_space_byte.take() {
                let tail = current[split_at..].trim_start().to_string();
                let head = current[..split_at].trim_end().to_string();
                lines.push((head, current_join));
                current_join = WrapJoin::Space;
                current = tail;
                current_w = display_width(&current);
                if ch.is_whitespace() && current.is_empty() {
                    continue;
                }
            } else {
                lines.push((std::mem::take(&mut current), current_join));
                current_w = 0;
                if ch.is_whitespace() {
                    current_join = WrapJoin::Space;
                    continue;
                }
                current_join = WrapJoin::Direct;
            }
        }
        if ch.is_whitespace() && !current.trim().is_empty() {
            last_space_byte = Some(current.len());
        }
        current.push(ch);
        current_w += w;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push((current, current_join));
    }
    lines
}

fn wrap_line_rendered(
    line: RatLine<'static>,
    max_width: usize,
    first_content_start: usize,
    first_wrap_join: WrapJoin,
) -> Vec<RenderedLine> {
    wrap_line(line, max_width)
        .into_iter()
        .enumerate()
        .map(|(idx, rat)| {
            let text = rat.to_string();
            let w = display_width(&text);
            let (content_start, wrap_join) = if idx == 0 {
                (first_content_start.min(w), first_wrap_join)
            } else {
                (0, WrapJoin::Direct)
            };
            RenderedLine {
                rat,
                copy: CopyLine::with_bounds(text, content_start, w, wrap_join),
            }
        })
        .collect()
}

/// Soft-wraps a styled `RatLine` into visual lines of at most `max_width` terminal cells.
pub(crate) fn wrap_line(line: RatLine<'static>, max_width: usize) -> Vec<RatLine<'static>> {
    let max_width = max_width.max(1);
    if line.spans.is_empty() {
        return vec![line];
    }
    let total_w: usize = line
        .spans
        .iter()
        .map(|s| {
            s.content
                .chars()
                .map(|c| c.width().unwrap_or(0))
                .sum::<usize>()
        })
        .sum();
    if total_w <= max_width {
        return vec![line];
    }
    let mut wrapped = Vec::new();
    let mut current: Vec<RatSpan<'static>> = Vec::new();
    let mut col = 0usize;

    for span in line.spans {
        let style = span.style;
        let mut chunk = String::new();
        for ch in span.content.chars() {
            let w = ch.width().unwrap_or(0);
            if col + w > max_width && col > 0 {
                if !chunk.is_empty() {
                    current.push(RatSpan::styled(std::mem::take(&mut chunk), style));
                }
                wrapped.push(RatLine::from(std::mem::take(&mut current)));
                col = 0;
            }
            chunk.push(ch);
            col += w;
        }
        if !chunk.is_empty() {
            current.push(RatSpan::styled(chunk, style));
        }
    }
    if !current.is_empty() || wrapped.is_empty() {
        wrapped.push(RatLine::from(current));
    }
    wrapped
}

#[cfg(test)]
mod tests {
    use super::CircuitBuffer;
    use crate::base::style::Palette;
    use crate::ui::tui::event::StreamChunk;

    #[test]
    fn streams_thinking_and_answer_and_toggles_reasoning_visibility() {
        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking("step 1\nstep 2".into()));
        buf.stream_chunk(StreamChunk::Text("Hello **world**".into()));
        buf.stream_end();

        let palette = Palette::default();
        let shown = buf.render_lines(80, 60, &palette, true, true);
        let shown_text: String = shown
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(shown_text.contains("step 1"));
        assert!(shown_text.contains("Hello world"));

        let folded = buf.render_lines(80, 60, &palette, true, false);
        let folded_text: String = folded
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!folded_text.contains("step 1"));
        assert!(folded_text.contains("2 lines"));
        assert!(folded_text.contains("Hello world"));
    }

    #[test]
    fn tracks_unread_and_scroll_position() {
        let mut buf = CircuitBuffer::default();
        buf.bump_unread(false);
        buf.bump_unread(false);
        assert_eq!(buf.unread, 2);
        buf.mark_read();
        assert_eq!(buf.unread, 0);

        buf.scroll_up(5);
        assert_eq!(buf.scroll_from_bottom, 5);
        buf.scroll_down(2);
        assert_eq!(buf.scroll_from_bottom, 3);
        buf.push_user("new".into());
        assert_eq!(buf.scroll_from_bottom, 0);
    }

    #[test]
    fn renders_user_prompt_as_right_aligned_colored_chat_block() {
        let mut buf = CircuitBuffer::default();
        buf.push_user(
            "Hello PenPen, this is a user message that wraps cleanly across lines.".into(),
        );
        let palette = Palette::default();
        let lines = buf.render_lines(60, 40, &palette, true, true);
        // Trailing blank line after the block
        assert!(lines.len() >= 3);
        let block_lines = &lines[..lines.len() - 1];
        for line in block_lines {
            let rendered = line.to_string();
            assert_eq!(super::display_width(&rendered), 60);
            assert!(rendered.starts_with(&" ".repeat(20)));
            assert!(rendered[20..].starts_with("▌ "));
            // Every span inside the block carries the colored background.
            for span in &line.spans[1..] {
                assert_eq!(span.style.bg, Some(ratatui::style::Color::DarkGray));
            }
        }
    }

    #[test]
    fn renders_fenced_code_inside_a_bordered_code_block() {
        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Text(
            "Here is code:\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nDone.".into(),
        ));
        buf.stream_end();
        let palette = Palette::default();
        let lines = buf.render_lines(50, 35, &palette, true, true);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert!(
            texts
                .iter()
                .any(|l| l.starts_with("╭─ rust ") && l.ends_with('╮')),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|l| l.starts_with("│ fn main()") && l.ends_with(" │")),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|l| l.starts_with("╰─") && l.ends_with('╯')),
            "{texts:?}"
        );
        assert!(
            texts.iter().all(|l| super::display_width(l) <= 50),
            "{texts:?}"
        );
        let code_line = lines
            .iter()
            .find(|l| l.to_string().starts_with("│ fn main()"))
            .unwrap();
        assert!(
            code_line
                .spans
                .iter()
                .all(|s| s.style.bg == Some(ratatui::style::Color::Black))
        );
    }

    #[test]
    fn renders_unclosed_streaming_code_block_and_respects_no_color() {
        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Text("```python\nprint(1)".into()));
        let palette = Palette::default();

        // Still streaming: unclosed code block renders incrementally without crashing.
        let streaming_lines = buf.render_lines(40, 30, &palette, true, true);
        let texts: Vec<String> = streaming_lines.iter().map(ToString::to_string).collect();
        assert!(
            texts.iter().any(|l| l.starts_with("╭─ python ")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|l| l.contains("print(1)")), "{texts:?}");
        assert!(
            texts.iter().any(|l| l.starts_with("╰─") && l.contains("…")),
            "{texts:?}"
        );

        // Closing chunk updates the cached render cleanly.
        buf.stream_chunk(StreamChunk::Text("\n```".into()));
        buf.stream_end();
        let closed_no_color = buf.render_lines(40, 30, &palette, false, true);
        for line in &closed_no_color {
            for span in &line.spans {
                assert_eq!(span.style.bg, None);
                assert_eq!(span.style.fg, None);
            }
        }
    }
    #[test]
    fn indents_every_wrapped_line_of_reasoning_and_tool_calls() {
        use crate::base::icons::TOOLS;
        use crate::domain::ui_port::Message;

        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking(
            "The user just sent a period and there is no clear request so I should greet them briefly.".into(),
        ));
        buf.stream_end();
        buf.push_message(Message::ToolCall {
            name: "run_read".into(),
            detail: "rg --line-number --context 3 some_long_pattern src/tui/buffer.rs".into(),
        });

        let palette = Palette::default();
        let lines = buf.render_lines(36, 28, &palette, true, true);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();

        // Reasoning header followed by multiple wrapped lines, EVERY ONE indented with "  │ ".
        let r_idx = texts.iter().position(|l| l.contains("Reasoning")).unwrap();
        let mut r_body = Vec::new();
        for l in &texts[r_idx + 1..] {
            if l.is_empty() {
                break;
            }
            r_body.push(l.as_str());
        }
        assert!(r_body.len() >= 2, "expected wrapped reasoning: {r_body:?}");
        assert!(r_body.iter().all(|l| l.starts_with("  │ ")), "{r_body:?}");

        // Tool call header on its own line (with live timer), followed by wrapped command lines all indented with "  │ ".
        let t_idx = texts
            .iter()
            .position(|l| l.starts_with(&format!("▾ {TOOLS} run_read")))
            .expect("tool header line");
        let t_body: Vec<&str> = texts[t_idx + 1..].iter().map(String::as_str).collect();
        assert!(
            t_body.len() >= 2,
            "expected wrapped tool detail: {t_body:?}"
        );
        assert!(t_body.iter().all(|l| l.starts_with("  │ ")), "{t_body:?}");
    }

    #[test]
    fn folds_and_unfolds_tool_calls_and_reasoning_by_visual_line() {
        use crate::base::icons::{REASONING, TOOLS};
        use crate::domain::ui_port::Message;

        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking(
            "step A
step B"
                .into(),
        ));
        buf.stream_chunk(StreamChunk::Text("Result".into()));
        buf.stream_end();
        buf.push_message(Message::ToolCall {
            name: "run_read".into(),
            detail: "line 1
line 2"
                .into(),
        });
        buf.push_message(Message::ToolCall {
            name: "ping".into(),
            detail: String::new(),
        });

        let palette = Palette::default();
        let lines = buf.render_lines(60, 40, &palette, true, true);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();
        let r_line = texts
            .iter()
            .position(|l| l.starts_with(&format!("▾ {REASONING} Reasoning")))
            .expect("reasoning header");
        let t_line = texts
            .iter()
            .position(|l| l.starts_with(&format!("▾ {TOOLS} run_read")))
            .expect("tool header");
        assert!(
            texts
                .iter()
                .any(|l| l.starts_with(&format!("  {TOOLS} ping")))
        );

        // Toggle tool call -> folded with ▸ and line count.
        assert!(buf.toggle_fold_at_visual_line(t_line, true));
        let after_tool_fold: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            after_tool_fold
                .iter()
                .any(|l| l.starts_with(&format!("▸ {TOOLS} run_read (2 lines)")))
        );
        assert!(!after_tool_fold.iter().any(|l| l.contains("line 1")));

        // Toggle reasoning -> folded independently while tool stays folded.
        assert!(buf.toggle_fold_at_visual_line(r_line, true));
        let after_both: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            after_both
                .iter()
                .any(|l| l.starts_with(&format!("▸ {REASONING} Reasoning")))
        );
        assert!(!after_both.iter().any(|l| l.contains("step A")));
        assert!(
            after_both
                .iter()
                .any(|l| l.starts_with(&format!("▸ {TOOLS} run_read (2 lines)")))
        );
    }

    #[test]
    fn user_block_defaults_to_non_blue_bar_and_respects_custom_ui_palette() {
        use std::collections::HashMap;

        let mut buf = CircuitBuffer::default();
        buf.push_user("Hello".into());

        // Default palette: user bar uses terminal default (no forced blue).
        let default_palette = Palette::default();
        let lines = buf.render_lines(50, 30, &default_palette, true, true);
        let bar_span = &lines[0].spans[1];
        assert_eq!(bar_span.content, "▌ ");
        assert_eq!(bar_span.style.fg, None);

        // Custom ui colors take effect immediately.
        let ui = HashMap::from([
            ("user_bar".into(), "green".into()),
            ("user_bg".into(), "black".into()),
            ("user_text".into(), "yellow".into()),
        ]);
        let custom = Palette::from_config(&HashMap::from([("ui".into(), ui)])).unwrap();
        let custom_lines = buf.render_lines(50, 30, &custom, true, true);
        assert_eq!(
            custom_lines[0].spans[1].style.fg,
            Some(ratatui::style::Color::Green)
        );
        assert_eq!(
            custom_lines[0].spans[1].style.bg,
            Some(ratatui::style::Color::Black)
        );
        assert_eq!(
            custom_lines[0].spans[2].style.fg,
            Some(ratatui::style::Color::Yellow)
        );
    }

    #[test]
    fn tracks_reply_and_tool_elapsed_durations() {
        use super::format_elapsed;
        use crate::domain::ui_port::Message;
        use std::time::Duration;

        assert_eq!(format_elapsed(Duration::from_millis(450)), "0.5s");
        assert_eq!(format_elapsed(Duration::from_secs(14)), "14s");
        assert_eq!(format_elapsed(Duration::from_secs(75)), "1m 15s");

        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking("hmm".into()));
        assert_eq!(buf.live_stream_status().map(|(s, _)| s), Some("Thinking"));
        buf.stream_chunk(StreamChunk::Text("answer".into()));
        assert_eq!(buf.live_stream_status().map(|(s, _)| s), Some("Responding"));
        buf.stream_end();
        assert!(buf.live_stream_status().is_none());

        buf.push_message(Message::ToolCall {
            name: "run_read".into(),
            detail: "ls".into(),
        });
        assert_eq!(buf.active_tool().map(|(n, _)| n), Some("run_read"));
        let palette = Palette::default();
        let running_lines: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        let hourglass = crate::base::icons::HOURGLASS.to_string();
        let clock = crate::base::icons::CLOCK.to_string();
        assert!(
            running_lines
                .iter()
                .any(|l| l.contains("run_read") && l.contains(&hourglass)),
            "{running_lines:?}"
        );
        assert!(
            running_lines.iter().any(|l| l.contains(&clock)),
            "{running_lines:?}"
        );

        buf.tool_end();
        assert!(buf.active_tool().is_none());
        let done_lines: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            done_lines
                .iter()
                .any(|l| l.contains("run_read") && !l.contains(&hourglass) && l.contains("s)")),
            "{done_lines:?}"
        );
    }

    #[test]
    fn mood_message_uses_icon_without_mascot_head_in_events() {
        use crate::base::icons::OK;
        use crate::domain::ui_port::Message;
        use crate::ui::mascot::Eye;

        let mut buf = CircuitBuffer::default();
        buf.push_message(Message::Mood {
            eye: Eye::Happy,
            fallback: OK,
            text: "deliverable D-1 reviewed.".into(),
        });
        let palette = Palette::default();
        let rendered: String = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains(&format!("{OK} deliverable D-1 reviewed.")),
            "{rendered}"
        );
        assert!(
            !rendered.contains("*;;,"),
            "must not draw mascot crest: {rendered}"
        );
        assert!(
            !rendered.contains("( ^ >"),
            "must not draw mascot head: {rendered}"
        );
    }

    #[test]
    fn scroll_stays_anchored_when_scrolled_up_and_new_lines_arrive() {
        let mut buf = CircuitBuffer::default();
        // Start at bottom with 50 lines in a 20-line viewport (max_scroll = 30).
        assert_eq!(buf.resolve_scroll_top(50, 20, 80), 30);
        // Auto-follows bottom when at scroll_from_bottom == 0.
        assert_eq!(buf.resolve_scroll_top(55, 20, 80), 35);

        // User scrolls up 10 lines -> scroll_top = 25.
        buf.scroll_up(10);
        assert_eq!(buf.resolve_scroll_top(55, 20, 80), 25);

        // Streaming adds 7 new lines -> viewport MUST NOT move down (stays at 25).
        assert_eq!(buf.resolve_scroll_top(62, 20, 80), 25);
        assert_eq!(buf.scroll_from_bottom, 17);

        // Another 12 lines arrive -> viewport still pinned at 25.
        assert_eq!(buf.resolve_scroll_top(74, 20, 80), 25);
        assert_eq!(buf.scroll_from_bottom, 29);

        // Returning to bottom resumes auto-follow.
        buf.scroll_to_bottom();
        assert_eq!(buf.resolve_scroll_top(74, 20, 80), 54);
        assert_eq!(buf.resolve_scroll_top(80, 20, 80), 60);
    }

    #[test]
    fn compressed_history_renders_with_distinct_gutter_and_foldable_summary() {
        use crate::domain::ui_port::Message;

        let mut buf = CircuitBuffer::default();
        buf.push_message(Message::HistoryDivider {
            label: "Compressed history (1 turn)".into(),
            compressed: true,
        });
        buf.push_message(Message::HistoryUser {
            text: "old prompt".into(),
            compressed: true,
        });
        buf.push_message(Message::HistoryAssistant {
            thinking: String::new(),
            answer: "old reply".into(),
            compressed: true,
        });
        buf.push_message(Message::HistoryCompressedSummary(
            "- INTENT: keep history".into(),
        ));
        buf.push_message(Message::HistoryDivider {
            label: "Active context (1 turn)".into(),
            compressed: false,
        });
        buf.push_message(Message::HistoryUser {
            text: "active prompt".into(),
            compressed: false,
        });

        let palette = Palette::default();
        let lines: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("┆ ") && l.contains("old prompt")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("┆ ") && l.contains("old reply")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("Compressed summary")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| !l.starts_with("┆ ") && l.contains("active prompt")),
            "{lines:?}"
        );
    }

    #[test]
    fn incremental_render_cache_handles_extras_streaming_empty_pop_and_folds() {
        use super::{CopyLine, RatLine};
        use crate::domain::ui_port::Message;

        let palette = Palette::default();
        let mut buf = CircuitBuffer::default();
        buf.push_user("hello".into());
        buf.push_message(Message::ToolCall {
            name: "run_read".into(),
            detail: "line1\nline2".into(),
        });
        buf.tool_end();
        buf.ensure_rendered(60, 40, &palette, true, true);
        let base_count = buf.rendered_line_count();
        let base_copy_len = buf.last_copy_lines.len();
        assert_eq!(base_count, base_copy_len);

        // Repeated transient spinner lines must replace, never accumulate.
        let extra_rat = vec![RatLine::from("spinner")];
        let extra_copy = vec![CopyLine::chrome("spinner".into())];
        buf.set_extra_copy_lines(&extra_copy);
        buf.set_extra_copy_lines(&extra_copy);
        assert_eq!(buf.last_copy_lines.len(), base_copy_len + 1);
        let slice = buf.rendered_slice_with_extras(base_count.saturating_sub(1), 3, &extra_rat);
        assert_eq!(slice.last().unwrap().to_string(), "spinner");

        // Cache hit clears stale transient copy lines before returning.
        buf.ensure_rendered(60, 40, &palette, true, true);
        assert_eq!(buf.last_copy_lines.len(), base_copy_len);

        // Empty streaming reply popped by stream_end leaves rendered lines unchanged.
        buf.stream_start();
        buf.ensure_rendered(60, 40, &palette, true, true);
        buf.stream_end();
        buf.ensure_rendered(60, 40, &palette, true, true);
        assert_eq!(buf.rendered_line_count(), base_count);

        // Streaming text and fold toggle invalidate only what changed.
        buf.stream_chunk(StreamChunk::Text("reply".into()));
        buf.stream_end();
        buf.ensure_rendered(60, 40, &palette, true, true);
        let with_reply = buf.rendered_line_count();
        assert!(with_reply > base_count);
        let tool_anchor = buf.fold_anchors[0].0;
        assert!(buf.toggle_fold_at_visual_line(tool_anchor, true));
        buf.ensure_rendered(60, 40, &palette, true, true);
        assert!(buf.rendered_line_count() < with_reply);
        assert_eq!(buf.last_copy_lines.len(), buf.rendered_line_count());

        // set_all_tools_folded unfolds again.
        buf.set_all_tools_folded(false);
        buf.ensure_rendered(60, 40, &palette, true, true);
        assert_eq!(buf.rendered_line_count(), with_reply);

        // Partial invalidation keeps later fold anchors aligned with rendered lines.
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking("step 1\nstep 2".into()));
        buf.stream_chunk(StreamChunk::Text("final".into()));
        buf.stream_end();
        buf.ensure_rendered(60, 40, &palette, true, true);
        assert_eq!(buf.fold_anchors.len(), 2);
        let before_fold_total = buf.rendered_line_count();
        let before_second_anchor = buf.fold_anchors[1].0;
        assert!(buf.toggle_fold_at_visual_line(buf.fold_anchors[0].0, true));
        buf.ensure_rendered(60, 40, &palette, true, true);
        let folded_delta = before_fold_total - buf.rendered_line_count();
        assert!(folded_delta > 0);
        assert_eq!(buf.fold_anchors[1].0, before_second_anchor - folded_delta);
        assert_eq!(buf.last_copy_lines.len(), buf.rendered_line_count());
    }
}

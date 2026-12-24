use super::types::{CopyLine, Entry, format_elapsed};
use crate::base::style::{Color, Palette};

use ratatui::text::Line as RatLine;

use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct BufferRenderKey {
    pub(super) width: u16,
    pub(super) user_block_width: u16,
    pub(super) palette: Palette,
    pub(super) resolved_code_bg: Color,
    pub(super) color: bool,
    pub(super) show_thinking: bool,
}

#[derive(Debug, Default)]
pub(super) struct BufferRenderCache {
    pub(super) key: Option<BufferRenderKey>,
    pub(super) lines: Vec<RatLine<'static>>,
    /// Starting visual line index in `lines` / `last_copy_lines` for each entry in `entries`.
    pub(super) entry_offsets: Vec<usize>,
    /// Length of `last_copy_lines` matching `lines` (excluding transient idle/spinner lines).
    pub(super) base_copy_len: usize,
    /// Formatted timer strings captured for live entries `(entry_idx, label)` so timers tick
    /// accurately without rebuilding earlier history.
    pub(super) live_timers: Vec<(usize, String)>,
    /// Lowest entry index that needs to be re-rendered on the next draw, if any.
    pub(super) dirty_from: Option<usize>,
}

pub(super) fn live_entry_timer_label(entry: Option<&Entry>) -> Option<String> {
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
    pub(super) entries: Vec<Entry>,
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
    pub(super) render_cache: BufferRenderCache,
}

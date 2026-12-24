use super::wrap::display_width;
use crate::base::style::{Color, Line as StyledLine, Palette};
use crate::domain::ui_port::Message;
use crate::ui::render::WrapJoin;

use ratatui::text::Line as RatLine;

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
pub(super) struct RenderedLine {
    pub(super) rat: RatLine<'static>,
    pub(super) copy: CopyLine,
}

impl RenderedLine {
    pub(super) fn blank() -> Self {
        Self {
            rat: RatLine::default(),
            copy: CopyLine::plain(String::new()),
        }
    }

    pub(super) fn chrome(rat: RatLine<'static>) -> Self {
        let text = rat.to_string();
        Self {
            rat,
            copy: CopyLine::chrome(text),
        }
    }

    pub(super) fn with_bounds(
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
pub(super) struct ReplyCache {
    pub(super) width: u16,
    pub(super) effective_show_thinking: bool,
    pub(super) color: bool,
    pub(super) palette: Palette,
    pub(super) resolved_code_bg: Color,
    pub(super) thinking_len: usize,
    pub(super) answer_len: usize,
    pub(super) thinking_body: Vec<RenderedLine>,
    pub(super) answer_lines: Vec<RenderedLine>,
}

#[derive(Debug, Clone)]
pub(super) enum Entry {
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

pub(super) struct EntryRenderCtx<'a> {
    pub(super) max_w: usize,
    pub(super) user_w: usize,
    pub(super) palette: &'a Palette,
    pub(super) color: bool,
    pub(super) show_thinking: bool,
    pub(super) resolved_code_bg: Color,
}

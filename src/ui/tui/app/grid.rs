use super::super::buffer::CopyLine;
use super::super::event::CircuitId;
use crate::ui::render::WrapJoin;

use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

pub(super) fn contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && col >= rect.x
        && col < rect.x + rect.width
        && row >= rect.y
        && row < rect.y + rect.height
}

/// Which scrollable document a mouse text selection is anchored inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionTarget {
    Circuit(CircuitId),
    DiffPreview,
    DiffModal,
}

/// Mouse drag text selection in document coordinates (`(col, doc_row)`), so dragging
/// past the viewport edge or scrolling with the mouse wheel extends selection smoothly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub target: SelectionTarget,
    pub bounds: Rect,
    /// Document-relative `(col, row)` where drag started (`col` is relative to `bounds.x`).
    pub start: (usize, usize),
    /// Document-relative `(col, row)` of the active drag end.
    pub end: (usize, usize),
    pub active: bool,
    pub dragging: bool,
    /// `-1` while dragging above top edge, `+1` below bottom edge, `0` inside bounds.
    pub drag_edge_dir: i8,
    pub last_drag_col: usize,
}

impl TextSelection {
    /// Returns `((start_col, start_row), (end_col, end_row))` in reading order.
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if (self.start.1, self.start.0) <= (self.end.1, self.end.0) {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    pub fn contains_doc_cell(&self, doc_col: usize, doc_row: usize) -> bool {
        if !self.active || self.bounds.width == 0 || self.bounds.height == 0 {
            return false;
        }
        let ((sc, sr), (ec, er)) = self.ordered();
        if doc_row < sr || doc_row > er {
            return false;
        }
        let max_col = (self.bounds.width as usize).saturating_sub(1);
        let left = if doc_row == sr { sc } else { 0 };
        let right = if doc_row == er { ec } else { max_col };
        doc_col >= left && doc_col <= right
    }
}

/// Slices a line by terminal display columns `[col_start, col_end_inclusive]` without trimming.
fn slice_display_cols_raw(line: &str, col_start: usize, col_end_inclusive: usize) -> String {
    if col_start > col_end_inclusive {
        return String::new();
    }
    let mut out = String::new();
    let mut col = 0usize;
    for ch in line.chars() {
        let w = ch.width().unwrap_or(0);
        let char_end = if w == 0 { col } else { col + w - 1 };
        if char_end >= col_start && col <= col_end_inclusive {
            out.push(ch);
        }
        col += w;
        if col > col_end_inclusive {
            break;
        }
    }
    out
}

/// Extracts clean text from `CopyLine`s under `sel`: skips `chrome_only` lines, clips each line
/// to `[content_start, content_end)`, preserves internal blank lines without leading/trailing
/// bogus newlines, and rejoins soft-wrapped continuations via `WrapJoin`.
pub(super) fn extract_copy_lines(lines: &[CopyLine], sel: &TextSelection) -> String {
    if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 || lines.is_empty() {
        return String::new();
    }
    let ((sc, sr), (ec, er)) = sel.ordered();
    if sr >= lines.len() {
        return String::new();
    }
    let max_col = (sel.bounds.width as usize).saturating_sub(1);
    let end_r = er.min(lines.len() - 1);

    let mut out = String::new();
    let mut has_emitted = false;
    let mut prev_reached_content_end = false;
    let mut pending_blank_lines = 0usize;

    for idx in sr..=end_r {
        let line = &lines[idx];
        if line.chrome_only {
            continue;
        }
        let sel_start = if idx == sr { sc.min(max_col) } else { 0 };
        let sel_end_excl = if idx == end_r {
            ec.min(max_col).saturating_add(1)
        } else {
            usize::MAX / 2
        };

        let is_blank_content = line.content_start >= line.content_end;
        if is_blank_content {
            if has_emitted {
                pending_blank_lines += 1;
                prev_reached_content_end = false;
            }
            continue;
        }

        let eff_start = sel_start.max(line.content_start);
        let eff_end_excl = sel_end_excl.min(line.content_end);
        if eff_start >= eff_end_excl {
            continue;
        }

        // Preserve trailing spaces when the next selected visual line continues directly
        // (`WrapJoin::Direct`), e.g. code wrapped right after a space.
        let next_joins_direct = idx < end_r
            && eff_end_excl >= line.content_end
            && lines
                .get(idx + 1)
                .is_some_and(|n| !n.chrome_only && n.wrap_join == WrapJoin::Direct);

        let raw_slice = slice_display_cols_raw(&line.text, eff_start, eff_end_excl - 1);
        let piece = if next_joins_direct {
            raw_slice
        } else {
            raw_slice.trim_end().to_string()
        };

        if has_emitted {
            push_selection_separator(
                &mut out,
                &mut pending_blank_lines,
                prev_reached_content_end && eff_start == line.content_start,
                line.wrap_join,
                &piece,
            );
        }

        out.push_str(&piece);
        has_emitted = true;
        prev_reached_content_end = eff_end_excl >= line.content_end;
    }

    out
}

fn push_selection_separator(
    out: &mut String,
    pending_blank_lines: &mut usize,
    continuous: bool,
    wrap_join: WrapJoin,
    piece: &str,
) {
    if *pending_blank_lines > 0 {
        for _ in 0..=*pending_blank_lines {
            out.push('\n');
        }
        *pending_blank_lines = 0;
        return;
    }
    let join = if continuous {
        wrap_join
    } else {
        WrapJoin::Newline
    };
    match join {
        WrapJoin::Newline => out.push('\n'),
        WrapJoin::Space => {
            if !out.ends_with(char::is_whitespace) && !piece.starts_with(char::is_whitespace) {
                out.push(' ');
            }
        }
        WrapJoin::Direct => {}
    }
}

/// Snapshot of the last drawn terminal cells so mouse selection extracts exact visible text.
#[derive(Debug, Default, Clone)]
pub struct ScreenGrid {
    pub width: u16,
    pub height: u16,
    pub cells: Vec<String>,
}

impl ScreenGrid {
    pub fn cell(&self, col: u16, row: u16) -> &str {
        if col >= self.width || row >= self.height {
            return "";
        }
        let idx = (row as usize) * (self.width as usize) + (col as usize);
        self.cells.get(idx).map(String::as_str).unwrap_or("")
    }

    pub fn extract_visible(&self, sel: &TextSelection, scroll_top: usize) -> String {
        if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 {
            return String::new();
        }
        let ((sc, sr), (ec, er)) = sel.ordered();
        let b_left = sel.bounds.x;
        let max_rel_c = (sel.bounds.width as usize).saturating_sub(1);
        let max_rel_r = (sel.bounds.height as usize).saturating_sub(1);
        let vis_top = scroll_top;
        let vis_bot = scroll_top + max_rel_r;
        let from_r = sr.max(vis_top);
        let to_r = er.min(vis_bot);
        if from_r > to_r {
            return String::new();
        }
        let mut lines = Vec::with_capacity(to_r - from_r + 1);
        for doc_r in from_r..=to_r {
            let screen_r = sel.bounds.y + (doc_r - vis_top) as u16;
            let c0 = if doc_r == sr { sc.min(max_rel_c) } else { 0 };
            let c1 = if doc_r == er {
                ec.min(max_rel_c)
            } else {
                max_rel_c
            };
            let mut line = String::new();
            for rel_c in c0..=c1 {
                line.push_str(self.cell(b_left + rel_c as u16, screen_r));
            }
            lines.push(line.trim_end().to_string());
        }
        lines.join("\n")
    }

    pub fn word_bounds_at(&self, bounds: Rect, col: u16, row: u16) -> Option<(u16, u16)> {
        if !contains(bounds, col, row) {
            return None;
        }
        let is_word = |c: u16| {
            let sym = self.cell(c, row);
            !sym.is_empty() && !sym.chars().all(char::is_whitespace)
        };
        if !is_word(col) {
            return None;
        }
        let min_c = bounds.x;
        let max_c = bounds.x + bounds.width.saturating_sub(1);
        let mut left = col;
        while left > min_c && is_word(left - 1) {
            left -= 1;
        }
        let mut right = col;
        while right < max_c && is_word(right + 1) {
            right += 1;
        }
        Some((left, right))
    }
}

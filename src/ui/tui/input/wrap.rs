use super::types::{InputBox, VisualLine};

use unicode_width::UnicodeWidthChar;

impl InputBox {
    pub fn cmd_cursor_visual_col(&self) -> u16 {
        self.cmd_line
            .chars()
            .take(self.cmd_col)
            .map(char_display_width)
            .sum::<usize>() as u16
    }

    /// Updates the wrap width (in display cells) used for visual Up/Down navigation.
    pub fn set_wrap_width(&mut self, width: usize) {
        self.wrap_width = width;
    }

    /// Returns all logical lines soft-wrapped to `max_width` display cells.
    pub fn visual_lines(&self, max_width: usize) -> Vec<VisualLine> {
        let mut out = Vec::new();
        for (logical_row, line) in self.lines.iter().enumerate() {
            out.extend(wrap_logical_line(logical_row, line, max_width));
        }
        out
    }

    /// Maps the current cursor `(self.row, self.col)` into `(visual_row, visual_col)` within `vlines`.
    pub fn cursor_visual_pos(&self, vlines: &[VisualLine]) -> (usize, usize) {
        for (vi, vl) in vlines.iter().enumerate() {
            if vl.logical_row != self.row {
                continue;
            }
            let is_last_of_logical = vlines
                .get(vi + 1)
                .is_none_or(|next| next.logical_row != vl.logical_row);
            let in_range = if is_last_of_logical {
                self.col >= vl.char_start && self.col <= vl.char_end
            } else {
                self.col >= vl.char_start && self.col < vl.char_end
            };
            if in_range {
                let offset = self.col - vl.char_start;
                let vcol: usize = self.lines[self.row]
                    .chars()
                    .skip(vl.char_start)
                    .take(offset)
                    .map(char_display_width)
                    .sum();
                return (vi, vcol);
            }
        }
        (0, 0)
    }

    /// Number of visible rows desired inside the input box (clamped to 3..=8),
    /// accounting for soft-wrapped visual lines when `max_width > 0`.
    pub fn desired_inner_height_for(&self, max_width: usize) -> u16 {
        let count = if max_width == 0 {
            self.lines.len()
        } else {
            self.visual_lines(max_width).len()
        };
        (count as u16).clamp(3, 8)
    }

    pub(super) fn move_to_visual_line(
        &mut self,
        vlines: &[VisualLine],
        target_vi: usize,
        target_vcol: usize,
    ) {
        let target = &vlines[target_vi];
        let is_last_of_logical = vlines
            .get(target_vi + 1)
            .is_none_or(|next| next.logical_row != target.logical_row);
        let max_col = if is_last_of_logical {
            target.char_end
        } else {
            target.char_end.saturating_sub(1).max(target.char_start)
        };
        let mut acc_w = 0usize;
        let mut chosen = target.char_start;
        for (offset, ch) in self.lines[target.logical_row]
            .chars()
            .skip(target.char_start)
            .take(max_col.saturating_sub(target.char_start))
            .enumerate()
        {
            let cw = char_display_width(ch);
            if acc_w + cw > target_vcol {
                break;
            }
            acc_w += cw;
            chosen = target.char_start + offset + 1;
        }
        self.row = target.logical_row;
        self.col = chosen.min(max_col);
    }
}

fn char_display_width(c: char) -> usize {
    if c == '\t' { 4 } else { c.width().unwrap_or(0) }
}

fn next_wrap_segment(chars: &[(char, usize)], start: usize, max_w: usize) -> (usize, usize) {
    let mut i = start;
    let mut w = 0usize;
    let mut seen_non_ws = false;
    let mut last_break: Option<(usize, usize)> = None;

    while i < chars.len() {
        let (ch, cw) = chars[i];
        if w + cw > max_w {
            if i == start {
                // Single wide character wider than max_w: emit it to guarantee progress.
                return (start + 1, cw);
            }
            if !ch.is_whitespace()
                && let Some((brk_idx, brk_w)) = last_break
                && brk_idx > start
            {
                return (brk_idx, brk_w);
            }
            return (i, w);
        }
        w += cw;
        if ch.is_whitespace() {
            if seen_non_ws {
                last_break = Some((i + 1, w));
            }
        } else {
            seen_non_ws = true;
        }
        i += 1;
    }
    (chars.len(), w)
}

fn wrap_logical_line(logical_row: usize, line: &str, max_width: usize) -> Vec<VisualLine> {
    let max_w = max_width.max(1);
    let chars: Vec<(char, usize)> = line.chars().map(|c| (c, char_display_width(c))).collect();
    if chars.is_empty() {
        return vec![VisualLine {
            logical_row,
            char_start: 0,
            char_end: 0,
            text: String::new(),
            width: 0,
        }];
    }

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let (end, line_w) = next_wrap_segment(&chars, start, max_w);

        let mut text = String::new();
        for &(ch, _) in &chars[start..end] {
            if ch == '\t' {
                text.push_str("    ");
            } else {
                text.push(ch);
            }
        }
        out.push(VisualLine {
            logical_row,
            char_start: start,
            char_end: end,
            text,
            width: line_w,
        });
        start = end;
    }
    out
}

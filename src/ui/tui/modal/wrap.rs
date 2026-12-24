use super::super::buffer::CopyLine;
use crate::base::fuzzy_filter;
use crate::domain::ui_port::Pick;
use crate::ui::render::WrapJoin;

use ratatui::layout::Rect;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(super) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            skip_csi(&mut chars);
        } else {
            out.push(c);
        }
    }
    out
}

fn skip_csi(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for ch in chars.by_ref() {
        if ('@'..='~').contains(&ch) {
            break;
        }
    }
}

pub(super) fn choose_many_prefix(is_chosen: bool, is_sel: bool) -> String {
    let box_s = if is_chosen { "[x]" } else { "[ ]" };
    let marker = if is_sel { "▸" } else { " " };
    format!("{marker} {box_s} ")
}

pub(super) fn wrap_viewer_lines(
    raw_lines: &[String],
    max_width: usize,
) -> (Vec<String>, Vec<CopyLine>) {
    let max_w = max_width.max(8);
    let mut styled_out = Vec::with_capacity(raw_lines.len());
    let mut copy_out = Vec::with_capacity(raw_lines.len());
    for raw in raw_lines {
        push_wrapped_viewer_line(raw, max_w, &mut styled_out, &mut copy_out);
    }
    (styled_out, copy_out)
}

fn push_wrapped_viewer_line(
    raw: &str,
    max_w: usize,
    styled_out: &mut Vec<String>,
    copy_out: &mut Vec<CopyLine>,
) {
    let plain = strip_ansi(raw);
    if plain.width() <= max_w {
        styled_out.push(raw.to_string());
        copy_out.push(CopyLine::plain(plain));
        return;
    }
    let leading: String = plain.chars().take_while(|c| *c == ' ').collect();
    let cont_indent = if leading.len() < max_w / 2 {
        leading
    } else {
        String::new()
    };
    let indent_w = cont_indent.width();
    let rest = &plain[cont_indent.len()..];
    let body_w = max_w.saturating_sub(indent_w).max(8);
    for (idx, (chunk, join)) in wrap_words_joined(rest, body_w).into_iter().enumerate() {
        let line = format!("{cont_indent}{chunk}");
        let line_w = line.width();
        let content_start = if idx == 0 { 0 } else { indent_w };
        styled_out.push(line.clone());
        copy_out.push(CopyLine::with_bounds(line, content_start, line_w, join));
    }
}

pub(super) fn pop_word(buf: &mut String) {
    while buf.ends_with(char::is_whitespace) {
        buf.pop();
    }
    while let Some(ch) = buf.chars().last() {
        if ch.is_whitespace() {
            break;
        }
        buf.pop();
    }
}

pub(super) fn choose_prefix(index: usize, selected: bool) -> String {
    let marker = if selected { "▸ " } else { "  " };
    if index < 9 {
        format!("{marker}[{}] ", index + 1)
    } else {
        format!("{marker}    ")
    }
}

pub(super) fn wrapped_line_count(text: &str, max_width: usize) -> usize {
    let w = max_width.max(1);
    let mut count = 0usize;
    for raw in text.split('\n') {
        count += wrap_words(raw, w).len();
    }
    count.max(1)
}

/// Word-wraps `text` into visual lines of at most `max_width` cells, prepending `prefix`
/// on the first visual line and indenting continuation lines to match `prefix`'s display width.
pub(super) fn wrap_option_text(prefix: &str, text: &str, max_width: usize) -> Vec<String> {
    let prefix_w = prefix.width();
    let body_w = max_width.saturating_sub(prefix_w).max(6);
    let indent = " ".repeat(prefix_w);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        for piece in wrap_words(raw, body_w) {
            if out.is_empty() {
                out.push(format!("{prefix}{piece}"));
            } else {
                out.push(format!("{indent}{piece}"));
            }
        }
    }
    if out.is_empty() {
        out.push(prefix.to_string());
    }
    out
}

fn wrap_words(text: &str, max_width: usize) -> Vec<String> {
    wrap_words_joined(text, max_width)
        .into_iter()
        .map(|(l, _)| l)
        .collect()
}

fn wrap_words_joined(text: &str, max_width: usize) -> Vec<(String, WrapJoin)> {
    let max_w = max_width.max(1);
    if text.is_empty() {
        return vec![(String::new(), WrapJoin::Newline)];
    }
    let mut lines: Vec<(String, WrapJoin)> = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;
    let mut current_join = WrapJoin::Newline;

    for word in text.split_whitespace() {
        let word_w = word.width();
        if current.is_empty() {
            if word_w <= max_w {
                current.push_str(word);
                current_w = word_w;
            } else {
                push_hard_wrapped(
                    word,
                    max_w,
                    &mut lines,
                    &mut current,
                    &mut current_w,
                    &mut current_join,
                );
            }
        } else if current_w + 1 + word_w <= max_w {
            current.push(' ');
            current.push_str(word);
            current_w += 1 + word_w;
        } else {
            lines.push((std::mem::take(&mut current), current_join));
            current_w = 0;
            current_join = WrapJoin::Space;
            if word_w <= max_w {
                current.push_str(word);
                current_w = word_w;
            } else {
                push_hard_wrapped(
                    word,
                    max_w,
                    &mut lines,
                    &mut current,
                    &mut current_w,
                    &mut current_join,
                );
            }
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push((current, current_join));
    }
    lines
}

fn push_hard_wrapped(
    word: &str,
    max_w: usize,
    lines: &mut Vec<(String, WrapJoin)>,
    current: &mut String,
    current_w: &mut usize,
    current_join: &mut WrapJoin,
) {
    for ch in word.chars() {
        let cw = ch.width().unwrap_or(0);
        if *current_w + cw > max_w && !current.is_empty() {
            lines.push((std::mem::take(current), *current_join));
            *current_w = 0;
            *current_join = WrapJoin::Direct;
        }
        current.push(ch);
        *current_w += cw;
    }
}

pub(super) fn scroll_offset_for_range(
    sel_start: usize,
    sel_end: usize,
    page_h: usize,
    total_rows: usize,
) -> usize {
    if page_h == 0 || total_rows <= page_h {
        return 0;
    }
    let max_offset = total_rows - page_h;
    if sel_end <= page_h {
        0
    } else {
        sel_end
            .saturating_sub(page_h)
            .min(sel_start)
            .min(max_offset)
    }
}

pub(super) fn refilter_pick(
    pick: &Pick,
    filter: &str,
    filtered: &mut Vec<usize>,
    selected: &mut usize,
) {
    if filter.is_empty() {
        *filtered = (0..pick.items.len()).collect();
    } else {
        let pairs: Vec<(usize, &str)> = pick
            .names
            .iter()
            .enumerate()
            .map(|(i, name)| (i, name.as_str()))
            .collect();
        *filtered = fuzzy_filter(pairs, |v| v.1, filter)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
    }
    if *selected >= filtered.len() {
        *selected = filtered.len().saturating_sub(1);
    }
}

pub(super) fn centered_rect(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let width = ((area.width as u32 * percent_x as u32) / 100)
        .clamp(36, area.width.saturating_sub(2).max(1) as u32) as u16;
    let height = ((area.height as u32 * percent_y as u32) / 100)
        .clamp(9, area.height.saturating_sub(2).max(1) as u32) as u16;
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

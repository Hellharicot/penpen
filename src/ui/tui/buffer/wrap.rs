use crate::ui::render::WrapJoin;

use ratatui::style::Style as RatStyle;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use unicode_width::UnicodeWidthChar;

pub(crate) fn display_width(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Word-wraps plain text to lines of at most `max_width` display cells, preserving
/// leading indentation, falling back to character breaks for overlong words, and
/// recording how each wrapped line rejoins its predecessor on copy.
fn break_wrapped_word(
    ch: char,
    lines: &mut Vec<(String, WrapJoin)>,
    current: &mut String,
    current_w: &mut usize,
    last_space_byte: &mut Option<usize>,
    current_join: &mut WrapJoin,
) -> bool {
    if let Some(split_at) = last_space_byte.take() {
        let tail = current[split_at..].trim_start().to_string();
        let head = current[..split_at].trim_end().to_string();
        lines.push((head, *current_join));
        *current_join = WrapJoin::Space;
        *current = tail;
        *current_w = display_width(current);
        return ch.is_whitespace() && current.is_empty();
    }
    lines.push((std::mem::take(current), *current_join));
    *current_w = 0;
    if ch.is_whitespace() {
        *current_join = WrapJoin::Space;
        return true;
    }
    *current_join = WrapJoin::Direct;
    false
}

fn flush_wrapped_span_break(
    wrapped: &mut Vec<RatLine<'static>>,
    current: &mut Vec<RatSpan<'static>>,
    chunk: &mut String,
    style: RatStyle,
    col: &mut usize,
) {
    if !chunk.is_empty() {
        current.push(RatSpan::styled(std::mem::take(chunk), style));
    }
    wrapped.push(RatLine::from(std::mem::take(current)));
    *col = 0;
}

pub(super) fn wrap_plain_text_joined(text: &str, max_width: usize) -> Vec<(String, WrapJoin)> {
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
        if current_w + w > max_width
            && current_w > 0
            && break_wrapped_word(
                ch,
                &mut lines,
                &mut current,
                &mut current_w,
                &mut last_space_byte,
                &mut current_join,
            )
        {
            continue;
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
                flush_wrapped_span_break(&mut wrapped, &mut current, &mut chunk, style, &mut col);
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

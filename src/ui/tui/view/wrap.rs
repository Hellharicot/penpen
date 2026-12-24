use ratatui::style::Style as RatStyle;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(super) struct ItemHeader<'a> {
    pub(super) glyph: (String, RatStyle),
    pub(super) id: (String, RatStyle),
    pub(super) body: (&'a str, RatStyle),
    pub(super) cont_indent: &'a str,
}

pub(super) fn push_wrapped_item_header(
    out: &mut Vec<RatLine<'static>>,
    max_w: usize,
    header: ItemHeader<'_>,
) {
    let ItemHeader {
        glyph: (glyph, glyph_style),
        id: (id_part, id_style),
        body: (body, body_style),
        cont_indent,
    } = header;
    let prefix_w = glyph.width() + id_part.width();
    let first_w = max_w.saturating_sub(prefix_w).max(8);
    let cont_w = max_w.saturating_sub(cont_indent.width()).max(8);
    let chunks = wrap_text_cells(body, first_w, cont_w);
    if chunks.is_empty() {
        out.push(RatLine::from(vec![
            RatSpan::styled(glyph, glyph_style),
            RatSpan::styled(id_part, id_style),
        ]));
        return;
    }
    for (i, chunk) in chunks.into_iter().enumerate() {
        if i == 0 {
            out.push(RatLine::from(vec![
                RatSpan::styled(glyph.clone(), glyph_style),
                RatSpan::styled(id_part.clone(), id_style),
                RatSpan::styled(chunk, body_style),
            ]));
        } else {
            out.push(RatLine::from(vec![
                RatSpan::raw(cont_indent.to_string()),
                RatSpan::styled(chunk, body_style),
            ]));
        }
    }
}

pub(super) fn push_wrapped_field(
    out: &mut Vec<RatLine<'static>>,
    max_w: usize,
    indent: &str,
    label: &str,
    value: &str,
    label_style: RatStyle,
    value_style: RatStyle,
) {
    let first_w = max_w.saturating_sub(indent.width() + label.width()).max(8);
    let cont_indent = format!("{indent}{}", " ".repeat(label.width()));
    let cont_w = max_w.saturating_sub(cont_indent.width()).max(8);
    let mut is_first = true;
    for raw_line in value.lines() {
        let chunks = wrap_text_cells(raw_line, if is_first { first_w } else { cont_w }, cont_w);
        if chunks.is_empty() {
            if is_first && !label.is_empty() {
                out.push(RatLine::from(vec![
                    RatSpan::raw(indent.to_string()),
                    RatSpan::styled(label.to_string(), label_style),
                ]));
                is_first = false;
            }
            continue;
        }
        for chunk in chunks {
            if is_first {
                out.push(first_field_line(
                    indent,
                    label,
                    label_style,
                    chunk,
                    value_style,
                ));
                is_first = false;
            } else {
                out.push(RatLine::from(vec![
                    RatSpan::raw(cont_indent.clone()),
                    RatSpan::styled(chunk, value_style),
                ]));
            }
        }
    }
}

fn first_field_line(
    indent: &str,
    label: &str,
    label_style: RatStyle,
    chunk: String,
    value_style: RatStyle,
) -> RatLine<'static> {
    let mut spans = vec![RatSpan::raw(indent.to_string())];
    if !label.is_empty() {
        spans.push(RatSpan::styled(label.to_string(), label_style));
    }
    spans.push(RatSpan::styled(chunk, value_style));
    RatLine::from(spans)
}

/// Word-wraps `text` into display-cell chunks without ever dropping characters.
fn wrap_text_cells(text: &str, first_w: usize, cont_w: usize) -> Vec<String> {
    let first_w = first_w.max(1);
    let cont_w = cont_w.max(1);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    let mut limit = first_w;

    for word in trimmed.split_whitespace() {
        let w_cells = word.width();
        if !cur.is_empty() && cur_w + 1 + w_cells <= limit {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + w_cells;
            continue;
        }
        if !cur.is_empty() {
            rows.push(std::mem::take(&mut cur));
            cur_w = 0;
            limit = cont_w;
        }
        push_word_or_hard_break(
            word, w_cells, &mut rows, &mut cur, &mut cur_w, &mut limit, cont_w,
        );
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

fn push_word_or_hard_break(
    word: &str,
    w_cells: usize,
    rows: &mut Vec<String>,
    cur: &mut String,
    cur_w: &mut usize,
    limit: &mut usize,
    cont_w: usize,
) {
    if w_cells <= *limit {
        cur.push_str(word);
        *cur_w = w_cells;
        return;
    }
    // Hard-break an oversized token across lines so nothing is ever truncated.
    for ch in word.chars() {
        let cw = ch.width().unwrap_or(0);
        if *cur_w + cw > *limit && !cur.is_empty() {
            rows.push(std::mem::take(cur));
            *cur_w = 0;
            *limit = cont_w;
        }
        cur.push(ch);
        *cur_w += cw;
    }
}

pub(super) fn truncate_cells(text: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if text.width() <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let limit = max_w.saturating_sub(1);
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > limit {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

pub(super) fn truncate_display(text: &str, max_cells: usize) -> String {
    if text.width() <= max_cells {
        return text.to_string();
    }
    if max_cells == 0 {
        return String::new();
    }
    if max_cells == 1 {
        return "…".to_string();
    }
    let limit = max_cells - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

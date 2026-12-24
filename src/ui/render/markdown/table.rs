use super::inline::{dim, inline};
use super::wrap::wrap_line;
use crate::base::style::{Line, Role, Span, Style};

use unicode_width::UnicodeWidthStr;

/// Rows of `| a | b |`, with their columns aligned. The row of dashes is drawn again. When
/// the table is wider than `width`, its widest columns narrow, and their cells wrap.
pub(super) fn table(rows: &[String], width: Option<usize>) -> Vec<Line> {
    let cells = |row: &str| -> Vec<String> {
        let row = row.trim().trim_start_matches('|').trim_end_matches('|');
        row.split('|').map(|v| v.trim().to_string()).collect()
    };
    let is_separator = |row: &[String]| {
        row.iter()
            .all(|v| !v.is_empty() && v.chars().all(|c| matches!(c, '-' | ':' | ' ')))
    };
    let rows: Vec<Vec<String>> = rows.iter().map(|v| cells(v)).collect();
    let has_header = rows.get(1).is_some_and(|v| is_separator(v));
    let body: Vec<&Vec<String>> = rows.iter().filter(|v| !is_separator(v)).collect();
    let rendered: Vec<Vec<Vec<Span>>> = body
        .iter()
        .map(|row| row.iter().map(|cell| inline(cell)).collect())
        .collect();
    let columns = rendered.iter().map(Vec::len).max().unwrap_or_default();
    let span_width = |spans: &[Span]| spans.iter().map(|v| v.text.width()).sum::<usize>();
    let mut widths: Vec<usize> = (0..columns)
        .map(|i| {
            let cells = rendered.iter().filter_map(|v| v.get(i));
            cells.map(|v| span_width(v)).max().unwrap_or_default()
        })
        .collect();
    fit(
        &mut widths,
        width.map(|v| v.saturating_sub(3 * columns.saturating_sub(1))),
    );
    let mut lines = vec![];
    for (i, row) in rendered.into_iter().enumerate() {
        let is_header = has_header && i == 0;
        let wrapped: Vec<Vec<Line>> = widths
            .iter()
            .enumerate()
            .map(|(column, cell_width)| {
                let cell = row.get(column).cloned().unwrap_or_default();
                let cell = Line::new(cell);
                wrap_line(&cell, &Line::default(), *cell_width)
            })
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        for row_line in 0..height {
            lines.push(build_table_row_line(
                &widths, &wrapped, row_line, is_header, span_width,
            ));
        }
        if is_header {
            let rule: Vec<String> = widths.iter().map(|v| "─".repeat(*v)).collect();
            lines.push(dim(&rule.join("─┼─")));
        }
    }
    lines
}

fn build_table_row_line(
    widths: &[usize],
    wrapped: &[Vec<Line>],
    row_line: usize,
    is_header: bool,
    span_width: impl Fn(&[Span]) -> usize,
) -> Line {
    let mut spans = vec![];
    for (column, cell_width) in widths.iter().enumerate() {
        if column > 0 {
            spans.push(Span::new(" │ ", Style::role(Role::Dim)));
        }
        let part = wrapped[column].get(row_line).cloned().unwrap_or_default();
        let padding = cell_width.saturating_sub(span_width(&part.spans));
        spans.extend(part.spans.into_iter().map(|mut span| {
            span.style.bold |= is_header;
            span
        }));
        spans.push(Span::plain(" ".repeat(padding)));
    }
    Line::new(spans)
}

/// Narrows the widest columns until they fit in `room`, none under a few characters.
fn fit(widths: &mut [usize], room: Option<usize>) {
    const MIN_WIDTH: usize = 6;
    let Some(room) = room else {
        return;
    };
    while widths.iter().sum::<usize>() > room {
        let Some(widest) = (0..widths.len()).max_by_key(|i| widths[*i]) else {
            return;
        };
        if widths[widest] <= MIN_WIDTH {
            return;
        }
        widths[widest] -= 1;
    }
}

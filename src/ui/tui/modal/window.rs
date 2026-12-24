use super::super::style::{ansi_to_lines, to_ratatui_color, to_ratatui_style};
use crate::base::style::{Color, Palette, Role, Style};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style as RatStyle;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};

/// Renders a clean, syntax-colored, scrollable unified diff inside `area`.
/// Returns `(visible_height, max_scroll)`.
fn style_diff_line(raw: &str, palette: &Palette, color: bool) -> RatLine<'static> {
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_control() && c != '\t' {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect();
    let style =
        if clean.starts_with("+++") || clean.starts_with("---") || clean.starts_with("diff ") {
            to_ratatui_style(
                Style {
                    bold: true,
                    ..Style::role(Role::Warning)
                },
                palette,
                color,
            )
        } else if clean.starts_with('+') {
            to_ratatui_style(Style::role(Role::Success), palette, color)
        } else if clean.starts_with('-') {
            to_ratatui_style(Style::role(Role::Error), palette, color)
        } else if clean.starts_with("@@") {
            to_ratatui_style(Style::role(Role::ListMarker), palette, color)
        } else {
            RatStyle::default()
        };
    RatLine::from(RatSpan::styled(clean, style))
}

pub struct ScrollWindow<'a> {
    pub title: &'a str,
    pub lines: &'a [String],
    pub scroll: &'a mut usize,
    pub footer: &'a str,
}

pub fn render_diff_window(
    frame: &mut Frame,
    area: Rect,
    window: ScrollWindow<'_>,
    palette: &Palette,
    color: bool,
) -> (usize, usize) {
    let ScrollWindow {
        title,
        lines,
        scroll,
        footer,
    } = window;
    frame.render_widget(Clear, area);

    let border_style = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiBorder)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let code_bg = palette.color(Role::CodeBg);
    let bg_style = if color && code_bg != Color::Default {
        RatStyle::default().bg(to_ratatui_color(code_bg))
    } else {
        RatStyle::default()
    };

    let page_h = area.height.saturating_sub(2) as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(page_h);
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }

    let range_badge = if total == 0 {
        " empty ".to_string()
    } else {
        let first = (*scroll + 1).min(total);
        let last = (*scroll + page_h).min(total);
        format!(" {first}-{last}/{total} ")
    };

    let block = Block::default()
        .title_top(RatLine::from(RatSpan::styled(
            format!(" {title} "),
            border_style,
        )))
        .title_top(RatLine::from(RatSpan::styled(range_badge, dim)).right_aligned())
        .title_bottom(RatLine::from(RatSpan::styled(footer, dim)).right_aligned())
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .style(bg_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let visible: Vec<RatLine<'static>> = if lines.is_empty() {
        vec![RatLine::from(RatSpan::styled("  (no changes)", dim))]
    } else {
        lines
            .iter()
            .skip(*scroll)
            .take(page_h)
            .map(|raw| style_diff_line(raw, palette, color))
            .collect()
    };
    frame.render_widget(Paragraph::new(visible).style(bg_style), inner);

    if total > page_h && page_h > 0 {
        let mut sb_state = ScrollbarState::new(max_scroll).position(*scroll);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(None),
            inner,
            &mut sb_state,
        );
    }

    (page_h.max(1), max_scroll)
}

/// Renders a clean, scrollable text/data viewer window (used for `:help`, `:info`, `:stats`,
/// `:set`, `:auto`, `:agent show`, `:session show`).
pub(super) fn render_text_window(
    frame: &mut Frame,
    area: Rect,
    window: ScrollWindow<'_>,
    palette: &Palette,
    color: bool,
) -> (usize, usize) {
    let ScrollWindow {
        title,
        lines,
        scroll,
        footer,
    } = window;
    frame.render_widget(Clear, area);

    let border_style = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiBorder)
        },
        palette,
        color,
    );
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);

    let page_h = area.height.saturating_sub(2) as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(page_h);
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }

    let range_badge = if total == 0 {
        " empty ".to_string()
    } else if total > page_h {
        let first = (*scroll + 1).min(total);
        let last = (*scroll + page_h).min(total);
        format!(" {first}-{last}/{total} ")
    } else {
        format!(" {total} lines ")
    };

    let block = Block::default()
        .title_top(RatLine::from(RatSpan::styled(format!(" {title} "), accent)))
        .title_top(RatLine::from(RatSpan::styled(range_badge, dim)).right_aligned())
        .title_bottom(RatLine::from(RatSpan::styled(footer, dim)).right_aligned())
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let visible: Vec<RatLine<'static>> = if lines.is_empty() {
        vec![RatLine::from(RatSpan::styled("  (empty)", dim))]
    } else {
        lines
            .iter()
            .skip(*scroll)
            .take(page_h)
            .map(|raw| {
                let mut parsed = ansi_to_lines(raw);
                let mut line = parsed.pop().unwrap_or_default();
                line.spans.insert(0, RatSpan::raw(" "));
                line
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(visible), inner);

    if total > page_h && page_h > 0 {
        let mut sb_state = ScrollbarState::new(max_scroll).position(*scroll);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(None),
            inner,
            &mut sb_state,
        );
    }

    (page_h.max(1), max_scroll)
}

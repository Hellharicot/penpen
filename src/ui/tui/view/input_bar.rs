use super::super::app::TuiApp;
use super::super::input::InputBox;
use super::super::style::to_ratatui_style;
use super::mascot_view::draw_mascot;
use super::status::{auto_mode_color, build_status_spans, split_status_segments};
use super::tabs::mascot_width;
use super::wrap::truncate_display;
use crate::base::icons::{ATTACH, HOURGLASS};
use crate::base::style::{Role, Style};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use unicode_width::UnicodeWidthStr;

pub(super) fn draw_input_row(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let mascot_w = mascot_width(area.width);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(mascot_w), Constraint::Min(10)])
        .split(area);

    if mascot_w > 0 {
        draw_mascot(frame, app, cols[0]);
    }
    let palette = app.status.palette.clone();
    let color = app.status.color;
    if let Some(modal) = &mut app.active_modal
        && modal.is_inline()
    {
        modal.render_inline(frame, cols[1], &palette, color);
    } else {
        draw_input_box(frame, app, cols[1]);
    }
}

pub(super) fn draw_pending_input_bar(
    frame: &mut Frame,
    app: &mut TuiApp,
    area: Rect,
    mascot_w: u16,
) {
    let Some(pending) = app.active_pending_input() else {
        return;
    };
    let palette = &app.status.palette;
    let color = app.status.color;
    let warn = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Warning)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);

    let single_line = pending.replace('\n', " ↵ ");
    let bar_x = area.x + mascot_w;
    let bar_w = area.width.saturating_sub(mascot_w);
    let target = Rect::new(bar_x, area.y, bar_w, 1);
    app.regions.pending_bar = target;

    let hint = if app.active_pending_interrupt_requested() {
        " · interrupting..."
    } else {
        " · Enter: interrupt & send · Esc: edit"
    };
    let prefix = format!("{HOURGLASS} Queued: ");
    let reserved = prefix.chars().count() + hint.chars().count() + 4;
    let avail = (bar_w as usize).saturating_sub(reserved).max(8);
    let preview: String = if single_line.chars().count() > avail {
        let mut s: String = single_line.chars().take(avail.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        single_line
    };

    let line = RatLine::from(vec![
        RatSpan::styled(prefix, warn),
        RatSpan::styled(preview, text_style),
        RatSpan::styled(hint, dim),
    ]);
    frame.render_widget(Paragraph::new(line), target);
}

pub(super) fn collect_attached_preview(app: &TuiApp) -> Vec<String> {
    let mut list = app.status.attachments.clone();
    if !app.input.is_empty() {
        for path in (app.extract_at_mentions)(&app.input.text()) {
            if !list.contains(&path) {
                list.push(path);
            }
        }
    }
    list
}

pub(super) fn draw_attachments_bar(
    frame: &mut Frame,
    app: &TuiApp,
    area: Rect,
    mascot_w: u16,
    attached: &[String],
) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);

    let bar_x = area.x + mascot_w;
    let bar_w = area.width.saturating_sub(mascot_w);
    let target = Rect::new(bar_x, area.y, bar_w, 1);

    let count = attached.len();
    let label = if count == 1 {
        format!(" {ATTACH} 1 file: ")
    } else {
        format!(" {ATTACH} {count} files: ")
    };
    let hint = " · Alt+F: manage · :files";
    let joined = attached.join(" · ");
    let reserved = label.chars().count() + hint.chars().count() + 2;
    let avail = (bar_w as usize).saturating_sub(reserved).max(8);
    let preview = truncate_display(&joined, avail);

    let line = RatLine::from(vec![
        RatSpan::styled(label, accent),
        RatSpan::styled(preview, text_style),
        RatSpan::styled(hint, dim),
    ]);
    frame.render_widget(Paragraph::new(line), target);
}

pub(super) fn draw_vi_command_bar(frame: &mut Frame, app: &TuiApp, area: Rect, mascot_w: u16) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let auto_color = auto_mode_color(app.status.auto_mode, palette);
    let prefix_style = to_ratatui_style(
        Style {
            bold: true,
            color: Some(auto_color),
            ..Style::default()
        },
        palette,
        color,
    );
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);

    let bar_x = area.x + mascot_w;
    let bar_w = area.width.saturating_sub(mascot_w);
    let target = Rect::new(bar_x, area.y, bar_w, 1);

    let cmd = &app.input.cmd_line;
    let (colon, rest) = cmd.split_at(cmd.len().min(1));
    let hint = "  (Enter: run · Tab: complete · Esc: cancel)";
    let used = cmd.width() + hint.width() + 2;
    let mut spans = vec![
        RatSpan::raw(" "),
        RatSpan::styled(colon.to_string(), prefix_style),
        RatSpan::styled(rest.to_string(), text_style),
    ];
    if used <= bar_w as usize {
        spans.push(RatSpan::styled(hint, dim));
    }
    frame.render_widget(Paragraph::new(RatLine::from(spans)), target);

    if app.active_modal.is_none() && target.width > 1 {
        let cur_x =
            (target.x + 1 + app.input.cmd_cursor_visual_col()).min(target.x + target.width - 1);
        frame.set_cursor_position(Position::new(cur_x, target.y));
    }
}

fn build_input_lines(
    input: &mut InputBox,
    inner_h: usize,
    wrap_w: usize,
    prompt_style: RatStyle,
    dim: RatStyle,
) -> (Vec<RatLine<'static>>, usize, usize, usize) {
    if input.is_empty() {
        input.scroll_top = 0;
        let placeholder = vec![RatLine::from(vec![
            RatSpan::styled("❯ ", prompt_style),
            RatSpan::styled("Type a message or :help...", dim),
        ])];
        return (placeholder, 0, 0, 1);
    }
    let vlines = input.visual_lines(wrap_w);
    let total = vlines.len();
    let (cv_row, cv_col) = input.cursor_visual_pos(&vlines);
    if cv_row < input.scroll_top {
        input.scroll_top = cv_row;
    } else if inner_h > 0 && cv_row >= input.scroll_top + inner_h {
        input.scroll_top = cv_row + 1 - inner_h;
    }
    let max_scroll = total.saturating_sub(inner_h);
    if input.scroll_top > max_scroll {
        input.scroll_top = max_scroll;
    }
    let scroll_top = input.scroll_top;
    let visible: Vec<RatLine<'static>> = vlines
        .into_iter()
        .enumerate()
        .skip(scroll_top)
        .take(inner_h)
        .map(|(vi, vl)| {
            let prefix = if vi == 0 { "❯ " } else { "  " };
            RatLine::from(vec![
                RatSpan::styled(prefix, prompt_style),
                RatSpan::raw(vl.text),
            ])
        })
        .collect();
    (visible, cv_row, cv_col, total)
}

fn input_hint_text(width: u16) -> &'static str {
    if width >= 98 {
        " · Shift+Tab: mode · Enter: send · Alt+Enter: newline · ^O: edit · Tab: :cmd "
    } else if width >= 76 {
        " · Shift+Tab: mode · Enter: send · ^O: edit · Tab: :cmd "
    } else {
        " · Enter: send · Tab: :cmd "
    }
}

fn draw_input_box(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let auto_color = auto_mode_color(app.status.auto_mode, palette);
    let border_style = to_ratatui_style(
        Style {
            color: Some(auto_color),
            ..Style::default()
        },
        palette,
        color,
    );
    let auto_badge_style = to_ratatui_style(
        Style {
            bold: true,
            color: Some(auto_color),
            ..Style::default()
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let warn = to_ratatui_style(Style::role(Role::Warning), palette, color);

    let (context_segments, _) = split_status_segments(&app.status.segments);
    let mut top_spans: Vec<RatSpan<'static>> = Vec::new();
    let hide_inline_head = mascot::is_shown();
    let default_status_bg = Some(crate::base::style::status_bar_bg(auto_color));
    let status_spans = build_status_spans(
        &context_segments,
        &app.status.style,
        &app.status.separator,
        auto_color,
        default_status_bg,
        palette,
        color,
        hide_inline_head,
    );
    if !status_spans.is_empty() {
        top_spans.push(RatSpan::raw(" "));
        top_spans.extend(status_spans);
        top_spans.push(RatSpan::raw(" "));
    }

    let bottom_title = RatLine::from(vec![
        RatSpan::styled(
            format!(" {}", app.status.auto_mode.badge()),
            auto_badge_style,
        ),
        RatSpan::styled(" · ", dim),
        RatSpan::styled(app.input.mode_badge(), auto_badge_style),
        RatSpan::styled(input_hint_text(area.width), dim),
    ])
    .right_aligned();

    let mut block = Block::default()
        .title_bottom(bottom_title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let top_status_w: usize = top_spans.iter().map(|sp| sp.content.width()).sum();
    if let Some(notice) = app.active_notice() {
        // Reserve room for corners (2), left status segments, and at least 1 border dash.
        let avail = (area.width as usize).saturating_sub(2 + top_status_w + 1);
        if avail >= 5 {
            let fitted = truncate_display(notice, avail.saturating_sub(2));
            block = block.title_top(
                RatLine::from(RatSpan::styled(format!(" {fitted} "), warn)).right_aligned(),
            );
        }
    }
    if !top_spans.is_empty() {
        block = block.title_top(RatLine::from(top_spans));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let inner_h = inner.height as usize;
    let wrap_w = inner.width.saturating_sub(3).max(1) as usize;
    app.input.set_wrap_width(wrap_w);
    let (lines, cur_vrow, cur_vcol, total_vlines) =
        build_input_lines(&mut app.input, inner_h, wrap_w, auto_badge_style, dim);
    frame.render_widget(Paragraph::new(lines), inner);

    if total_vlines > inner_h && inner_h > 0 {
        let max_scroll = total_vlines.saturating_sub(inner_h);
        let mut sb_state = ScrollbarState::new(max_scroll).position(app.input.scroll_top);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(None);
        frame.render_stateful_widget(scrollbar, inner, &mut sb_state);
    }

    if app.active_modal.is_none()
        && !app.input.is_vi_command()
        && inner.width > 2
        && inner.height > 0
    {
        let cur_x = (inner.x + 2 + cur_vcol as u16).min(inner.x + inner.width - 1);
        let cur_y = (inner.y + cur_vrow.saturating_sub(app.input.scroll_top) as u16)
            .min(inner.y + inner.height - 1);
        frame.set_cursor_position(Position::new(cur_x, cur_y));
    }
}

pub(super) fn draw_completion_popup(frame: &mut Frame, app: &TuiApp, input_row: Rect) {
    let Some(popup) = &app.input.completion else {
        return;
    };
    let h = (popup.items.len().min(8) as u16) + 2;
    let w = input_row.width.clamp(24, 64);
    let x = input_row.x + mascot_width(input_row.width);
    let y = input_row.y.saturating_sub(h);
    let area = Rect::new(x, y, w.min(frame.area().width.saturating_sub(x)), h);
    frame.render_widget(Clear, area);

    let accent = to_ratatui_style(
        Style::role(Role::UiAccent),
        &app.status.palette,
        app.status.color,
    );
    let dim = to_ratatui_style(
        Style::role(Role::Dim),
        &app.status.palette,
        app.status.color,
    );
    let hl = RatStyle::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);

    let popup_title = if app.input.is_vi_command()
        || app
            .input
            .lines
            .get(app.input.row)
            .is_some_and(|l| l.trim_start().starts_with(':'))
    {
        " Completions (Tab / Enter) "
    } else if app.input.has_active_at_mention() {
        " Files (@ · Tab / Enter) "
    } else {
        " Paths (Tab / Enter) "
    };
    let block = Block::default()
        .title(RatSpan::styled(popup_title, accent))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let page_h = inner.height as usize;
    let offset = popup.selected.saturating_sub(page_h.saturating_sub(1));
    let name_col = popup
        .items
        .iter()
        .map(|c| c.display.chars().count())
        .max()
        .unwrap_or(14)
        .clamp(12, 28);
    let lines: Vec<RatLine<'static>> = popup
        .items
        .iter()
        .enumerate()
        .skip(offset)
        .take(page_h)
        .map(|(i, cand)| {
            let style = if i == popup.selected {
                hl
            } else {
                RatStyle::default()
            };
            let desc_style = if i == popup.selected { hl } else { dim };
            let pad = name_col.saturating_sub(cand.display.chars().count());
            let mut spans = vec![RatSpan::styled(
                format!(" {}{} ", cand.display, " ".repeat(pad)),
                style,
            )];
            if !cand.description.is_empty() {
                spans.push(RatSpan::styled(cand.description.clone(), desc_style));
            }
            RatLine::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

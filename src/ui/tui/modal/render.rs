use super::super::style::{ansi_to_lines, to_ratatui_style};
use super::types::{ActiveModal, ModalState};
use super::window::{ScrollWindow, render_diff_window, render_text_window};
use super::wrap::{
    centered_rect, choose_many_prefix, choose_prefix, scroll_offset_for_range, wrap_option_text,
    wrap_viewer_lines, wrapped_line_count,
};
use crate::base::style::{Palette, Role, Style};

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    Wrap,
};
use unicode_width::UnicodeWidthStr;

use std::collections::BTreeSet;

impl ActiveModal {
    /// Renders inline prompts (`Choose`, `ChooseMany`, `Confirm`, `Text`) inside the bottom input area.
    fn render_inline_options(
        frame: &mut Frame,
        inner: Rect,
        title: &str,
        options: &[String],
        selected: usize,
        chosen: Option<&BTreeSet<usize>>,
        accent: RatStyle,
    ) -> (Rect, Vec<usize>) {
        let highlight = RatStyle::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        let title_h = wrapped_line_count(title, inner.width as usize).clamp(1, 6) as u16;
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(title_h), Constraint::Min(1)])
            .split(inner);
        frame.render_widget(
            Paragraph::new(title)
                .style(accent)
                .wrap(Wrap { trim: false }),
            chunks[0],
        );
        let page_h = chunks[1].height as usize;
        let list_w = chunks[1].width.saturating_sub(1).max(10) as usize;
        let mut visual_rows: Vec<(usize, RatLine<'static>)> = Vec::new();
        let (mut sel_start, mut sel_end) = (0usize, 0usize);
        for (i, opt) in options.iter().enumerate() {
            let is_sel = i == selected;
            let prefix = match chosen {
                Some(set) => choose_many_prefix(set.contains(&i), is_sel),
                None => choose_prefix(i, is_sel),
            };
            let style = if is_sel {
                highlight
            } else {
                RatStyle::default()
            };
            let start_row = visual_rows.len();
            for wrapped in wrap_option_text(&prefix, opt, list_w) {
                visual_rows.push((i, RatLine::from(RatSpan::styled(wrapped, style))));
            }
            if is_sel {
                sel_start = start_row;
                sel_end = visual_rows.len();
            }
        }
        let total_rows = visual_rows.len();
        let offset = scroll_offset_for_range(sel_start, sel_end, page_h, total_rows);
        let mut row_options = Vec::new();
        let visible: Vec<RatLine<'static>> = visual_rows
            .into_iter()
            .skip(offset)
            .take(page_h)
            .map(|(opt_idx, line)| {
                row_options.push(opt_idx);
                line
            })
            .collect();
        frame.render_widget(Paragraph::new(visible), chunks[1]);
        if total_rows > page_h && page_h > 0 {
            let mut sb = ScrollbarState::new(total_rows.saturating_sub(page_h)).position(offset);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(None)
                    .end_symbol(None)
                    .track_symbol(None),
                chunks[1],
                &mut sb,
            );
        }
        (chunks[1], row_options)
    }

    fn render_inline_confirm(
        frame: &mut Frame,
        inner: Rect,
        prompt: &str,
        selected_yes: bool,
        accent: RatStyle,
    ) -> Rect {
        let highlight = RatStyle::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        frame.render_widget(
            Paragraph::new(prompt)
                .style(accent)
                .wrap(Wrap { trim: false }),
            chunks[0],
        );
        let yes_style = if selected_yes {
            highlight
        } else {
            RatStyle::default()
        };
        let no_style = if !selected_yes {
            highlight
        } else {
            RatStyle::default()
        };
        let btns = RatLine::from(vec![
            RatSpan::raw("  "),
            RatSpan::styled(" [Y] Yes ", yes_style),
            RatSpan::raw("    "),
            RatSpan::styled(" [N] No ", no_style),
        ]);
        frame.render_widget(Paragraph::new(btns), chunks[1]);
        chunks[1]
    }

    fn render_inline_text(
        frame: &mut Frame,
        inner: Rect,
        prompt: &str,
        value: &str,
        masked: bool,
        accent: RatStyle,
    ) -> Rect {
        let prompt_h = wrapped_line_count(prompt, inner.width as usize).clamp(1, 6) as u16;
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(prompt_h), Constraint::Min(1)])
            .split(inner);
        frame.render_widget(
            Paragraph::new(prompt)
                .style(accent)
                .wrap(Wrap { trim: false }),
            chunks[0],
        );
        let shown = if masked {
            "•".repeat(value.chars().count())
        } else {
            value.to_string()
        };
        let line = RatLine::from(vec![
            RatSpan::styled("❯ ", accent),
            RatSpan::raw(shown.clone()),
        ]);
        frame.render_widget(Paragraph::new(line), chunks[1]);
        if chunks[1].width > 2 && chunks[1].height > 0 {
            let cur_x =
                (chunks[1].x + 2 + shown.width() as u16).min(chunks[1].x + chunks[1].width - 1);
            frame.set_cursor_position(Position::new(cur_x, chunks[1].y));
        }
        chunks[1]
    }

    pub fn render_inline(&mut self, frame: &mut Frame, area: Rect, palette: &Palette, color: bool) {
        let border_style = to_ratatui_style(
            Style {
                bold: true,
                ..Style::role(Role::Warning)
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
        let footer_text = match &self.state {
            ModalState::Choose { .. } => " 1-9: pick · ↑/↓: move · Enter: select · Esc: cancel ",
            ModalState::ChooseMany { help, .. } if help.is_empty() => {
                " Space: toggle · ↑/↓: move · Enter: confirm · Esc: cancel "
            }
            ModalState::Confirm { .. } => " y/n or ←/→ · Enter: confirm · Esc: cancel ",
            ModalState::Text { help, .. } if help.is_empty() => " Enter: confirm · Esc: cancel ",
            ModalState::ChooseMany { help, .. } | ModalState::Text { help, .. } => help.as_str(),
            ModalState::Pick { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => "",
        };
        let title_tag = format!(" {} prompt ", self.circuit.label());
        let block = Block::default()
            .title_top(RatLine::from(RatSpan::styled(title_tag, border_style)))
            .title_bottom(RatLine::from(RatSpan::styled(footer_text, dim)).right_aligned())
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border_style);
        let inner = block.inner(area);
        frame.render_widget(block, area);

        self.last_row_options.clear();
        match &self.state {
            ModalState::Choose {
                title,
                options,
                selected,
                ..
            } => {
                let (list_area, rows) = Self::render_inline_options(
                    frame, inner, title, options, *selected, None, accent,
                );
                self.last_list_area = list_area;
                self.last_row_options = rows;
            }
            ModalState::ChooseMany {
                title,
                options,
                selected,
                chosen,
                ..
            } => {
                let (list_area, rows) = Self::render_inline_options(
                    frame,
                    inner,
                    title,
                    options,
                    *selected,
                    Some(chosen),
                    accent,
                );
                self.last_list_area = list_area;
                self.last_row_options = rows;
            }
            ModalState::Confirm {
                prompt,
                selected_yes,
                ..
            } => {
                self.last_list_area =
                    Self::render_inline_confirm(frame, inner, prompt, *selected_yes, accent);
            }
            ModalState::Text {
                prompt,
                value,
                masked,
                ..
            } => {
                self.last_list_area =
                    Self::render_inline_text(frame, inner, prompt, value, *masked, accent);
            }
            ModalState::Pick { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => {}
        }
    }

    /// Renders floating window modals (`Pick`, `Diff`) centered over the terminal.
    fn render_pick_overlay(
        &mut self,
        frame: &mut Frame,
        full: Rect,
        palette: &Palette,
        color: bool,
    ) {
        let ModalState::Pick {
            pick,
            filter,
            filtered,
            selected,
            ..
        } = &self.state
        else {
            return;
        };
        let popup = centered_rect(full, 76, 65);
        frame.render_widget(Clear, popup);
        let accent = to_ratatui_style(
            Style {
                bold: true,
                ..Style::role(Role::UiAccent)
            },
            palette,
            color,
        );
        let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
        let title_tag = format!(" {} prompt ", self.circuit.label());
        let block = Block::default()
            .title(RatSpan::styled(title_tag, accent))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(accent);
        let inner = block.inner(popup);
        frame.render_widget(block, popup);

        let highlight = RatStyle::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        let has_header = pick.header.is_some();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(if has_header { 1 } else { 0 }),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);
        frame.render_widget(Paragraph::new(pick.title.as_str()).style(accent), chunks[0]);
        frame.render_widget(Paragraph::new(format!("Filter: {filter}_")), chunks[1]);
        if let Some(header) = &pick.header {
            frame.render_widget(Paragraph::new(header.as_str()).style(dim), chunks[2]);
        }
        self.last_list_area = chunks[3];
        let page_h = chunks[3].height as usize;
        let offset = selected.saturating_sub(page_h.saturating_sub(1));
        let lines: Vec<RatLine> = filtered
            .iter()
            .enumerate()
            .skip(offset)
            .take(page_h)
            .map(|(vis_i, &orig_i)| {
                let raw = &pick.items[orig_i];
                let mut parsed = ansi_to_lines(raw);
                let mut line = parsed.pop().unwrap_or_default();
                let marker = if vis_i == *selected { "▸ " } else { "  " };
                line.spans.insert(0, RatSpan::raw(marker));
                if vis_i == *selected {
                    line = line.patch_style(highlight);
                }
                line
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), chunks[3]);
        let footer = if pick.help.is_empty() {
            "Type to filter · ↑/↓ move · Enter pick · Esc cancel"
        } else {
            pick.help.as_str()
        };
        frame.render_widget(Paragraph::new(footer).style(dim), chunks[4]);
    }

    pub fn render_overlay(
        &mut self,
        frame: &mut Frame,
        full: Rect,
        palette: &Palette,
        color: bool,
    ) {
        if let ModalState::Diff {
            title,
            lines,
            scroll,
            last_page_h,
            ..
        } = &mut self.state
        {
            let popup = centered_rect(full, 92, 84);
            let footer =
                " ↑/↓ j/k: scroll · PgUp/PgDn: page · g/G: top/bottom · q/Esc/Enter: close ";
            let (page_h, _) = render_diff_window(
                frame,
                popup,
                ScrollWindow {
                    title,
                    lines,
                    scroll,
                    footer,
                },
                palette,
                color,
            );
            *last_page_h = page_h;
            self.last_list_area = popup;
            return;
        }
        if let ModalState::Viewer {
            title,
            raw_lines,
            wrapped_lines,
            wrapped_copy,
            wrapped_width,
            scroll,
            last_page_h,
            ..
        } = &mut self.state
        {
            let popup_w = ((full.width as usize * 88) / 100)
                .clamp(50.min(full.width as usize), full.width as usize)
                as u16;
            let inner_w = popup_w.saturating_sub(4).max(12) as usize;
            if *wrapped_width != inner_w {
                let (styled_w, copy_w) = wrap_viewer_lines(raw_lines, inner_w);
                *wrapped_lines = styled_w;
                *wrapped_copy = copy_w;
                *wrapped_width = inner_w;
            }
            let max_h = ((full.height as usize * 84) / 100)
                .clamp(10.min(full.height as usize), full.height as usize);
            let desired_h = (wrapped_lines.len() + 4).clamp(8.min(max_h), max_h) as u16;
            let x = full.x + full.width.saturating_sub(popup_w) / 2;
            let y = full.y + full.height.saturating_sub(desired_h) / 2;
            let popup = Rect::new(x, y, popup_w, desired_h);
            let footer = if popup.width >= 76 {
                " ↑/↓ j/k: scroll · PgUp/PgDn: page · g/G: top/bottom · q/Esc/Enter: close "
            } else {
                " ↑/↓/PgUp/PgDn: scroll · q/Esc/Enter: close "
            };
            let (page_h, _) = render_text_window(
                frame,
                popup,
                ScrollWindow {
                    title,
                    lines: wrapped_lines,
                    scroll,
                    footer,
                },
                palette,
                color,
            );
            *last_page_h = page_h;
            self.last_list_area = popup;
            return;
        }
        self.render_pick_overlay(frame, full, palette, color);
    }
}

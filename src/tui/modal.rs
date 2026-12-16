//! Interactive dialogs answering `PromptRequest`:
//! - Inline prompts (`Choose`, `ChooseMany`, `Confirm`, `Text`) render inside the input box
//!   so the conversation and mascot stay unobstructed.
//! - Dedicated windows (`Pick`, `Diff`) render as centered overlays with filtering / scrolling.
use super::event::{CircuitId, PromptRequest};
use super::style::{ansi_to_lines, to_ratatui_style};
use crate::utils::fuzzy_filter;
use crate::utils::style::{Color, Palette, Role, Style};
use crate::utils::ui::Pick;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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
use std::sync::mpsc::SyncSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalOutcome {
    Continue,
    Finished,
}

enum ModalState {
    Choose {
        title: String,
        options: Vec<String>,
        selected: usize,
        reply: Option<SyncSender<Option<usize>>>,
    },
    ChooseMany {
        title: String,
        options: Vec<String>,
        selected: usize,
        chosen: BTreeSet<usize>,
        help: String,
        reply: Option<SyncSender<Option<Vec<usize>>>>,
    },
    Confirm {
        prompt: String,
        selected_yes: bool,
        reply: Option<SyncSender<Option<bool>>>,
    },
    Pick {
        pick: Pick,
        filter: String,
        filtered: Vec<usize>,
        selected: usize,
        reply: Option<SyncSender<Option<usize>>>,
    },
    Text {
        prompt: String,
        help: String,
        value: String,
        masked: bool,
        reply: Option<SyncSender<Option<String>>>,
    },
    Diff {
        title: String,
        lines: Vec<String>,
        scroll: usize,
        last_page_h: usize,
        reply: Option<SyncSender<Option<()>>>,
    },
}

pub struct ActiveModal {
    pub circuit: CircuitId,
    state: ModalState,
    last_list_area: Rect,
}

impl ActiveModal {
    pub fn from_request(circuit: CircuitId, request: PromptRequest) -> Self {
        let state = match request {
            PromptRequest::Choose {
                title,
                options,
                reply,
            } => ModalState::Choose {
                title,
                options,
                selected: 0,
                reply: Some(reply),
            },
            PromptRequest::ChooseMany {
                title,
                options,
                chosen,
                help,
                reply,
            } => ModalState::ChooseMany {
                title,
                options,
                selected: 0,
                chosen: chosen.into_iter().collect(),
                help,
                reply: Some(reply),
            },
            PromptRequest::Confirm {
                prompt,
                default_yes,
                reply,
            } => ModalState::Confirm {
                prompt,
                selected_yes: default_yes,
                reply: Some(reply),
            },
            PromptRequest::Pick { pick, reply } => {
                let filtered: Vec<usize> = (0..pick.items.len()).collect();
                let selected = pick.start.min(filtered.len().saturating_sub(1));
                ModalState::Pick {
                    pick,
                    filter: String::new(),
                    filtered,
                    selected,
                    reply: Some(reply),
                }
            }
            PromptRequest::Secret {
                prompt,
                help,
                reply,
            } => ModalState::Text {
                prompt,
                help,
                value: String::new(),
                masked: true,
                reply: Some(reply),
            },
            PromptRequest::EditText {
                prompt,
                initial,
                reply,
            } => ModalState::Text {
                prompt,
                help: "Enter: confirm · Esc: cancel".into(),
                value: initial,
                masked: false,
                reply: Some(reply),
            },
            PromptRequest::Answer { prompt, reply } => ModalState::Text {
                prompt,
                help: "Enter: confirm · Esc: cancel".into(),
                value: String::new(),
                masked: false,
                reply: Some(reply),
            },
            PromptRequest::Diff {
                title,
                lines,
                reply,
            } => ModalState::Diff {
                title,
                lines,
                scroll: 0,
                last_page_h: 20,
                reply: Some(reply),
            },
        };
        Self {
            circuit,
            state,
            last_list_area: Rect::default(),
        }
    }

    /// Choice menus, confirmations, and short text answers render inline in the input box;
    /// large filterable pickers and diff viewers open as dedicated floating windows.
    pub fn is_inline(&self) -> bool {
        matches!(
            self.state,
            ModalState::Choose { .. }
                | ModalState::ChooseMany { .. }
                | ModalState::Confirm { .. }
                | ModalState::Text { .. }
        )
    }

    pub fn is_diff(&self) -> bool {
        matches!(self.state, ModalState::Diff { .. })
    }

    /// Inner selectable text area of an open `Diff` modal (excluding border and scrollbar).
    pub fn diff_inner_rect(&self) -> Option<Rect> {
        if !self.is_diff() {
            return None;
        }
        let area = self.last_list_area;
        if area.width <= 3 || area.height <= 2 {
            return None;
        }
        Some(Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(3),
            area.height.saturating_sub(2),
        ))
    }

    pub fn contains_list_point(&self, col: u16, row: u16) -> bool {
        let a = self.last_list_area;
        a.width > 0 && a.height > 0 && col >= a.x && col < a.x + a.width && row >= a.y && row < a.y + a.height
    }

    /// Desired total height (including borders) when rendered inline in the bottom input row.
    pub fn desired_height(&self, total_height: u16) -> u16 {
        let max_h = ((total_height as usize * 45) / 100).max(7) as u16;
        let needed = match &self.state {
            ModalState::Choose { title, options, .. } => {
                let title_h = (title.lines().count() as u16).clamp(1, 2);
                2 + title_h + (options.len() as u16).clamp(1, 10)
            }
            ModalState::ChooseMany { title, options, .. } => {
                let title_h = (title.lines().count() as u16).clamp(1, 2);
                2 + title_h + (options.len() as u16).clamp(1, 10)
            }
            ModalState::Confirm { prompt, .. } => {
                let prompt_h = (prompt.lines().count() as u16).clamp(1, 3);
                2 + prompt_h + 2
            }
            ModalState::Text { prompt, .. } => {
                let prompt_h = (prompt.lines().count() as u16).clamp(1, 2);
                2 + prompt_h + 2
            }
            ModalState::Pick { .. } | ModalState::Diff { .. } => 5,
        };
        needed.min(max_h).max(5)
    }

    pub fn cancel(mut self) {
        self.send_none();
    }

    fn send_none(&mut self) {
        match &mut self.state {
            ModalState::Choose { reply, .. } | ModalState::Pick { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::ChooseMany { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::Confirm { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::Text { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::Diff { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> ModalOutcome {
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('c'))
        {
            self.send_none();
            return ModalOutcome::Finished;
        }
        match &mut self.state {
            ModalState::Choose {
                options,
                selected,
                reply,
                ..
            } => match (key.code, key.modifiers) {
                (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                    *selected = selected.saturating_sub(1);
                }
                (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                    if *selected + 1 < options.len() {
                        *selected += 1;
                    }
                }
                (KeyCode::Char(c), KeyModifiers::NONE) if ('1'..='9').contains(&c) => {
                    let idx = (c as usize) - ('1' as usize);
                    if idx < options.len() {
                        if let Some(tx) = reply.take() {
                            let _ = tx.send(Some(idx));
                        }
                        return ModalOutcome::Finished;
                    }
                }
                (KeyCode::Enter, _) => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send((!options.is_empty()).then_some(*selected));
                    }
                    return ModalOutcome::Finished;
                }
                _ => {}
            },
            ModalState::ChooseMany {
                options,
                selected,
                chosen,
                reply,
                ..
            } => match (key.code, key.modifiers) {
                (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                    *selected = selected.saturating_sub(1);
                }
                (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                    if *selected + 1 < options.len() {
                        *selected += 1;
                    }
                }
                (KeyCode::Char(' '), _) => {
                    if !chosen.remove(selected) {
                        chosen.insert(*selected);
                    }
                }
                (KeyCode::Enter, _) => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(chosen.iter().copied().collect()));
                    }
                    return ModalOutcome::Finished;
                }
                _ => {}
            },
            ModalState::Confirm {
                selected_yes,
                reply,
                ..
            } => match (key.code, key.modifiers) {
                (KeyCode::Char('y') | KeyCode::Char('Y'), _) => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(true));
                    }
                    return ModalOutcome::Finished;
                }
                (KeyCode::Char('n') | KeyCode::Char('N'), _) => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(false));
                    }
                    return ModalOutcome::Finished;
                }
                (
                    KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Tab
                    | KeyCode::Char('h')
                    | KeyCode::Char('l'),
                    _,
                ) => {
                    *selected_yes = !*selected_yes;
                }
                (KeyCode::Enter, _) => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(*selected_yes));
                    }
                    return ModalOutcome::Finished;
                }
                _ => {}
            },
            ModalState::Pick {
                pick,
                filter,
                filtered,
                selected,
                reply,
            } => match (key.code, key.modifiers) {
                (KeyCode::Up, _) | (KeyCode::Char('p'), KeyModifiers::CONTROL) => {
                    *selected = selected.saturating_sub(1);
                }
                (KeyCode::Down, _) | (KeyCode::Char('n'), KeyModifiers::CONTROL) => {
                    if *selected + 1 < filtered.len() {
                        *selected += 1;
                    }
                }
                (KeyCode::Enter, _) => {
                    let answer = filtered.get(*selected).copied();
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(answer);
                    }
                    return ModalOutcome::Finished;
                }
                (KeyCode::Backspace, _) => {
                    filter.pop();
                    refilter_pick(pick, filter, filtered, selected);
                }
                (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                    filter.clear();
                    refilter_pick(pick, filter, filtered, selected);
                }
                (KeyCode::Char(c), m)
                    if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
                {
                    filter.push(c);
                    refilter_pick(pick, filter, filtered, selected);
                }
                _ => {}
            },
            ModalState::Text { value, reply, .. } => match (key.code, key.modifiers) {
                (KeyCode::Enter, _) => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(value.clone()));
                    }
                    return ModalOutcome::Finished;
                }
                (KeyCode::Backspace, _) => {
                    value.pop();
                }
                (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                    value.clear();
                }
                (KeyCode::Char(c), m)
                    if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
                {
                    value.push(c);
                }
                _ => {}
            },
            ModalState::Diff {
                lines,
                scroll,
                last_page_h,
                reply,
                ..
            } => {
                let page = (*last_page_h).saturating_sub(2).max(5);
                let max_scroll = lines.len().saturating_sub(*last_page_h);
                match (key.code, key.modifiers) {
                    (KeyCode::Char('q'), KeyModifiers::NONE)
                    | (KeyCode::Enter, KeyModifiers::NONE) => {
                        if let Some(tx) = reply.take() {
                            let _ = tx.send(Some(()));
                        }
                        return ModalOutcome::Finished;
                    }
                    (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                        *scroll = scroll.saturating_sub(1);
                    }
                    (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                        *scroll = (*scroll + 1).min(max_scroll);
                    }
                    (KeyCode::PageUp, _) | (KeyCode::Char('b'), KeyModifiers::NONE) => {
                        *scroll = scroll.saturating_sub(page);
                    }
                    (KeyCode::PageDown, _) | (KeyCode::Char(' '), KeyModifiers::NONE) => {
                        *scroll = (*scroll + page).min(max_scroll);
                    }
                    (KeyCode::Home, _) | (KeyCode::Char('g'), KeyModifiers::NONE) => {
                        *scroll = 0;
                    }
                    (KeyCode::End, _) | (KeyCode::Char('G'), _) => {
                        *scroll = max_scroll;
                    }
                    _ => {}
                }
            }
        }
        ModalOutcome::Continue
    }

    /// Scrolls the modal when applicable (diff window, pick overlay). Returns `true` if consumed.
    pub fn handle_scroll(&mut self, delta: isize) -> bool {
        match &mut self.state {
            ModalState::Diff {
                lines,
                scroll,
                last_page_h,
                ..
            } => {
                let max_scroll = lines.len().saturating_sub(*last_page_h);
                if delta < 0 {
                    *scroll = scroll.saturating_sub(delta.unsigned_abs());
                } else {
                    *scroll = (*scroll + delta as usize).min(max_scroll);
                }
                true
            }
            ModalState::Pick {
                filtered, selected, ..
            } => {
                if delta < 0 {
                    *selected = selected.saturating_sub(1);
                } else if *selected + 1 < filtered.len() {
                    *selected += 1;
                }
                true
            }
            _ => false,
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        let cleaned = text.replace(['\r', '\n'], " ");
        match &mut self.state {
            ModalState::Text { value, .. } => value.push_str(&cleaned),
            ModalState::Pick {
                pick,
                filter,
                filtered,
                selected,
                ..
            } => {
                filter.push_str(&cleaned);
                refilter_pick(pick, filter, filtered, selected);
            }
            _ => {}
        }
    }

    pub fn handle_click(&mut self, col: u16, row: u16) -> ModalOutcome {
        let area = self.last_list_area;
        if col < area.x || col >= area.x + area.width || row < area.y || row >= area.y + area.height
        {
            return ModalOutcome::Continue;
        }
        let rel_row = (row - area.y) as usize;
        match &mut self.state {
            ModalState::Choose {
                options,
                selected,
                reply,
                ..
            } => {
                let page_h = area.height as usize;
                let offset = selected.saturating_sub(page_h.saturating_sub(1));
                let idx = offset + rel_row;
                if idx < options.len() {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(idx));
                    }
                    return ModalOutcome::Finished;
                }
            }
            ModalState::ChooseMany {
                options,
                selected,
                chosen,
                ..
            } => {
                let page_h = area.height as usize;
                let offset = selected.saturating_sub(page_h.saturating_sub(1));
                let idx = offset + rel_row;
                if idx < options.len() {
                    *selected = idx;
                    if !chosen.remove(&idx) {
                        chosen.insert(idx);
                    }
                }
            }
            ModalState::Confirm { reply, .. } => {
                let mid = area.x + area.width / 2;
                let yes = col < mid;
                if let Some(tx) = reply.take() {
                    let _ = tx.send(Some(yes));
                }
                return ModalOutcome::Finished;
            }
            ModalState::Pick {
                filtered,
                selected,
                reply,
                ..
            } => {
                let page_h = area.height as usize;
                let offset = selected.saturating_sub(page_h.saturating_sub(1));
                let idx = offset + rel_row;
                if let Some(&orig) = filtered.get(idx) {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(orig));
                    }
                    return ModalOutcome::Finished;
                }
            }
            ModalState::Text { .. } | ModalState::Diff { .. } => {}
        }
        ModalOutcome::Continue
    }

    /// Renders inline prompts (`Choose`, `ChooseMany`, `Confirm`, `Text`) inside the bottom input area.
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
        let highlight = RatStyle::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);

        let footer_text = match &self.state {
            ModalState::Choose { .. } => " 1-9: pick · ↑/↓: move · Enter: select · Esc: cancel ",
            ModalState::ChooseMany { help, .. } => {
                if help.is_empty() {
                    " Space: toggle · ↑/↓: move · Enter: confirm · Esc: cancel "
                } else {
                    help.as_str()
                }
            }
            ModalState::Confirm { .. } => " y/n or ←/→ · Enter: confirm · Esc: cancel ",
            ModalState::Text { help, .. } => {
                if help.is_empty() {
                    " Enter: confirm · Esc: cancel "
                } else {
                    help.as_str()
                }
            }
            ModalState::Pick { .. } | ModalState::Diff { .. } => "",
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

        match &self.state {
            ModalState::Choose {
                title,
                options,
                selected,
                ..
            } => {
                let title_h = (title.lines().count() as u16).clamp(1, 2);
                let chunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(title_h), Constraint::Min(1)])
                    .split(inner);
                frame.render_widget(
                    Paragraph::new(title.as_str())
                        .style(accent)
                        .wrap(Wrap { trim: false }),
                    chunks[0],
                );
                self.last_list_area = chunks[1];
                let page_h = chunks[1].height as usize;
                let offset = selected.saturating_sub(page_h.saturating_sub(1));
                let lines: Vec<RatLine> = options
                    .iter()
                    .enumerate()
                    .skip(offset)
                    .take(page_h)
                    .map(|(i, opt)| {
                        let prefix = if i < 9 {
                            format!("[{}] ", i + 1)
                        } else {
                            "    ".to_string()
                        };
                        let marker = if i == *selected { "▸ " } else { "  " };
                        let style = if i == *selected {
                            highlight
                        } else {
                            RatStyle::default()
                        };
                        RatLine::from(RatSpan::styled(format!("{marker}{prefix}{opt}"), style))
                    })
                    .collect();
                frame.render_widget(Paragraph::new(lines), chunks[1]);
                if options.len() > page_h && page_h > 0 {
                    let mut sb = ScrollbarState::new(options.len().saturating_sub(page_h))
                        .position(offset);
                    frame.render_stateful_widget(
                        Scrollbar::new(ScrollbarOrientation::VerticalRight)
                            .begin_symbol(None)
                            .end_symbol(None)
                            .track_symbol(None),
                        chunks[1],
                        &mut sb,
                    );
                }
            }
            ModalState::ChooseMany {
                title,
                options,
                selected,
                chosen,
                ..
            } => {
                let title_h = (title.lines().count() as u16).clamp(1, 2);
                let chunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(title_h), Constraint::Min(1)])
                    .split(inner);
                frame.render_widget(
                    Paragraph::new(title.as_str())
                        .style(accent)
                        .wrap(Wrap { trim: false }),
                    chunks[0],
                );
                self.last_list_area = chunks[1];
                let page_h = chunks[1].height as usize;
                let offset = selected.saturating_sub(page_h.saturating_sub(1));
                let lines: Vec<RatLine> = options
                    .iter()
                    .enumerate()
                    .skip(offset)
                    .take(page_h)
                    .map(|(i, opt)| {
                        let box_s = if chosen.contains(&i) { "[x]" } else { "[ ]" };
                        let marker = if i == *selected { "▸" } else { " " };
                        let style = if i == *selected {
                            highlight
                        } else {
                            RatStyle::default()
                        };
                        RatLine::from(RatSpan::styled(format!("{marker} {box_s} {opt}"), style))
                    })
                    .collect();
                frame.render_widget(Paragraph::new(lines), chunks[1]);
            }
            ModalState::Confirm {
                prompt,
                selected_yes,
                ..
            } => {
                let chunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(1)])
                    .split(inner);
                frame.render_widget(
                    Paragraph::new(prompt.as_str())
                        .style(accent)
                        .wrap(Wrap { trim: false }),
                    chunks[0],
                );
                self.last_list_area = chunks[1];
                let yes_style = if *selected_yes {
                    highlight
                } else {
                    RatStyle::default()
                };
                let no_style = if !*selected_yes {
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
            }
            ModalState::Text {
                prompt,
                value,
                masked,
                ..
            } => {
                let prompt_h = (prompt.lines().count() as u16).clamp(1, 2);
                let chunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(prompt_h), Constraint::Min(1)])
                    .split(inner);
                frame.render_widget(
                    Paragraph::new(prompt.as_str())
                        .style(accent)
                        .wrap(Wrap { trim: false }),
                    chunks[0],
                );
                self.last_list_area = chunks[1];
                let shown = if *masked {
                    "•".repeat(value.chars().count())
                } else {
                    value.clone()
                };
                let line = RatLine::from(vec![
                    RatSpan::styled("❯ ", accent),
                    RatSpan::raw(shown.clone()),
                ]);
                frame.render_widget(Paragraph::new(line), chunks[1]);
                if chunks[1].width > 2 && chunks[1].height > 0 {
                    let cur_x = (chunks[1].x + 2 + shown.width() as u16)
                        .min(chunks[1].x + chunks[1].width - 1);
                    frame.set_cursor_position(Position::new(cur_x, chunks[1].y));
                }
            }
            ModalState::Pick { .. } | ModalState::Diff { .. } => {}
        }
    }

    /// Renders floating window modals (`Pick`, `Diff`) centered over the terminal.
    pub fn render_overlay(&mut self, frame: &mut Frame, full: Rect, palette: &Palette, color: bool) {
        if let ModalState::Diff {
            title,
            lines,
            scroll,
            last_page_h,
            ..
        } = &mut self.state
        {
            let popup = centered_rect(full, 92, 84);
            let footer = " ↑/↓ j/k: scroll · PgUp/PgDn: page · g/G: top/bottom · q/Esc/Enter: close ";
            let (page_h, _) =
                render_diff_window(frame, popup, title, lines, scroll, footer, palette, color);
            *last_page_h = page_h;
            self.last_list_area = popup;
            return;
        }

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

        if let ModalState::Pick {
            pick,
            filter,
            filtered,
            selected,
            ..
        } = &self.state
        {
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
    }
}

/// Renders a clean, syntax-colored, scrollable unified diff inside `area`.
/// Returns `(visible_height, max_scroll)`.
#[allow(clippy::too_many_arguments)]
pub fn render_diff_window(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    lines: &[String],
    scroll: &mut usize,
    footer: &str,
    palette: &Palette,
    color: bool,
) -> (usize, usize) {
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
    let added_style = to_ratatui_style(Style::role(Role::Success), palette, color);
    let removed_style = to_ratatui_style(Style::role(Role::Error), palette, color);
    let header_style = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Warning)
        },
        palette,
        color,
    );
    let hunk_style = to_ratatui_style(Style::role(Role::ListMarker), palette, color);
    let code_bg = palette.color(Role::CodeBg);
    let bg_style = if color && code_bg != Color::Default {
        RatStyle::default().bg(super::style::to_ratatui_color(code_bg))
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
            .map(|raw| {
                let clean: String = raw
                    .chars()
                    .map(|c| if c.is_control() && c != '\t' { '\u{fffd}' } else { c })
                    .collect();
                let style = if clean.starts_with("+++")
                    || clean.starts_with("---")
                    || clean.starts_with("diff ")
                {
                    header_style
                } else if clean.starts_with('+') {
                    added_style
                } else if clean.starts_with('-') {
                    removed_style
                } else if clean.starts_with("@@") {
                    hunk_style
                } else {
                    RatStyle::default()
                };
                RatLine::from(RatSpan::styled(clean, style))
            })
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

fn refilter_pick(pick: &Pick, filter: &str, filtered: &mut Vec<usize>, selected: &mut usize) {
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

fn centered_rect(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let width = ((area.width as u32 * percent_x as u32) / 100)
        .clamp(36, area.width.saturating_sub(2).max(1) as u32) as u16;
    let height = ((area.height as u32 * percent_y as u32) / 100)
        .clamp(9, area.height.saturating_sub(2).max(1) as u32) as u16;
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::{ActiveModal, ModalOutcome};
    use crate::tui::event::{CircuitId, PromptRequest};
    use crate::utils::ui::Pick;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn choose_supports_numeric_shortcut_and_is_inline() {
        let (tx, rx) = sync_channel(1);
        let mut modal = ActiveModal::from_request(
            CircuitId::Build,
            PromptRequest::Choose {
                title: "Approve?".into(),
                options: vec!["Refuse".into(), "Allow".into()],
                reply: tx,
            },
        );
        assert!(modal.is_inline());
        assert_eq!(
            modal.handle_key(key(KeyCode::Char('2'))),
            ModalOutcome::Finished
        );
        assert_eq!(rx.recv().unwrap(), Some(1));
    }

    #[test]
    fn confirm_and_pick_filter_work() {
        let (tx, rx) = sync_channel(1);
        let mut confirm = ActiveModal::from_request(
            CircuitId::Design,
            PromptRequest::Confirm {
                prompt: "Continue?".into(),
                default_yes: false,
                reply: tx,
            },
        );
        assert!(confirm.is_inline());
        assert_eq!(
            confirm.handle_key(key(KeyCode::Char('y'))),
            ModalOutcome::Finished
        );
        assert_eq!(rx.recv().unwrap(), Some(true));

        let (tx, rx) = sync_channel(1);
        let pick = Pick {
            title: "Model".into(),
            items: vec!["gpt-4o".into(), "claude-sonnet".into()],
            names: vec!["gpt-4o".into(), "claude-sonnet".into()],
            ..Pick::default()
        };
        let mut modal =
            ActiveModal::from_request(CircuitId::Design, PromptRequest::Pick { pick, reply: tx });
        assert!(!modal.is_inline());
        for c in "son".chars() {
            assert_eq!(
                modal.handle_key(key(KeyCode::Char(c))),
                ModalOutcome::Continue
            );
        }
        assert_eq!(modal.handle_key(key(KeyCode::Enter)), ModalOutcome::Finished);
        assert_eq!(rx.recv().unwrap(), Some(1));
    }

    #[test]
    fn diff_modal_scrolls_and_closes_on_q() {
        let (tx, rx) = sync_channel(1);
        let lines: Vec<String> = (0..50).map(|i| format!("+line {i}")).collect();
        let mut modal = ActiveModal::from_request(
            CircuitId::Build,
            PromptRequest::Diff {
                title: "Diff".into(),
                lines,
                reply: tx,
            },
        );
        assert!(!modal.is_inline());
        assert!(modal.is_diff());
        assert_eq!(modal.handle_key(key(KeyCode::Char('j'))), ModalOutcome::Continue);
        assert!(modal.handle_scroll(3));
        assert_eq!(modal.handle_key(key(KeyCode::Char('q'))), ModalOutcome::Finished);
        assert_eq!(rx.recv().unwrap(), Some(()));
    }
}

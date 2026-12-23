//! Interactive dialogs answering `PromptRequest`:
//! - Inline prompts (`Choose`, `ChooseMany`, `Confirm`, `Text`) render inside the input box
//!   so the conversation and mascot stay unobstructed.
//! - Dedicated windows (`Pick`, `Diff`) render as centered overlays with filtering / scrolling.
use super::buffer::CopyLine;
use super::event::{CircuitId, PromptRequest};
use super::style::{ansi_to_lines, to_ratatui_style};
use crate::base::fuzzy_filter;
use crate::base::style::{Color, Palette, Role, Style};
use crate::domain::ui_port::Pick;
use crate::ui::render::WrapJoin;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    Wrap,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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
        copy_lines: Vec<CopyLine>,
        scroll: usize,
        last_page_h: usize,
        reply: Option<SyncSender<Option<()>>>,
    },
    Viewer {
        title: String,
        raw_lines: Vec<String>,
        wrapped_lines: Vec<String>,
        wrapped_copy: Vec<CopyLine>,
        wrapped_width: usize,
        scroll: usize,
        last_page_h: usize,
        reply: Option<SyncSender<Option<()>>>,
    },
}

pub struct ActiveModal {
    pub circuit: CircuitId,
    state: ModalState,
    last_list_area: Rect,
    /// Maps each rendered screen row inside `last_list_area` to its option index
    /// so clicking any wrapped continuation line still selects the right option.
    last_row_options: Vec<usize>,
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
            } => {
                let copy_lines = lines.iter().cloned().map(CopyLine::plain).collect();
                ModalState::Diff {
                    title,
                    lines,
                    copy_lines,
                    scroll: 0,
                    last_page_h: 20,
                    reply: Some(reply),
                }
            }
            PromptRequest::Viewer {
                title,
                lines,
                reply,
            } => {
                let wrapped_copy: Vec<CopyLine> = lines
                    .iter()
                    .map(|l| CopyLine::plain(strip_ansi(l)))
                    .collect();
                ModalState::Viewer {
                    title,
                    raw_lines: lines.clone(),
                    wrapped_lines: lines,
                    wrapped_copy,
                    wrapped_width: 0,
                    scroll: 0,
                    last_page_h: 20,
                    reply: Some(reply),
                }
            }
        };
        Self {
            circuit,
            state,
            last_list_area: Rect::default(),
            last_row_options: Vec::new(),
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
        matches!(
            self.state,
            ModalState::Diff { .. } | ModalState::Viewer { .. }
        )
    }

    pub fn diff_scroll(&self) -> Option<usize> {
        match &self.state {
            ModalState::Diff { scroll, .. } | ModalState::Viewer { scroll, .. } => Some(*scroll),
            _ => None,
        }
    }

    pub fn diff_copy_lines(&self) -> Option<&[CopyLine]> {
        match &self.state {
            ModalState::Diff { copy_lines, .. } => Some(copy_lines.as_slice()),
            ModalState::Viewer { wrapped_copy, .. } => Some(wrapped_copy.as_slice()),
            _ => None,
        }
    }

    /// Inner selectable text area of an open `Diff` or `Viewer` modal (excluding border,
    /// left text margin in `Viewer`, and scrollbar).
    pub fn diff_inner_rect(&self) -> Option<Rect> {
        let area = self.last_list_area;
        match &self.state {
            ModalState::Diff { .. } => {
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
            ModalState::Viewer { .. } => {
                // `render_text_window` prepends a 1-cell left margin inside the border.
                if area.width <= 4 || area.height <= 2 {
                    return None;
                }
                Some(Rect::new(
                    area.x + 2,
                    area.y + 1,
                    area.width.saturating_sub(4),
                    area.height.saturating_sub(2),
                ))
            }
            _ => None,
        }
    }

    pub fn contains_list_point(&self, col: u16, row: u16) -> bool {
        let a = self.last_list_area;
        a.width > 0
            && a.height > 0
            && col >= a.x
            && col < a.x + a.width
            && row >= a.y
            && row < a.y + a.height
    }

    /// Desired total height (including borders) when rendered inline in the bottom input row,
    /// accounting for word-wrapped titles and option labels at `area_width`.
    pub fn desired_height(&self, total_height: u16, area_width: u16) -> u16 {
        let screen_cap = total_height.saturating_sub(6).max(5) as usize;
        let max_h = ((total_height as usize * 60) / 100).max(6).min(screen_cap) as u16;
        let inner_w = area_width.saturating_sub(2).max(12) as usize;
        let opts_w = inner_w.saturating_sub(1).max(10);
        let needed = match &self.state {
            ModalState::Choose { title, options, .. } => {
                let title_h = wrapped_line_count(title, inner_w).clamp(1, 6) as u16;
                let opts_h: usize = options
                    .iter()
                    .enumerate()
                    .map(|(i, opt)| {
                        let prefix = choose_prefix(i, false);
                        wrap_option_text(&prefix, opt, opts_w).len()
                    })
                    .sum();
                2 + title_h + (opts_h.max(1) as u16)
            }
            ModalState::ChooseMany { title, options, .. } => {
                let title_h = wrapped_line_count(title, inner_w).clamp(1, 6) as u16;
                let opts_h: usize = options
                    .iter()
                    .map(|opt| wrap_option_text("  [ ] ", opt, opts_w).len())
                    .sum();
                2 + title_h + (opts_h.max(1) as u16)
            }
            ModalState::Confirm { prompt, .. } => {
                let prompt_h = wrapped_line_count(prompt, inner_w).clamp(1, 6) as u16;
                2 + prompt_h + 2
            }
            ModalState::Text { prompt, .. } => {
                let prompt_h = wrapped_line_count(prompt, inner_w).clamp(1, 6) as u16;
                2 + prompt_h + 2
            }
            ModalState::Pick { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => 5,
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
            ModalState::Diff { reply, .. } | ModalState::Viewer { reply, .. } => {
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
                (KeyCode::Char('w'), KeyModifiers::CONTROL)
                | (KeyCode::Char('h'), KeyModifiers::CONTROL) => {
                    pop_word(filter);
                    refilter_pick(pick, filter, filtered, selected);
                }
                (KeyCode::Backspace, m)
                    if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
                {
                    pop_word(filter);
                    refilter_pick(pick, filter, filtered, selected);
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
                (KeyCode::Char('w'), KeyModifiers::CONTROL)
                | (KeyCode::Char('h'), KeyModifiers::CONTROL) => {
                    pop_word(value);
                }
                (KeyCode::Backspace, m)
                    if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
                {
                    pop_word(value);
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
            }
            | ModalState::Viewer {
                wrapped_lines: lines,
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
                    (KeyCode::PageUp, _)
                    | (KeyCode::Char('b'), KeyModifiers::NONE)
                    | (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                        *scroll = scroll.saturating_sub(page);
                    }
                    (KeyCode::PageDown, _)
                    | (KeyCode::Char(' '), KeyModifiers::NONE)
                    | (KeyCode::Char('f'), KeyModifiers::NONE)
                    | (KeyCode::Char('d'), KeyModifiers::CONTROL) => {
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
            }
            | ModalState::Viewer {
                wrapped_lines: lines,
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
            ModalState::Choose {
                options, selected, ..
            }
            | ModalState::ChooseMany {
                options, selected, ..
            } => {
                if delta < 0 {
                    *selected = selected.saturating_sub(1);
                } else if *selected + 1 < options.len() {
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
                let idx = self
                    .last_row_options
                    .get(rel_row)
                    .copied()
                    .unwrap_or_else(|| {
                        let page_h = area.height as usize;
                        selected.saturating_sub(page_h.saturating_sub(1)) + rel_row
                    });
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
                let idx = self
                    .last_row_options
                    .get(rel_row)
                    .copied()
                    .unwrap_or_else(|| {
                        let page_h = area.height as usize;
                        selected.saturating_sub(page_h.saturating_sub(1)) + rel_row
                    });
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
            ModalState::Text { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => {}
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
                let title_h = wrapped_line_count(title, inner.width as usize).clamp(1, 6) as u16;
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
                let list_w = chunks[1].width.saturating_sub(1).max(10) as usize;

                let mut visual_rows: Vec<(usize, RatLine<'static>)> = Vec::new();
                let mut sel_start = 0usize;
                let mut sel_end = 0usize;
                for (i, opt) in options.iter().enumerate() {
                    let is_sel = i == *selected;
                    let prefix = choose_prefix(i, is_sel);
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
                let visible: Vec<RatLine<'static>> = visual_rows
                    .into_iter()
                    .skip(offset)
                    .take(page_h)
                    .map(|(opt_idx, line)| {
                        self.last_row_options.push(opt_idx);
                        line
                    })
                    .collect();
                frame.render_widget(Paragraph::new(visible), chunks[1]);
                if total_rows > page_h && page_h > 0 {
                    let mut sb =
                        ScrollbarState::new(total_rows.saturating_sub(page_h)).position(offset);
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
                let title_h = wrapped_line_count(title, inner.width as usize).clamp(1, 6) as u16;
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
                let list_w = chunks[1].width.saturating_sub(1).max(10) as usize;

                let mut visual_rows: Vec<(usize, RatLine<'static>)> = Vec::new();
                let mut sel_start = 0usize;
                let mut sel_end = 0usize;
                for (i, opt) in options.iter().enumerate() {
                    let is_sel = i == *selected;
                    let box_s = if chosen.contains(&i) { "[x]" } else { "[ ]" };
                    let marker = if is_sel { "▸" } else { " " };
                    let prefix = format!("{marker} {box_s} ");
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
                let visible: Vec<RatLine<'static>> = visual_rows
                    .into_iter()
                    .skip(offset)
                    .take(page_h)
                    .map(|(opt_idx, line)| {
                        self.last_row_options.push(opt_idx);
                        line
                    })
                    .collect();
                frame.render_widget(Paragraph::new(visible), chunks[1]);
                if total_rows > page_h && page_h > 0 {
                    let mut sb =
                        ScrollbarState::new(total_rows.saturating_sub(page_h)).position(offset);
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
                let prompt_h = wrapped_line_count(prompt, inner.width as usize).clamp(1, 6) as u16;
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
            ModalState::Pick { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => {}
        }
    }

    /// Renders floating window modals (`Pick`, `Diff`) centered over the terminal.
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
            let (page_h, _) =
                render_diff_window(frame, popup, title, lines, scroll, footer, palette, color);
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
                title,
                wrapped_lines,
                scroll,
                footer,
                palette,
                color,
            );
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
#[expect(
    clippy::too_many_arguments,
    reason = "rendering helper takes layout and style parameters directly"
)]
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
                    .map(|c| {
                        if c.is_control() && c != '\t' {
                            '\u{fffd}'
                        } else {
                            c
                        }
                    })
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

/// Renders a clean, scrollable text/data viewer window (used for `:help`, `:info`, `:stats`,
/// `:set`, `:auto`, `:agent show`, `:session show`).
#[expect(
    clippy::too_many_arguments,
    reason = "rendering helper takes layout and style parameters directly"
)]
fn render_text_window(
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

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ('@'..='~').contains(&ch) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn wrap_viewer_lines(raw_lines: &[String], max_width: usize) -> (Vec<String>, Vec<CopyLine>) {
    let max_w = max_width.max(8);
    let mut styled_out = Vec::with_capacity(raw_lines.len());
    let mut copy_out = Vec::with_capacity(raw_lines.len());
    for raw in raw_lines {
        let plain = strip_ansi(raw);
        if plain.width() <= max_w {
            styled_out.push(raw.clone());
            copy_out.push(CopyLine::plain(plain));
        } else {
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
    }
    (styled_out, copy_out)
}

fn pop_word(buf: &mut String) {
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

fn choose_prefix(index: usize, selected: bool) -> String {
    let marker = if selected { "▸ " } else { "  " };
    if index < 9 {
        format!("{marker}[{}] ", index + 1)
    } else {
        format!("{marker}    ")
    }
}

fn wrapped_line_count(text: &str, max_width: usize) -> usize {
    let w = max_width.max(1);
    let mut count = 0usize;
    for raw in text.split('\n') {
        count += wrap_words(raw, w).len();
    }
    count.max(1)
}

/// Word-wraps `text` into visual lines of at most `max_width` cells, prepending `prefix`
/// on the first visual line and indenting continuation lines to match `prefix`'s display width.
fn wrap_option_text(prefix: &str, text: &str, max_width: usize) -> Vec<String> {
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

fn scroll_offset_for_range(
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
    use crate::domain::ui_port::Pick;
    use crate::ui::tui::event::{CircuitId, PromptRequest};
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
        assert_eq!(
            modal.handle_key(key(KeyCode::Enter)),
            ModalOutcome::Finished
        );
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
        assert_eq!(
            modal.handle_key(key(KeyCode::Char('j'))),
            ModalOutcome::Continue
        );
        assert!(modal.handle_scroll(3));
        assert_eq!(
            modal.handle_key(key(KeyCode::Char('q'))),
            ModalOutcome::Finished
        );
        assert_eq!(rx.recv().unwrap(), Some(()));
    }

    #[test]
    fn choose_wraps_long_options_and_clicks_wrapped_continuation_lines() {
        use crate::base::style::Palette;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;

        let (tx, rx) = sync_channel(1);
        let mut modal = ActiveModal::from_request(
            CircuitId::Build,
            PromptRequest::Choose {
                title: "D-1 acceptance failed — what next?".into(),
                options: vec![
                    "Change the acceptance command (the code is fine, the command was wrong)"
                        .into(),
                    "Give guidance to the lead and try again".into(),
                ],
                reply: tx,
            },
        );
        let width = 44u16;
        let height = modal.desired_height(30, width);
        assert!(
            height >= 7,
            "expected expanded height for wrapped options, got {height}"
        );

        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        let palette = Palette::default();
        term.draw(|f| {
            modal.render_inline(f, Rect::new(0, 0, width, height), &palette, true);
        })
        .unwrap();

        let buf = term.backend().buffer();
        let rendered: String = (0..height)
            .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        // Full wrapped tail of option 1 must appear, never truncated!
        assert!(rendered.contains("command was"), "{rendered}");
        assert!(rendered.contains("wrong)"), "{rendered}");
        assert!(rendered.contains("again"), "{rendered}");

        // Clicking row 1 inside list area (continuation line of option 0) selects option 0.
        let list = modal.last_list_area;
        assert_eq!(modal.last_row_options[0], 0);
        assert_eq!(modal.last_row_options[1], 0);
        assert_eq!(
            modal.handle_click(list.x + 2, list.y + 1),
            ModalOutcome::Finished
        );
        assert_eq!(rx.recv().unwrap(), Some(0));
    }

    #[test]
    fn choose_desired_height_expands_dynamically_for_many_options() {
        let (tx, _rx) = sync_channel(1);
        let options: Vec<String> = (1..=20).map(|i| format!("Option number {i}")).collect();
        let modal = ActiveModal::from_request(
            CircuitId::Design,
            PromptRequest::Choose {
                title: "Pick one:".into(),
                options,
                reply: tx,
            },
        );
        // On a 45-row terminal (60% = 27), all 20 options + title + borders = 23 rows fit cleanly.
        assert_eq!(modal.desired_height(45, 60), 23);
        // On a smaller 20-row terminal, clamps cleanly to 60% = 12 rows.
        assert_eq!(modal.desired_height(20, 60), 12);
    }

    #[test]
    fn viewer_modal_renders_wraps_scrolls_and_closes_on_q() {
        use crate::base::style::Palette;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;

        let (tx, rx) = sync_channel(1);
        let lines = vec![
            "Header line".into(),
            "A very long informational line that should wrap cleanly inside the floating viewer window without clipping".into(),
            "Footer line".into(),
        ];
        let mut modal = ActiveModal::from_request(
            CircuitId::Design,
            PromptRequest::Viewer {
                title: "Info".into(),
                lines,
                reply: tx,
            },
        );
        assert!(!modal.is_inline());
        assert!(modal.is_diff());

        let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let palette = Palette::default();
        term.draw(|f| {
            modal.render_overlay(f, Rect::new(0, 0, 60, 16), &palette, true);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let rendered: String = (0..16)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Info"), "{rendered}");
        assert!(rendered.contains("without clipping"), "{rendered}");
        assert!(rendered.contains("Footer line"), "{rendered}");
        assert_eq!(
            modal.handle_key(key(KeyCode::Char('q'))),
            ModalOutcome::Finished
        );
        assert_eq!(rx.recv().unwrap(), Some(()));
    }
}

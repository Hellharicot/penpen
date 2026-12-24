use super::types::{ActiveModal, ModalOutcome, ModalState};
use super::wrap::{pop_word, refilter_pick};
use crate::domain::ui_port::Pick;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use std::collections::BTreeSet;
use std::sync::mpsc::SyncSender;

impl ActiveModal {
    fn handle_pick_key(
        key: KeyEvent,
        pick: &Pick,
        filter: &mut String,
        filtered: &mut Vec<usize>,
        selected: &mut usize,
        reply: &mut Option<SyncSender<Option<usize>>>,
    ) -> ModalOutcome {
        match (key.code, key.modifiers) {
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
        }
        ModalOutcome::Continue
    }

    fn handle_text_key(
        key: KeyEvent,
        value: &mut String,
        reply: &mut Option<SyncSender<Option<String>>>,
    ) -> ModalOutcome {
        match (key.code, key.modifiers) {
            (KeyCode::Enter, _) => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(Some(value.clone()));
                }
                return ModalOutcome::Finished;
            }
            (KeyCode::Char('w'), KeyModifiers::CONTROL)
            | (KeyCode::Char('h'), KeyModifiers::CONTROL) => pop_word(value),
            (KeyCode::Backspace, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                pop_word(value);
            }
            (KeyCode::Backspace, _) => {
                value.pop();
            }
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => value.clear(),
            (KeyCode::Char(c), m)
                if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
            {
                value.push(c);
            }
            _ => {}
        }
        ModalOutcome::Continue
    }

    fn handle_scroll_key(
        key: KeyEvent,
        lines_len: usize,
        scroll: &mut usize,
        last_page_h: usize,
        reply: &mut Option<SyncSender<Option<()>>>,
    ) -> ModalOutcome {
        let page = last_page_h.saturating_sub(2).max(5);
        let max_scroll = lines_len.saturating_sub(last_page_h);
        match (key.code, key.modifiers) {
            (KeyCode::Char('q'), KeyModifiers::NONE) | (KeyCode::Enter, KeyModifiers::NONE) => {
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
            (KeyCode::Home, _) | (KeyCode::Char('g'), KeyModifiers::NONE) => *scroll = 0,
            (KeyCode::End, _) | (KeyCode::Char('G'), _) => *scroll = max_scroll,
            _ => {}
        }
        ModalOutcome::Continue
    }

    fn handle_choose_key(
        key: KeyEvent,
        options_len: usize,
        selected: &mut usize,
        reply: &mut Option<SyncSender<Option<usize>>>,
    ) -> ModalOutcome {
        match (key.code, key.modifiers) {
            (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                *selected = selected.saturating_sub(1);
            }
            (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                if *selected + 1 < options_len {
                    *selected += 1;
                }
            }
            (KeyCode::Char(c), KeyModifiers::NONE) if ('1'..='9').contains(&c) => {
                let idx = (c as usize) - ('1' as usize);
                if idx < options_len {
                    return finish_choice(reply, idx);
                }
            }
            (KeyCode::Enter, _) => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send((options_len > 0).then_some(*selected));
                }
                return ModalOutcome::Finished;
            }
            _ => {}
        }
        ModalOutcome::Continue
    }

    fn handle_confirm_key(
        key: KeyEvent,
        selected_yes: &mut bool,
        reply: &mut Option<SyncSender<Option<bool>>>,
    ) -> ModalOutcome {
        match (key.code, key.modifiers) {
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
        }
        ModalOutcome::Continue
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
            } => return Self::handle_choose_key(key, options.len(), selected, reply),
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
            } => return Self::handle_confirm_key(key, selected_yes, reply),
            ModalState::Pick {
                pick,
                filter,
                filtered,
                selected,
                reply,
            } => return Self::handle_pick_key(key, pick, filter, filtered, selected, reply),
            ModalState::Text { value, reply, .. } => {
                return Self::handle_text_key(key, value, reply);
            }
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
            } => return Self::handle_scroll_key(key, lines.len(), scroll, *last_page_h, reply),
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
                    return finish_choice(reply, idx);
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
                toggle_option(idx, options.len(), selected, chosen);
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
                    return finish_choice(reply, orig);
                }
            }
            ModalState::Text { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => {}
        }
        ModalOutcome::Continue
    }
}

fn finish_choice(reply: &mut Option<SyncSender<Option<usize>>>, idx: usize) -> ModalOutcome {
    if let Some(tx) = reply.take() {
        let _ = tx.send(Some(idx));
    }
    ModalOutcome::Finished
}

fn toggle_option(
    idx: usize,
    options_len: usize,
    selected: &mut usize,
    chosen: &mut BTreeSet<usize>,
) {
    if idx >= options_len {
        return;
    }
    *selected = idx;
    if !chosen.remove(&idx) {
        chosen.insert(idx);
    }
}

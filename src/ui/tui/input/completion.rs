use super::types::{CompletionPopup, InputAction, InputBox};
use crate::domain::commands::catalog::COMMAND_SPECS;
use crate::domain::commands::completion::{CompletionCandidate, active_at_token};
use crate::domain::conversation::state_flags::StateFlags;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl InputBox {
    pub fn has_active_at_mention(&self) -> bool {
        if self.is_vi_command() {
            return false;
        }
        let Some(line) = self.lines.get(self.row) else {
            return false;
        };
        let byte_pos = self.byte_index(self.row, self.col);
        active_at_token(line, byte_pos).is_some()
    }

    pub(super) fn handle_completion_key(
        &mut self,
        key: KeyEvent,
        was_at_popup: bool,
    ) -> Option<InputAction> {
        self.completion.as_ref()?;
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                self.completion = None;
                Some(InputAction::None)
            }
            (KeyCode::Down, _) => {
                self.move_completion_selection(1);
                Some(InputAction::None)
            }
            (KeyCode::Tab, KeyModifiers::NONE) => {
                if was_at_popup && self.accept_at_completion(true) {
                    return Some(InputAction::LiveComplete);
                }
                if !was_at_popup {
                    self.move_completion_selection(1);
                }
                Some(InputAction::None)
            }
            (KeyCode::Up, _) | (KeyCode::BackTab, _) => {
                self.move_completion_selection(-1);
                Some(InputAction::None)
            }
            (KeyCode::Enter, KeyModifiers::NONE) => {
                if was_at_popup && self.accept_at_completion(false) {
                    return Some(InputAction::LiveComplete);
                }
                if !was_at_popup {
                    self.apply_selected_completion();
                }
                Some(InputAction::None)
            }
            _ => {
                self.completion = None;
                None
            }
        }
    }

    fn move_completion_selection(&mut self, delta: isize) {
        let Some(popup) = &mut self.completion else {
            return;
        };
        let len = popup.items.len();
        popup.selected = if delta >= 0 {
            (popup.selected + delta as usize) % len
        } else if popup.selected == 0 {
            len - 1
        } else {
            popup.selected - 1
        };
    }

    pub(super) fn request_completion(&self) -> InputAction {
        if self.completion_query().is_some() {
            InputAction::RequestCompletion
        } else {
            InputAction::None
        }
    }

    /// Returns `(line, cursor_byte_pos)` for the active line when completion can run
    /// (VI command bar, `:command` on the first line, `@file` mention, or inline path).
    pub fn completion_query(&self) -> Option<(&str, usize)> {
        if self.is_vi_command() {
            let byte_pos = Self::char_byte_index(&self.cmd_line, self.cmd_col);
            return Some((self.cmd_line.as_str(), byte_pos));
        }
        let line = self.lines.get(self.row)?;
        let byte_pos = self.byte_index(self.row, self.col);
        let before = &line[..byte_pos];
        if before.trim().is_empty() {
            return None;
        }
        Some((line.as_str(), byte_pos))
    }

    /// Fallback static completion (used by unit tests or when `Conversation` is busy).
    pub fn fallback_completions(
        &self,
        flags: StateFlags,
        complete_inline_path: &dyn Fn(&str, usize) -> Vec<CompletionCandidate>,
    ) -> Vec<CompletionCandidate> {
        let Some((line, pos)) = self.completion_query() else {
            return vec![];
        };
        if (self.is_vi_command() || self.row == 0) && line.trim_start().starts_with(':') {
            let prefix = line[..pos].trim_start();
            let start = line.len() - line.trim_start().len();
            let cmds: Vec<CompletionCandidate> = COMMAND_SPECS
                .iter()
                .filter(|cmd| cmd.is_valid(flags))
                .filter(|cmd| cmd.name.starts_with(prefix) || cmd.shortcut.starts_with(prefix))
                .map(|cmd| CompletionCandidate {
                    display: cmd.name.to_string(),
                    value: format!("{} ", cmd.name),
                    description: cmd.description.to_string(),
                    span_start: start,
                    span_end: pos,
                    append_whitespace: false,
                })
                .collect();
            if !cmds.is_empty() {
                return cmds;
            }
        }
        complete_inline_path(line, pos)
    }

    /// Populates the completion popup, or inserts immediately if only one candidate matches.
    pub fn set_completions(&mut self, items: Vec<CompletionCandidate>) {
        match items.len() {
            0 => self.completion = None,
            1 => {
                self.completion = None;
                self.apply_completion(&items[0]);
            }
            _ => {
                self.completion = Some(CompletionPopup { items, selected: 0 });
            }
        }
    }

    /// Populates the live `@` fuzzy popup without auto-inserting a single match while typing.
    pub fn set_completions_live(&mut self, items: Vec<CompletionCandidate>) {
        if items.is_empty() {
            self.completion = None;
        } else {
            self.completion = Some(CompletionPopup { items, selected: 0 });
        }
    }

    /// Accepts an `@file` completion from the live popup.
    /// On `Tab` (`allow_lcp = true`), extends to the longest common prefix when multiple
    /// candidates share a longer prefix and the user hasn't moved off index 0 (ZSH-style).
    /// Returns `true` when the popup should immediately refresh (partial prefix or directory).
    fn accept_at_completion(&mut self, allow_lcp: bool) -> bool {
        let Some(popup) = self.completion.take() else {
            return false;
        };
        if popup.items.is_empty() {
            return false;
        }
        if allow_lcp && popup.selected == 0 && popup.items.len() > 1 && self.row < self.lines.len()
        {
            let first = &popup.items[0];
            let line = &self.lines[self.row];
            let start = first.span_start.min(line.len());
            let end = first.span_end.min(line.len()).max(start);
            let current = &line[start..end];
            let lcp = longest_common_prefix(&popup.items);
            if lcp.len() > current.len() && lcp.to_lowercase().starts_with(&current.to_lowercase())
            {
                let partial = CompletionCandidate {
                    display: lcp.clone(),
                    value: lcp,
                    description: String::new(),
                    span_start: start,
                    span_end: end,
                    append_whitespace: false,
                };
                self.apply_completion(&partial);
                return self.has_active_at_mention();
            }
        }
        if let Some(cand) = popup.items.get(popup.selected) {
            let continue_funnel = !cand.append_whitespace;
            self.apply_completion(cand);
            return continue_funnel && self.has_active_at_mention();
        }
        false
    }

    fn apply_selected_completion(&mut self) {
        if let Some(popup) = self.completion.take()
            && let Some(cand) = popup.items.get(popup.selected)
        {
            self.apply_completion(cand);
        }
    }

    fn apply_completion(&mut self, cand: &CompletionCandidate) {
        if self.is_vi_command() {
            let start = cand.span_start.min(self.cmd_line.len());
            let end = cand.span_end.min(self.cmd_line.len()).max(start);
            let mut replacement = cand.value.clone();
            if cand.append_whitespace && !replacement.ends_with(' ') {
                replacement.push(' ');
            }
            let new_byte_col = start + replacement.len();
            self.cmd_line.replace_range(start..end, &replacement);
            self.cmd_col = self.cmd_line[..new_byte_col].chars().count();
            return;
        }
        if self.row >= self.lines.len() {
            return;
        }
        self.push_undo();
        let line = &mut self.lines[self.row];
        let start = cand.span_start.min(line.len());
        let end = cand.span_end.min(line.len()).max(start);
        let mut replacement = cand.value.clone();
        if cand.append_whitespace && !replacement.ends_with(' ') {
            replacement.push(' ');
        }
        let new_byte_col = start + replacement.len();
        line.replace_range(start..end, &replacement);
        self.col = line[..new_byte_col].chars().count();
    }
}

fn longest_common_prefix(items: &[CompletionCandidate]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.value.chars().collect();
    for item in &items[1..] {
        let mut common = 0;
        for (a, b) in prefix.iter().zip(item.value.chars()) {
            if *a == b {
                common += 1;
            } else {
                break;
            }
        }
        prefix.truncate(common);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

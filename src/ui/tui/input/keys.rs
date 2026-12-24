use super::history::{MAX_HISTORY, save_history_file};
use super::types::{EditStyle, InputAction, InputBox, ViMode};
use crate::domain::conversation::state_flags::StateFlags;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl InputBox {
    pub fn handle_key(&mut self, key: KeyEvent, flags: StateFlags) -> InputAction {
        let was_at_popup = self.completion.is_some() && self.has_active_at_mention();
        if let Some(action) = self.handle_completion_key(key, was_at_popup) {
            return action;
        }

        if self.is_vi_command() {
            return self.handle_vi_command(key);
        }

        // Ctrl+O opens the current input buffer in the user's external $EDITOR.
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('o') {
            return InputAction::OpenEditor;
        }

        // Ctrl+D on empty input quits; otherwise deletes under cursor.
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('d') {
            if self.is_empty() {
                return InputAction::Quit;
            }
            self.push_undo();
            self.delete_forward();
            return InputAction::None;
        }

        let action = match self.style {
            EditStyle::Emacs => self.handle_emacs(key, flags),
            EditStyle::Vi => match self.vi_mode {
                ViMode::Insert => self.handle_vi_insert(key, flags),
                ViMode::Normal => self.handle_vi_normal(key),
                ViMode::Command => self.handle_vi_command(key),
            },
        };
        // Trigger/update live `@file` fuzzy popup while typing or backspacing inside `@query`.
        if action == InputAction::None
            && (self.style == EditStyle::Emacs || self.vi_mode == ViMode::Insert)
        {
            let edited_text = (matches!(
                key.code,
                KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete
            ) && !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT))
                || (key.modifiers == KeyModifiers::CONTROL
                    && matches!(
                        key.code,
                        KeyCode::Char('w') | KeyCode::Char('h') | KeyCode::Backspace
                    ));
            if edited_text && self.has_active_at_mention() {
                return InputAction::LiveComplete;
            }
            if was_at_popup && !self.has_active_at_mention() {
                self.completion = None;
            }
        }
        action
    }

    fn handle_emacs(&mut self, key: KeyEvent, _flags: StateFlags) -> InputAction {
        match (key.code, key.modifiers) {
            (KeyCode::Enter, KeyModifiers::NONE) => return self.try_submit(),
            (KeyCode::Enter, m)
                if m.contains(KeyModifiers::SHIFT)
                    || m.contains(KeyModifiers::ALT)
                    || m.contains(KeyModifiers::CONTROL) =>
            {
                self.push_undo();
                self.insert_newline();
            }
            (KeyCode::Char('j'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.insert_newline();
            }
            (KeyCode::Tab, KeyModifiers::NONE) => return self.request_completion(),
            (KeyCode::Char('a'), KeyModifiers::CONTROL) | (KeyCode::Home, _) => self.col = 0,
            (KeyCode::Char('e'), KeyModifiers::CONTROL) | (KeyCode::End, _) => {
                self.col = self.line_len(self.row);
            }
            (KeyCode::Char('b'), KeyModifiers::CONTROL) | (KeyCode::Left, KeyModifiers::NONE) => {
                self.move_left();
            }
            (KeyCode::Char('f'), KeyModifiers::CONTROL) | (KeyCode::Right, KeyModifiers::NONE) => {
                self.move_right();
            }
            (KeyCode::Char('b'), KeyModifiers::ALT) => self.move_word_left(),
            (KeyCode::Char('f'), KeyModifiers::ALT) => self.move_word_right(),
            (KeyCode::Left, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.move_word_left();
            }
            (KeyCode::Right, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.move_word_right();
            }
            (KeyCode::Char('p'), KeyModifiers::CONTROL) => self.history_prev(),
            (KeyCode::Char('n'), KeyModifiers::CONTROL) => self.history_next(),
            (KeyCode::Up, KeyModifiers::NONE) => self.move_up_or_history(),
            (KeyCode::Down, KeyModifiers::NONE) => self.move_down_or_history(),
            (KeyCode::Char('k'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.kill_to_end();
            }
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.kill_to_start();
            }
            (KeyCode::Char('w'), KeyModifiers::CONTROL)
            | (KeyCode::Char('h'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.kill_word_back();
            }
            (KeyCode::Backspace, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.push_undo();
                self.kill_word_back();
            }
            (KeyCode::Backspace, _) => {
                self.push_undo();
                self.backspace();
            }
            (KeyCode::Delete, _) => {
                self.push_undo();
                self.delete_forward();
            }
            (KeyCode::Char(c), m)
                if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
            {
                self.push_undo();
                self.insert_char(c);
            }
            _ => {}
        }
        InputAction::None
    }

    fn handle_vi_insert(&mut self, key: KeyEvent, _flags: StateFlags) -> InputAction {
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                self.vi_mode = ViMode::Normal;
                if self.col > 0 {
                    self.col = self.col.saturating_sub(1);
                }
            }
            (KeyCode::Enter, KeyModifiers::NONE) => return self.try_submit(),
            (KeyCode::Enter, _) | (KeyCode::Char('j'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.insert_newline();
            }
            (KeyCode::Tab, KeyModifiers::NONE) => return self.request_completion(),
            (KeyCode::Char('w'), KeyModifiers::CONTROL)
            | (KeyCode::Char('h'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.kill_word_back();
            }
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                self.push_undo();
                self.kill_to_start();
            }
            (KeyCode::Left, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.move_word_left();
            }
            (KeyCode::Right, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.move_word_right();
            }
            (KeyCode::Left, KeyModifiers::NONE) => self.move_left(),
            (KeyCode::Right, KeyModifiers::NONE) => self.move_right(),
            (KeyCode::Up, KeyModifiers::NONE) => self.move_up_or_history(),
            (KeyCode::Down, KeyModifiers::NONE) => self.move_down_or_history(),
            (KeyCode::Home, _) => self.col = 0,
            (KeyCode::End, _) => self.col = self.line_len(self.row),
            (KeyCode::Backspace, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.push_undo();
                self.kill_word_back();
            }
            (KeyCode::Backspace, _) => {
                self.push_undo();
                self.backspace();
            }
            (KeyCode::Delete, _) => {
                self.push_undo();
                self.delete_forward();
            }
            (KeyCode::Char(c), m)
                if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
            {
                self.push_undo();
                self.insert_char(c);
            }
            _ => {}
        }
        InputAction::None
    }

    fn handle_vi_normal(&mut self, key: KeyEvent) -> InputAction {
        if self.pending_d {
            self.pending_d = false;
            if key.code == KeyCode::Char('d') && key.modifiers == KeyModifiers::NONE {
                self.delete_current_line();
                return InputAction::None;
            }
        }
        match (key.code, key.modifiers) {
            (KeyCode::Enter, KeyModifiers::NONE) => return self.try_submit(),
            (KeyCode::Char('i'), KeyModifiers::NONE) => self.vi_mode = ViMode::Insert,
            (KeyCode::Char('a'), KeyModifiers::NONE) => {
                self.col = (self.col + 1).min(self.line_len(self.row));
                self.vi_mode = ViMode::Insert;
            }
            (KeyCode::Char('I'), _) => {
                self.col = self.first_non_blank(self.row);
                self.vi_mode = ViMode::Insert;
            }
            (KeyCode::Char('A'), _) => {
                self.col = self.line_len(self.row);
                self.vi_mode = ViMode::Insert;
            }
            (KeyCode::Char('o'), KeyModifiers::NONE) => {
                self.push_undo();
                self.row += 1;
                self.lines.insert(self.row, String::new());
                self.col = 0;
                self.vi_mode = ViMode::Insert;
            }
            (KeyCode::Char('O'), _) => {
                self.push_undo();
                self.lines.insert(self.row, String::new());
                self.col = 0;
                self.vi_mode = ViMode::Insert;
            }
            (KeyCode::Char('h'), KeyModifiers::NONE) | (KeyCode::Left, KeyModifiers::NONE) => {
                self.col = self.col.saturating_sub(1);
            }
            (KeyCode::Char('l'), KeyModifiers::NONE) | (KeyCode::Right, KeyModifiers::NONE) => {
                let max = self.line_len(self.row).saturating_sub(1);
                self.col = (self.col + 1).min(max);
            }
            (KeyCode::Char('k'), KeyModifiers::NONE) | (KeyCode::Up, KeyModifiers::NONE) => {
                self.move_up_or_history();
                self.clamp_col_normal();
            }
            (KeyCode::Char('j'), KeyModifiers::NONE) | (KeyCode::Down, KeyModifiers::NONE) => {
                self.move_down_or_history();
                self.clamp_col_normal();
            }
            (KeyCode::Char('0'), KeyModifiers::NONE) | (KeyCode::Home, _) => self.col = 0,
            (KeyCode::Char('^'), _) => self.col = self.first_non_blank(self.row),
            (KeyCode::Char('$'), _) | (KeyCode::End, _) => {
                self.col = self.line_len(self.row).saturating_sub(1);
            }
            (KeyCode::Char('w'), KeyModifiers::NONE) => {
                self.move_word_right();
                self.clamp_col_normal();
            }
            (KeyCode::Right, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.move_word_right();
                self.clamp_col_normal();
            }
            (KeyCode::Char('b'), KeyModifiers::NONE) => self.move_word_left(),
            (KeyCode::Left, m)
                if m.contains(KeyModifiers::CONTROL) || m.contains(KeyModifiers::ALT) =>
            {
                self.move_word_left();
            }
            (KeyCode::Char('x'), KeyModifiers::NONE) | (KeyCode::Delete, _) => {
                self.push_undo();
                self.delete_forward();
                self.clamp_col_normal();
            }
            (KeyCode::Char('d'), KeyModifiers::NONE) => {
                self.pending_d = true;
            }
            (KeyCode::Char('D'), _) => {
                self.push_undo();
                self.kill_to_end();
                self.clamp_col_normal();
            }
            (KeyCode::Char('C'), _) => {
                self.push_undo();
                self.kill_to_end();
                self.vi_mode = ViMode::Insert;
            }
            (KeyCode::Char('u'), KeyModifiers::NONE) => self.pop_undo(),
            (KeyCode::Char(':'), m) if m == KeyModifiers::NONE || m == KeyModifiers::SHIFT => {
                self.cmd_line = ":".to_string();
                self.cmd_col = 1;
                self.completion = None;
                self.vi_mode = ViMode::Command;
            }
            _ => {}
        }
        InputAction::None
    }

    fn submit_vi_command(&mut self) -> InputAction {
        let cmd = self.cmd_line.trim().to_string();
        self.cmd_line.clear();
        self.cmd_col = 0;
        self.completion = None;
        self.vi_mode = ViMode::Normal;
        if cmd.len() <= 1 {
            return InputAction::None;
        }
        if self.history.last().map(String::as_str) != Some(cmd.as_str()) {
            self.history.push(cmd.clone());
            if self.history.len() > MAX_HISTORY {
                let excess = self.history.len() - MAX_HISTORY;
                self.history.drain(..excess);
            }
            if let Some(path) = &self.history_path {
                save_history_file(path, &self.history);
            }
        }
        InputAction::Submit(cmd)
    }

    fn cmd_delete_word_backward(&mut self) {
        if self.cmd_col <= 1 {
            return;
        }
        let chars: Vec<char> = self.cmd_line.chars().collect();
        let mut i = self.cmd_col;
        while i > 1 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 1 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        let start = Self::char_byte_index(&self.cmd_line, i);
        let end = Self::char_byte_index(&self.cmd_line, self.cmd_col);
        self.cmd_line.replace_range(start..end, "");
        self.cmd_col = i;
    }

    fn handle_vi_command(&mut self, key: KeyEvent) -> InputAction {
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                self.cancel_vi_command();
                InputAction::None
            }
            (KeyCode::Enter, KeyModifiers::NONE) => self.submit_vi_command(),
            (KeyCode::Tab, KeyModifiers::NONE) => InputAction::RequestCompletion,
            (KeyCode::Backspace, _) => {
                if self.cmd_col <= 1 {
                    self.cancel_vi_command();
                } else {
                    let start = Self::char_byte_index(&self.cmd_line, self.cmd_col - 1);
                    let end = Self::char_byte_index(&self.cmd_line, self.cmd_col);
                    self.cmd_line.replace_range(start..end, "");
                    self.cmd_col -= 1;
                }
                InputAction::None
            }
            (KeyCode::Delete, _) => {
                let len = self.cmd_line.chars().count();
                if self.cmd_col < len {
                    let start = Self::char_byte_index(&self.cmd_line, self.cmd_col);
                    let end = Self::char_byte_index(&self.cmd_line, self.cmd_col + 1);
                    self.cmd_line.replace_range(start..end, "");
                }
                InputAction::None
            }
            (KeyCode::Left, KeyModifiers::NONE) => {
                self.cmd_col = self.cmd_col.saturating_sub(1).max(1);
                InputAction::None
            }
            (KeyCode::Right, KeyModifiers::NONE) => {
                let len = self.cmd_line.chars().count();
                if self.cmd_col < len {
                    self.cmd_col += 1;
                }
                InputAction::None
            }
            (KeyCode::Home, _) | (KeyCode::Char('a'), KeyModifiers::CONTROL) => {
                self.cmd_col = 1;
                InputAction::None
            }
            (KeyCode::End, _) | (KeyCode::Char('e'), KeyModifiers::CONTROL) => {
                self.cmd_col = self.cmd_line.chars().count();
                InputAction::None
            }
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                let end = Self::char_byte_index(&self.cmd_line, self.cmd_col);
                if end > 1 {
                    self.cmd_line.replace_range(1..end, "");
                    self.cmd_col = 1;
                }
                InputAction::None
            }
            (KeyCode::Char('w'), KeyModifiers::CONTROL) => {
                self.cmd_delete_word_backward();
                InputAction::None
            }
            (KeyCode::Char(c), m)
                if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
            {
                let byte = Self::char_byte_index(&self.cmd_line, self.cmd_col);
                self.cmd_line.insert(byte, c);
                self.cmd_col += 1;
                InputAction::None
            }
            _ => InputAction::None,
        }
    }

    fn try_submit(&mut self) -> InputAction {
        let full = self.text();
        let trimmed = full.trim();
        // Keep `:::` multi-line block open until closing `:::`.
        if trimmed.starts_with(":::") && !trimmed[3..].ends_with(":::") {
            self.push_undo();
            self.insert_newline();
            return InputAction::None;
        }
        if trimmed.is_empty() {
            return InputAction::None;
        }
        if self.history.last().map(String::as_str) != Some(full.as_str()) {
            self.history.push(full.clone());
            if self.history.len() > MAX_HISTORY {
                let excess = self.history.len() - MAX_HISTORY;
                self.history.drain(..excess);
            }
            if let Some(path) = &self.history_path {
                save_history_file(path, &self.history);
            }
        }
        self.clear();
        InputAction::Submit(full)
    }
}

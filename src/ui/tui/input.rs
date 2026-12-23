//! Multi-line input box supporting Emacs and Vi (Normal/Insert) keybindings,
//! history navigation, bracketed paste, and `:command` completion.
use crate::domain::commands::catalog::COMMAND_SPECS;
use crate::domain::commands::completion::{CompletionCandidate, active_at_token};
use crate::domain::conversation::state_flags::StateFlags;

use crate::base::ensure_parent_exists;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

use std::fs;
use std::path::{Path, PathBuf};

const MAX_HISTORY: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditStyle {
    Emacs,
    Vi,
}

impl EditStyle {
    pub fn from_config(value: &str) -> Self {
        if value.eq_ignore_ascii_case("vi") {
            Self::Vi
        } else {
            Self::Emacs
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViMode {
    Insert,
    Normal,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAction {
    None,
    Submit(String),
    RequestCompletion,
    LiveComplete,
    OpenEditor,
    Quit,
}

#[derive(Debug, Clone)]
pub struct CompletionPopup {
    pub items: Vec<CompletionCandidate>,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualLine {
    /// Index of the logical line in `InputBox::lines`.
    pub logical_row: usize,
    /// Starting character index (0-based) within `lines[logical_row]`.
    pub char_start: usize,
    /// Exclusive ending character index within `lines[logical_row]`.
    pub char_end: usize,
    /// Display text for this visual line (tabs expanded to 4 spaces).
    pub text: String,
    /// Total display width in terminal cells.
    pub width: usize,
}

#[derive(Debug, Clone)]
pub struct InputBox {
    pub lines: Vec<String>,
    /// Cursor line index (0-based).
    pub row: usize,
    /// Cursor character index within `lines[row]` (0-based).
    pub col: usize,
    pub style: EditStyle,
    pub vi_mode: ViMode,
    /// Dedicated command-line buffer for VI:NOR `:` commands (preserves input draft).
    pub cmd_line: String,
    pub cmd_col: usize,
    pending_d: bool,
    history: Vec<String>,
    history_pos: Option<usize>,
    history_path: Option<PathBuf>,
    draft: Vec<String>,
    undo: Vec<(Vec<String>, usize, usize)>,
    pub completion: Option<CompletionPopup>,
    /// Last rendered text wrap width (in display cells); `0` falls back to logical lines.
    wrap_width: usize,
    /// Top visual row currently scrolled into view inside the input box.
    pub scroll_top: usize,
}

impl InputBox {
    pub fn new(style: EditStyle) -> Self {
        Self {
            lines: vec![String::new()],
            row: 0,
            col: 0,
            style,
            vi_mode: ViMode::Insert,
            cmd_line: String::new(),
            cmd_col: 0,
            pending_d: false,
            history: Vec::new(),
            history_pos: None,
            history_path: None,
            draft: Vec::new(),
            undo: Vec::new(),
            completion: None,
            wrap_width: 0,
            scroll_top: 0,
        }
    }

    /// Attaches a persistent history file and loads existing entries from disk.
    pub fn set_history_file(&mut self, path: PathBuf) {
        self.history = load_history_file(&path);
        self.history_pos = None;
        self.history_path = Some(path);
    }

    pub fn set_style(&mut self, style: EditStyle) {
        if self.style != style {
            self.style = style;
            self.vi_mode = ViMode::Insert;
            self.cmd_line.clear();
            self.cmd_col = 0;
            self.pending_d = false;
        }
    }

    pub fn is_vi_command(&self) -> bool {
        self.style == EditStyle::Vi && self.vi_mode == ViMode::Command
    }

    pub fn cancel_vi_command(&mut self) {
        if self.is_vi_command() {
            self.cmd_line.clear();
            self.cmd_col = 0;
            self.completion = None;
            self.vi_mode = ViMode::Normal;
        }
    }

    pub fn cmd_cursor_visual_col(&self) -> u16 {
        self.cmd_line
            .chars()
            .take(self.cmd_col)
            .map(char_display_width)
            .sum::<usize>() as u16
    }

    pub fn mode_badge(&self) -> &'static str {
        match (self.style, self.vi_mode) {
            (EditStyle::Emacs, _) => "EMACS",
            (EditStyle::Vi, ViMode::Insert) => "VI:INS",
            (EditStyle::Vi, ViMode::Normal) => "VI:NOR",
            (EditStyle::Vi, ViMode::Command) => "VI:CMD",
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn clear(&mut self) {
        self.lines = vec![String::new()];
        self.row = 0;
        self.col = 0;
        self.history_pos = None;
        self.completion = None;
        self.cmd_line.clear();
        self.cmd_col = 0;
        self.pending_d = false;
        self.scroll_top = 0;
        if self.style == EditStyle::Vi {
            self.vi_mode = ViMode::Insert;
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.completion = None;
        self.push_undo();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for ch in normalized.chars() {
            if ch == '\n' {
                self.insert_newline();
            } else if !ch.is_control() || ch == '\t' {
                self.insert_char(ch);
            }
        }
    }

    /// Updates the wrap width (in display cells) used for visual Up/Down navigation.
    pub fn set_wrap_width(&mut self, width: usize) {
        self.wrap_width = width;
    }

    /// Returns all logical lines soft-wrapped to `max_width` display cells.
    pub fn visual_lines(&self, max_width: usize) -> Vec<VisualLine> {
        let mut out = Vec::new();
        for (logical_row, line) in self.lines.iter().enumerate() {
            out.extend(wrap_logical_line(logical_row, line, max_width));
        }
        out
    }

    /// Maps the current cursor `(self.row, self.col)` into `(visual_row, visual_col)` within `vlines`.
    pub fn cursor_visual_pos(&self, vlines: &[VisualLine]) -> (usize, usize) {
        for (vi, vl) in vlines.iter().enumerate() {
            if vl.logical_row != self.row {
                continue;
            }
            let is_last_of_logical = vlines
                .get(vi + 1)
                .is_none_or(|next| next.logical_row != vl.logical_row);
            let in_range = if is_last_of_logical {
                self.col >= vl.char_start && self.col <= vl.char_end
            } else {
                self.col >= vl.char_start && self.col < vl.char_end
            };
            if in_range {
                let offset = self.col - vl.char_start;
                let vcol: usize = self.lines[self.row]
                    .chars()
                    .skip(vl.char_start)
                    .take(offset)
                    .map(char_display_width)
                    .sum();
                return (vi, vcol);
            }
        }
        (0, 0)
    }

    /// Number of visible rows desired inside the input box (clamped to 3..=8),
    /// accounting for soft-wrapped visual lines when `max_width > 0`.
    pub fn desired_inner_height_for(&self, max_width: usize) -> u16 {
        let count = if max_width == 0 {
            self.lines.len()
        } else {
            self.visual_lines(max_width).len()
        };
        (count as u16).clamp(3, 8)
    }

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

    pub fn handle_key(&mut self, key: KeyEvent, flags: StateFlags) -> InputAction {
        let was_at_popup = self.completion.is_some() && self.has_active_at_mention();
        if self.completion.is_some() {
            match (key.code, key.modifiers) {
                (KeyCode::Esc, _) => {
                    self.completion = None;
                    return InputAction::None;
                }
                (KeyCode::Down, _) => {
                    if let Some(popup) = &mut self.completion {
                        popup.selected = (popup.selected + 1) % popup.items.len();
                    }
                    return InputAction::None;
                }
                (KeyCode::Tab, KeyModifiers::NONE) => {
                    if was_at_popup {
                        if self.accept_at_completion(true) {
                            return InputAction::LiveComplete;
                        }
                    } else if let Some(popup) = &mut self.completion {
                        popup.selected = (popup.selected + 1) % popup.items.len();
                    }
                    return InputAction::None;
                }
                (KeyCode::Up, _) | (KeyCode::BackTab, _) => {
                    if let Some(popup) = &mut self.completion {
                        popup.selected = if popup.selected == 0 {
                            popup.items.len() - 1
                        } else {
                            popup.selected - 1
                        };
                    }
                    return InputAction::None;
                }
                (KeyCode::Enter, KeyModifiers::NONE) => {
                    if was_at_popup {
                        if self.accept_at_completion(false) {
                            return InputAction::LiveComplete;
                        }
                    } else {
                        self.apply_selected_completion();
                    }
                    return InputAction::None;
                }
                _ => {
                    self.completion = None;
                }
            }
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
                self.push_undo();
                if self.lines.len() > 1 {
                    self.lines.remove(self.row);
                    if self.row >= self.lines.len() {
                        self.row = self.lines.len() - 1;
                    }
                } else {
                    self.lines[0].clear();
                }
                self.clamp_col_normal();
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

    fn handle_vi_command(&mut self, key: KeyEvent) -> InputAction {
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                self.cancel_vi_command();
                InputAction::None
            }
            (KeyCode::Enter, KeyModifiers::NONE) => {
                let cmd = self.cmd_line.trim().to_string();
                self.cmd_line.clear();
                self.cmd_col = 0;
                self.completion = None;
                self.vi_mode = ViMode::Normal;
                if cmd.len() > 1 {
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
                } else {
                    InputAction::None
                }
            }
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
                if self.cmd_col > 1 {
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

    fn char_byte_index(s: &str, char_col: usize) -> usize {
        s.char_indices()
            .nth(char_col)
            .map_or(s.len(), |(idx, _)| idx)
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

    fn request_completion(&self) -> InputAction {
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

    fn push_undo(&mut self) {
        if self.undo.len() >= 64 {
            self.undo.remove(0);
        }
        self.undo.push((self.lines.clone(), self.row, self.col));
    }

    fn pop_undo(&mut self) {
        if let Some((lines, row, col)) = self.undo.pop() {
            self.lines = lines;
            self.row = row.min(self.lines.len().saturating_sub(1));
            self.col = col.min(self.line_len(self.row));
        }
    }

    fn line_len(&self, row: usize) -> usize {
        self.lines[row].chars().count()
    }

    fn byte_index(&self, row: usize, char_col: usize) -> usize {
        self.lines[row]
            .char_indices()
            .nth(char_col)
            .map_or(self.lines[row].len(), |(idx, _)| idx)
    }

    fn clamp_col_normal(&mut self) {
        let max = self.line_len(self.row).saturating_sub(1);
        self.col = self.col.min(max);
    }

    fn first_non_blank(&self, row: usize) -> usize {
        self.lines[row]
            .chars()
            .position(|c| !c.is_whitespace())
            .unwrap_or(0)
    }

    fn insert_char(&mut self, c: char) {
        let byte = self.byte_index(self.row, self.col);
        self.lines[self.row].insert(byte, c);
        self.col += 1;
    }

    fn insert_newline(&mut self) {
        let byte = self.byte_index(self.row, self.col);
        let tail = self.lines[self.row].split_off(byte);
        self.row += 1;
        self.lines.insert(self.row, tail);
        self.col = 0;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            let end = self.byte_index(self.row, self.col);
            let start = self.byte_index(self.row, self.col - 1);
            self.lines[self.row].replace_range(start..end, "");
            self.col -= 1;
        } else if self.row > 0 {
            let current = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.line_len(self.row);
            self.lines[self.row].push_str(&current);
        }
    }

    fn delete_forward(&mut self) {
        let len = self.line_len(self.row);
        if self.col < len {
            let start = self.byte_index(self.row, self.col);
            let end = self.byte_index(self.row, self.col + 1);
            self.lines[self.row].replace_range(start..end, "");
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
        }
    }

    fn kill_to_end(&mut self) {
        let byte = self.byte_index(self.row, self.col);
        self.lines[self.row].truncate(byte);
    }

    fn kill_to_start(&mut self) {
        let byte = self.byte_index(self.row, self.col);
        self.lines[self.row].replace_range(..byte, "");
        self.col = 0;
    }

    fn kill_word_back(&mut self) {
        if self.col == 0 {
            if self.row > 0 {
                self.backspace();
            }
            return;
        }
        let orig_row = self.row;
        let orig_col = self.col;
        self.move_word_left();
        if self.row == orig_row {
            let start = self.byte_index(self.row, self.col);
            let end = self.byte_index(self.row, orig_col);
            self.lines[self.row].replace_range(start..end, "");
        }
    }

    fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.line_len(self.row);
        }
    }

    fn move_right(&mut self) {
        if self.col < self.line_len(self.row) {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    fn move_word_left(&mut self) {
        if self.col == 0 && self.row > 0 {
            self.row -= 1;
            self.col = self.line_len(self.row);
            return;
        }
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        self.col = i;
    }

    fn move_word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col.min(chars.len());
        if i == chars.len() && self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
            return;
        }
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        self.col = i;
    }

    fn move_to_visual_line(&mut self, vlines: &[VisualLine], target_vi: usize, target_vcol: usize) {
        let target = &vlines[target_vi];
        let is_last_of_logical = vlines
            .get(target_vi + 1)
            .is_none_or(|next| next.logical_row != target.logical_row);
        let max_col = if is_last_of_logical {
            target.char_end
        } else {
            target.char_end.saturating_sub(1).max(target.char_start)
        };
        let mut acc_w = 0usize;
        let mut chosen = target.char_start;
        for (offset, ch) in self.lines[target.logical_row]
            .chars()
            .skip(target.char_start)
            .take(max_col.saturating_sub(target.char_start))
            .enumerate()
        {
            let cw = char_display_width(ch);
            if acc_w + cw > target_vcol {
                break;
            }
            acc_w += cw;
            chosen = target.char_start + offset + 1;
        }
        self.row = target.logical_row;
        self.col = chosen.min(max_col);
    }

    fn move_up_or_history(&mut self) {
        if self.wrap_width > 0 {
            let vlines = self.visual_lines(self.wrap_width);
            let (vi, vcol) = self.cursor_visual_pos(&vlines);
            if vi > 0 {
                self.move_to_visual_line(&vlines, vi - 1, vcol);
                return;
            }
            self.history_prev();
            return;
        }
        if self.row > 0 {
            self.row -= 1;
            self.col = self.col.min(self.line_len(self.row));
        } else {
            self.history_prev();
        }
    }

    fn move_down_or_history(&mut self) {
        if self.wrap_width > 0 {
            let vlines = self.visual_lines(self.wrap_width);
            let (vi, vcol) = self.cursor_visual_pos(&vlines);
            if vi + 1 < vlines.len() {
                self.move_to_visual_line(&vlines, vi + 1, vcol);
                return;
            }
            self.history_next();
            return;
        }
        if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = self.col.min(self.line_len(self.row));
        } else {
            self.history_next();
        }
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next_pos = match self.history_pos {
            None => {
                self.draft = self.lines.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_pos = Some(next_pos);
        self.load_text(&self.history[next_pos].clone());
    }

    fn history_next(&mut self) {
        let Some(pos) = self.history_pos else {
            return;
        };
        if pos + 1 < self.history.len() {
            let next_pos = pos + 1;
            self.history_pos = Some(next_pos);
            self.load_text(&self.history[next_pos].clone());
        } else {
            self.history_pos = None;
            let draft = std::mem::take(&mut self.draft);
            self.lines = if draft.is_empty() {
                vec![String::new()]
            } else {
                draft
            };
            self.row = self.lines.len() - 1;
            self.col = self.line_len(self.row);
        }
    }

    pub fn load_text(&mut self, text: &str) {
        self.lines = text.split('\n').map(str::to_string).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.row = self.lines.len() - 1;
        self.col = self.line_len(self.row);
    }
}

fn char_display_width(c: char) -> usize {
    if c == '\t' { 4 } else { c.width().unwrap_or(0) }
}

fn wrap_logical_line(logical_row: usize, line: &str, max_width: usize) -> Vec<VisualLine> {
    let max_w = max_width.max(1);
    let chars: Vec<(char, usize)> = line.chars().map(|c| (c, char_display_width(c))).collect();
    if chars.is_empty() {
        return vec![VisualLine {
            logical_row,
            char_start: 0,
            char_end: 0,
            text: String::new(),
            width: 0,
        }];
    }

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut i = start;
        let mut w = 0usize;
        let mut seen_non_ws = false;
        let mut last_break: Option<(usize, usize)> = None;
        let mut end = chars.len();
        let mut line_w = 0usize;

        while i < chars.len() {
            let (ch, cw) = chars[i];
            if w + cw > max_w {
                if i == start {
                    // Single wide character wider than max_w: emit it to guarantee progress.
                    end = start + 1;
                    line_w = cw;
                } else if !ch.is_whitespace()
                    && let Some((brk_idx, brk_w)) = last_break
                    && brk_idx > start
                {
                    end = brk_idx;
                    line_w = brk_w;
                } else {
                    end = i;
                    line_w = w;
                }
                break;
            }
            w += cw;
            if ch.is_whitespace() {
                if seen_non_ws {
                    last_break = Some((i + 1, w));
                }
            } else {
                seen_non_ws = true;
            }
            i += 1;
            if i == chars.len() {
                end = chars.len();
                line_w = w;
            }
        }

        let mut text = String::new();
        for &(ch, _) in &chars[start..end] {
            if ch == '\t' {
                text.push_str("    ");
            } else {
                text.push(ch);
            }
        }
        out.push(VisualLine {
            logical_row,
            char_start: start,
            char_end: end,
            text,
            width: line_w,
        });
        start = end;
    }
    out
}

fn load_history_file(path: &Path) -> Vec<String> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let decoded = serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| line.to_string());
        if !decoded.trim().is_empty() && items.last().map(String::as_str) != Some(decoded.as_str())
        {
            items.push(decoded);
        }
    }
    if items.len() > MAX_HISTORY {
        let excess = items.len() - MAX_HISTORY;
        items.drain(..excess);
    }
    items
}

fn save_history_file(path: &Path, items: &[String]) {
    if ensure_parent_exists(path).is_err() {
        return;
    }
    let mut out = String::new();
    for item in items {
        if let Ok(encoded) = serde_json::to_string(item) {
            out.push_str(&encoded);
            out.push('\n');
        }
    }
    let _ = fs::write(path, out);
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

#[cfg(test)]
mod tests {
    use super::{EditStyle, InputAction, InputBox, ViMode};
    use crate::domain::conversation::state_flags::StateFlags;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn emacs_editing_history_and_submit() {
        let mut input = InputBox::new(EditStyle::Emacs);
        for c in "hello world".chars() {
            input.handle_key(key(KeyCode::Char(c)), StateFlags::empty());
        }
        input.handle_key(ctrl('w'), StateFlags::empty());
        assert_eq!(input.text(), "hello ");
        let action = input.handle_key(key(KeyCode::Enter), StateFlags::empty());
        assert_eq!(action, InputAction::Submit("hello ".into()));
        assert!(input.is_empty());

        // History recall
        input.handle_key(key(KeyCode::Up), StateFlags::empty());
        assert_eq!(input.text(), "hello ");
        assert_eq!(
            input.handle_key(ctrl('d'), StateFlags::empty()),
            InputAction::None
        );
        input.clear();
        assert_eq!(
            input.handle_key(ctrl('d'), StateFlags::empty()),
            InputAction::Quit
        );
    }

    #[test]
    fn vi_normal_and_insert_modes() {
        let mut input = InputBox::new(EditStyle::Vi);
        assert_eq!(input.vi_mode, ViMode::Insert);
        for c in "abc def".chars() {
            input.handle_key(key(KeyCode::Char(c)), StateFlags::empty());
        }
        input.handle_key(key(KeyCode::Esc), StateFlags::empty());
        assert_eq!(input.vi_mode, ViMode::Normal);
        input.handle_key(key(KeyCode::Char('0')), StateFlags::empty());
        input.handle_key(key(KeyCode::Char('D')), StateFlags::empty());
        assert_eq!(input.text(), "");
        input.handle_key(key(KeyCode::Char('u')), StateFlags::empty());
        assert_eq!(input.text(), "abc def");
    }

    #[test]
    fn completes_colon_commands_and_arguments() {
        let mut input = InputBox::new(EditStyle::Emacs);
        for c in ":st".chars() {
            input.handle_key(key(KeyCode::Char(c)), StateFlags::empty());
        }
        assert_eq!(
            input.handle_key(key(KeyCode::Tab), StateFlags::empty()),
            InputAction::RequestCompletion
        );
        let items = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        input.set_completions(items);
        assert_eq!(input.text(), ":stats ");

        // Span-preserving argument replacement (e.g. `:set r` -> `:set reasoning `)
        input.load_text(":set r");
        input.set_completions(vec![super::CompletionCandidate {
            display: "reasoning".into(),
            value: "reasoning ".into(),
            description: "effort".into(),
            span_start: 5,
            span_end: 6,
            append_whitespace: false,
        }]);
        assert_eq!(input.text(), ":set reasoning ");
    }

    #[test]
    fn ctrl_o_requests_external_editor_in_all_modes() {
        for style in [EditStyle::Emacs, EditStyle::Vi] {
            let mut input = InputBox::new(style);
            assert_eq!(
                input.handle_key(ctrl('o'), StateFlags::empty()),
                InputAction::OpenEditor
            );
            if style == EditStyle::Vi {
                input.handle_key(key(KeyCode::Esc), StateFlags::empty());
                assert_eq!(input.vi_mode, ViMode::Normal);
                assert_eq!(
                    input.handle_key(ctrl('o'), StateFlags::empty()),
                    InputAction::OpenEditor
                );
            }
        }
    }

    #[test]
    fn persists_multiline_history_across_instances() {
        let path = std::env::temp_dir().join(format!(
            "penpen-tui-history-test-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let mut first = InputBox::new(EditStyle::Emacs);
        first.set_history_file(path.clone());
        first.paste("line one\nline two");
        assert_eq!(
            first.handle_key(key(KeyCode::Enter), StateFlags::empty()),
            InputAction::Submit("line one\nline two".into())
        );
        first.paste("second prompt");
        assert_eq!(
            first.handle_key(key(KeyCode::Enter), StateFlags::empty()),
            InputAction::Submit("second prompt".into())
        );

        let mut second = InputBox::new(EditStyle::Emacs);
        second.set_history_file(path.clone());
        second.handle_key(key(KeyCode::Up), StateFlags::empty());
        assert_eq!(second.text(), "second prompt");
        second.handle_key(key(KeyCode::Up), StateFlags::empty());
        assert_eq!(second.text(), "line one\nline two");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wraps_long_lines_at_words_and_hard_breaks_long_tokens() {
        let mut input = InputBox::new(EditStyle::Emacs);
        input.load_text("hello world again");
        let vlines = input.visual_lines(10);
        let texts: Vec<&str> = vlines.iter().map(|v| v.text.as_str()).collect();
        assert_eq!(texts, vec!["hello ", "world ", "again"]);
        assert_eq!(input.cursor_visual_pos(&vlines), (2, 5));

        // Cursor at boundary char_start of second wrapped segment displays at (1, 0).
        input.col = 6;
        assert_eq!(input.cursor_visual_pos(&vlines), (1, 0));

        // Long unbroken word falls back to character wrapping.
        input.load_text("abcdefghijklmno");
        let vlines = input.visual_lines(10);
        let texts: Vec<&str> = vlines.iter().map(|v| v.text.as_str()).collect();
        assert_eq!(texts, vec!["abcdefghij", "klmno"]);
        assert_eq!(input.cursor_visual_pos(&vlines), (1, 5));

        // Accented French text and wide emoji wrap by display cell width.
        input.load_text("écrire très longtemps");
        let vlines = input.visual_lines(12);
        let texts: Vec<&str> = vlines.iter().map(|v| v.text.as_str()).collect();
        assert_eq!(texts, vec!["écrire très ", "longtemps"]);
        assert_eq!(input.cursor_visual_pos(&vlines), (1, 9));
    }

    #[test]
    fn up_and_down_navigate_visual_lines_before_history() {
        let mut input = InputBox::new(EditStyle::Emacs);
        input.paste("older entry");
        assert_eq!(
            input.handle_key(key(KeyCode::Enter), StateFlags::empty()),
            InputAction::Submit("older entry".into())
        );

        input.set_wrap_width(10);
        input.load_text("hello world again");
        // Starts at end of visual line 2 ("again", col 17 -> vrow 2, vcol 5).
        let vlines = input.visual_lines(10);
        assert_eq!(input.cursor_visual_pos(&vlines), (2, 5));

        // Up moves to visual line 1 ("world "), not history.
        input.handle_key(key(KeyCode::Up), StateFlags::empty());
        assert_eq!(input.text(), "hello world again");
        let (vr, _) = input.cursor_visual_pos(&vlines);
        assert_eq!(vr, 1);

        // Up again moves to visual line 0 ("hello ").
        input.handle_key(key(KeyCode::Up), StateFlags::empty());
        assert_eq!(input.text(), "hello world again");
        let (vr, _) = input.cursor_visual_pos(&vlines);
        assert_eq!(vr, 0);

        // Down returns to visual line 1.
        input.handle_key(key(KeyCode::Down), StateFlags::empty());
        let (vr, _) = input.cursor_visual_pos(&vlines);
        assert_eq!(vr, 1);

        // Back to visual line 0, then one more Up recalls history.
        input.handle_key(key(KeyCode::Up), StateFlags::empty());
        input.handle_key(key(KeyCode::Up), StateFlags::empty());
        assert_eq!(input.text(), "older entry");
    }

    #[test]
    fn ctrl_backspace_and_ctrl_arrows_work_in_both_emacs_and_vi_insert() {
        for style in [EditStyle::Emacs, EditStyle::Vi] {
            let mut input = InputBox::new(style);
            input.load_text("one two three");
            // Ctrl+Left moves one word back ("three").
            input.handle_key(
                KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
                StateFlags::empty(),
            );
            assert_eq!(input.col, 8, "style={style:?}");
            // Ctrl+Left again moves to "two".
            input.handle_key(
                KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
                StateFlags::empty(),
            );
            assert_eq!(input.col, 4, "style={style:?}");
            // Ctrl+Right moves forward to "three".
            input.handle_key(
                KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
                StateFlags::empty(),
            );
            assert_eq!(input.col, 8, "style={style:?}");

            // Ctrl+Backspace deletes previous word ("two ").
            input.handle_key(
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
                StateFlags::empty(),
            );
            assert_eq!(input.text(), "one three", "style={style:?}");
            assert_eq!(input.col, 4, "style={style:?}");

            // Ctrl+H (what many terminals send for Ctrl+Backspace) also deletes previous word.
            input.handle_key(
                KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
                StateFlags::empty(),
            );
            assert_eq!(input.text(), "three", "style={style:?}");
        }
    }

    #[test]
    fn tab_triggers_inline_path_completion_on_any_line() {
        let mut input = InputBox::new(EditStyle::Vi);
        input.load_text("First line\nCheck src/mai");
        assert_eq!(
            input.handle_key(key(KeyCode::Tab), StateFlags::empty()),
            InputAction::RequestCompletion
        );
        let cands = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        assert_eq!(cands.len(), 1);
        input.set_completions(cands);
        assert_eq!(input.text(), "First line\nCheck src/main.rs ");
        assert_eq!(input.row, 1);
    }

    #[test]
    fn vi_normal_colon_runs_command_without_losing_draft() {
        let mut input = InputBox::new(EditStyle::Vi);
        input.load_text("my draft message");
        // Enter VI:NOR
        input.handle_key(key(KeyCode::Esc), StateFlags::empty());
        assert_eq!(input.vi_mode, ViMode::Normal);
        assert_eq!(input.mode_badge(), "VI:NOR");

        // Press `:` -> enters VI:CMD without modifying draft
        assert_eq!(
            input.handle_key(key(KeyCode::Char(':')), StateFlags::empty()),
            InputAction::None
        );
        assert_eq!(input.vi_mode, ViMode::Command);
        assert_eq!(input.mode_badge(), "VI:CMD");
        assert_eq!(input.cmd_line, ":");
        assert_eq!(input.text(), "my draft message");

        // Type `w my-session` and submit
        for ch in "w my-session".chars() {
            input.handle_key(key(KeyCode::Char(ch)), StateFlags::empty());
        }
        assert_eq!(input.cmd_line, ":w my-session");
        let action = input.handle_key(key(KeyCode::Enter), StateFlags::empty());
        assert_eq!(action, InputAction::Submit(":w my-session".to_string()));
        assert_eq!(input.vi_mode, ViMode::Normal);
        assert!(input.cmd_line.is_empty());
        // Draft is completely preserved!
        assert_eq!(input.text(), "my draft message");

        // Backspace past `:` cancels back to VI:NOR with draft preserved
        input.handle_key(key(KeyCode::Char(':')), StateFlags::empty());
        assert_eq!(input.vi_mode, ViMode::Command);
        input.handle_key(key(KeyCode::Backspace), StateFlags::empty());
        assert_eq!(input.vi_mode, ViMode::Normal);
        assert_eq!(input.text(), "my draft message");
    }

    #[test]
    fn typing_at_mention_triggers_live_fuzzy_completion() {
        let mut input = InputBox::new(EditStyle::Emacs);
        input.load_text("Explain ");
        let action = input.handle_key(key(KeyCode::Char('@')), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        assert!(input.has_active_at_mention());

        let action = input.handle_key(key(KeyCode::Char('m')), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        assert_eq!(input.text(), "Explain @m");

        // Live completion does not auto-replace a single match until Tab/Enter
        let cands = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        assert!(!cands.is_empty());
        input.set_completions_live(vec![cands[0].clone()]);
        assert!(input.completion.is_some());
        assert_eq!(input.text(), "Explain @m");
    }

    #[test]
    fn at_mention_tab_funnels_step_by_step_like_zsh() {
        let mut input = InputBox::new(EditStyle::Emacs);
        let refresh = |input: &mut InputBox| {
            let cands = input.fallback_completions(
                StateFlags::empty(),
                &crate::infra::commands::complete_inline_path,
            );
            input.set_completions_live(cands);
        };

        // Type `@as` -> only `assets/` matches
        for ch in "@as".chars() {
            let action = input.handle_key(key(KeyCode::Char(ch)), StateFlags::empty());
            assert_eq!(action, InputAction::LiveComplete);
            refresh(&mut input);
        }
        assert_eq!(input.text(), "@as");
        assert_eq!(input.completion.as_ref().unwrap().items.len(), 1);
        assert_eq!(
            input.completion.as_ref().unwrap().items[0].display,
            "assets/"
        );

        // Tab accepts `@assets/` without space and requests live refresh for children
        let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        assert_eq!(input.text(), "@assets/");
        refresh(&mut input);
        assert!(
            input
                .completion
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|c| c.display == "search/")
        );

        // Type `s` -> `search/` is #0 (dir before file `syntaxes.bin`)
        let action = input.handle_key(key(KeyCode::Char('s')), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        refresh(&mut input);
        assert_eq!(
            input.completion.as_ref().unwrap().items[0].display,
            "search/"
        );

        // Tab accepts `@assets/search/` and requests live refresh for children
        let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        assert_eq!(input.text(), "@assets/search/");
        refresh(&mut input);
        assert!(
            input
                .completion
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|c| c.display == "tavily.yaml")
        );

        // Type `t` -> `tavily.yaml`, Tab finishes with trailing space and closes popup
        let action = input.handle_key(key(KeyCode::Char('t')), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        refresh(&mut input);
        let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
        assert_eq!(action, InputAction::None);
        assert_eq!(input.text(), "@assets/search/tavily.yaml ");
        assert!(input.completion.is_none());
    }

    #[test]
    fn at_mention_tab_extends_longest_common_prefix_before_picking() {
        let mut input = InputBox::new(EditStyle::Emacs);
        for ch in "@Car".chars() {
            assert_eq!(
                input.handle_key(key(KeyCode::Char(ch)), StateFlags::empty()),
                InputAction::LiveComplete
            );
            let cands = input.fallback_completions(
                StateFlags::empty(),
                &crate::infra::commands::complete_inline_path,
            );
            input.set_completions_live(cands);
        }
        // `Cargo.lock` and `Cargo.toml` share `@Cargo.` -> first Tab extends to `@Cargo.`
        let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        assert_eq!(input.text(), "@Cargo.");
        let cands = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        input.set_completions_live(cands);

        // Typing `t` narrows to `Cargo.toml`, then Tab inserts `@Cargo.toml `
        assert_eq!(
            input.handle_key(key(KeyCode::Char('t')), StateFlags::empty()),
            InputAction::LiveComplete
        );
        let cands = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        input.set_completions_live(cands);
        assert_eq!(
            input.handle_key(key(KeyCode::Tab), StateFlags::empty()),
            InputAction::None
        );
        assert_eq!(input.text(), "@Cargo.toml ");
    }
}

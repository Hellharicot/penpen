use super::types::{EditStyle, InputBox, ViMode};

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

    pub(super) fn delete_current_line(&mut self) {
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
    }

    pub(super) fn char_byte_index(s: &str, char_col: usize) -> usize {
        s.char_indices()
            .nth(char_col)
            .map_or(s.len(), |(idx, _)| idx)
    }

    pub(super) fn push_undo(&mut self) {
        if self.undo.len() >= 64 {
            self.undo.remove(0);
        }
        self.undo.push((self.lines.clone(), self.row, self.col));
    }

    pub(super) fn pop_undo(&mut self) {
        if let Some((lines, row, col)) = self.undo.pop() {
            self.lines = lines;
            self.row = row.min(self.lines.len().saturating_sub(1));
            self.col = col.min(self.line_len(self.row));
        }
    }

    pub(super) fn line_len(&self, row: usize) -> usize {
        self.lines[row].chars().count()
    }

    pub(super) fn byte_index(&self, row: usize, char_col: usize) -> usize {
        self.lines[row]
            .char_indices()
            .nth(char_col)
            .map_or(self.lines[row].len(), |(idx, _)| idx)
    }

    pub(super) fn clamp_col_normal(&mut self) {
        let max = self.line_len(self.row).saturating_sub(1);
        self.col = self.col.min(max);
    }

    pub(super) fn first_non_blank(&self, row: usize) -> usize {
        self.lines[row]
            .chars()
            .position(|c| !c.is_whitespace())
            .unwrap_or(0)
    }

    pub(super) fn insert_char(&mut self, c: char) {
        let byte = self.byte_index(self.row, self.col);
        self.lines[self.row].insert(byte, c);
        self.col += 1;
    }

    pub(super) fn insert_newline(&mut self) {
        let byte = self.byte_index(self.row, self.col);
        let tail = self.lines[self.row].split_off(byte);
        self.row += 1;
        self.lines.insert(self.row, tail);
        self.col = 0;
    }

    pub(super) fn backspace(&mut self) {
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

    pub(super) fn delete_forward(&mut self) {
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

    pub(super) fn kill_to_end(&mut self) {
        let byte = self.byte_index(self.row, self.col);
        self.lines[self.row].truncate(byte);
    }

    pub(super) fn kill_to_start(&mut self) {
        let byte = self.byte_index(self.row, self.col);
        self.lines[self.row].replace_range(..byte, "");
        self.col = 0;
    }

    pub(super) fn kill_word_back(&mut self) {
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

    pub(super) fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.line_len(self.row);
        }
    }

    pub(super) fn move_right(&mut self) {
        if self.col < self.line_len(self.row) {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    pub(super) fn move_word_left(&mut self) {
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

    pub(super) fn move_word_right(&mut self) {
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

    pub(super) fn move_up_or_history(&mut self) {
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

    pub(super) fn move_down_or_history(&mut self) {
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

    pub fn load_text(&mut self, text: &str) {
        self.lines = text.split('\n').map(str::to_string).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.row = self.lines.len() - 1;
        self.col = self.line_len(self.row);
    }
}

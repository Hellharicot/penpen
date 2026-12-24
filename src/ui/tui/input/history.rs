use super::types::InputBox;
use crate::base::ensure_parent_exists;

use std::fs;
use std::path::{Path, PathBuf};

pub(super) const MAX_HISTORY: usize = 500;

impl InputBox {
    /// Attaches a persistent history file and loads existing entries from disk.
    pub fn set_history_file(&mut self, path: PathBuf) {
        self.history = load_history_file(&path);
        self.history_pos = None;
        self.history_path = Some(path);
    }

    pub(super) fn history_prev(&mut self) {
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

    pub(super) fn history_next(&mut self) {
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

pub(super) fn save_history_file(path: &Path, items: &[String]) {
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

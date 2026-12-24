use crate::domain::commands::completion::CompletionCandidate;

use std::path::PathBuf;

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
    pub(super) pending_d: bool,
    pub(super) history: Vec<String>,
    pub(super) history_pos: Option<usize>,
    pub(super) history_path: Option<PathBuf>,
    pub(super) draft: Vec<String>,
    pub(super) undo: Vec<(Vec<String>, usize, usize)>,
    pub completion: Option<CompletionPopup>,
    /// Last rendered text wrap width (in display cells); `0` falls back to logical lines.
    pub(super) wrap_width: usize,
    /// Top visual row currently scrolled into view inside the input box.
    pub scroll_top: usize,
}

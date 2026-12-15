//! The questions PenPen asks most: through the UI, which decides how to ask them.
use super::ui;

/// Returns the index of the option, or `None` if cancelled.
pub fn select_menu(title: &str, options: Vec<String>) -> Option<usize> {
    ui::choose(title, &options)
}

/// Edits `initial`. Returns `None` if cancelled or empty.
pub fn edit_text(prompt: &str, initial: &str) -> Option<String> {
    ui::edit_text(prompt, initial)
}

/// Returns `None` if cancelled.
pub fn confirm(prompt: &str, default_yes: bool) -> Option<bool> {
    ui::confirm(prompt, default_yes)
}

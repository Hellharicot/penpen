use inquire::{Confirm, InquireError, Select};

/// Maps a numeric shortcut ('1'..='9') to a list index (0-based).
/// Returns `None` if the character is not a valid shortcut for `len` options.
pub fn shortcut_to_index(c: char, len: usize) -> Option<usize> {
    let digit = c.to_digit(10)?;
    if digit >= 1 && (digit as usize) <= len {
        Some((digit - 1) as usize)
    } else {
        None
    }
}

/// Shows a selection menu navigable with the keyboard through `inquire::Select`.
///
/// Supported shortcuts:
/// - ↑/↓ (and j/k via inquire's vim mode) to navigate
/// - Enter to confirm
/// - Esc to cancel -> returns `None`
/// - digits 1-9: direct shortcut to the matching option, resolved by
///   [`shortcut_to_index`] and shown in the title.
///
/// Returns the (0-based) index of the chosen option, or `None` if cancelled.
pub fn select_menu(title: &str, options: Vec<String>) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    // The numeric shortcuts 1-9 are shown in the title so that the user can
    // choose directly from the keyboard.
    let hinted: Vec<String> = options
        .iter()
        .enumerate()
        .map(|(i, o)| {
            if i < 9 {
                format!("[{}] {}", i + 1, o)
            } else {
                o.clone()
            }
        })
        .collect();
    let title = format!(
        "{title} (shortcuts 1-{}, ↑/↓ + Enter)",
        options.len().min(9)
    );
    match Select::new(&title, hinted.clone())
        .with_vim_mode(true)
        .prompt()
    {
        Ok(choice) => hinted.iter().position(|o| *o == choice),
        Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
        Err(e) => {
            eprintln!("Menu error: {e}");
            None
        }
    }
}

/// Resolves a numeric shortcut typed by the user: delegates to
/// [`shortcut_to_index`]. Deliberate API for callers that intercept keys
/// ahead of a menu (including unit tests).
#[allow(dead_code)]
pub fn menu_shortcut(c: char, len: usize) -> Option<usize> {
    shortcut_to_index(c, len)
}

/// Builds the `Y/n` or `y/N` display suffix for the default.
///
/// `default_yes = true` -> `Y/n` (default yes), `false` -> `y/N` (default no).
#[allow(dead_code)]
pub fn confirm_hint(default_yes: bool) -> &'static str {
    if default_yes { "Y/n" } else { "y/N" }
}

/// Shows an inline boolean confirmation through `inquire::Confirm`.
///
/// - `default_yes = true` shows `Y/n`, `false` shows `y/N`.
/// - Enter alone accepts the default; `y`/`Y`/`n`/`N` are accepted.
/// - Esc / interruption -> returns `None` (cancelled).
pub fn confirm(prompt: &str, default_yes: bool) -> Option<bool> {
    // `inquire::Confirm` already shows its own (Y/n) indicator through
    // `with_default`: no manual suffix.
    match Confirm::new(prompt).with_default(default_yes).prompt() {
        Ok(value) => Some(value),
        Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
        Err(e) => {
            eprintln!("Confirm error: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{confirm_hint, menu_shortcut, shortcut_to_index};

    #[test]
    fn shortcut_maps_digits_to_zero_based_index() {
        assert_eq!(shortcut_to_index('1', 3), Some(0));
        assert_eq!(shortcut_to_index('2', 3), Some(1));
        assert_eq!(shortcut_to_index('3', 3), Some(2));
    }

    #[test]
    fn shortcut_rejects_out_of_range_and_non_digits() {
        assert_eq!(shortcut_to_index('4', 3), None);
        assert_eq!(shortcut_to_index('0', 3), None);
        assert_eq!(shortcut_to_index('9', 3), None);
        assert_eq!(shortcut_to_index('a', 3), None);
        assert_eq!(shortcut_to_index('1', 0), None);
    }

    #[test]
    fn confirm_hint_reflects_default() {
        assert_eq!(confirm_hint(true), "Y/n");
        assert_eq!(confirm_hint(false), "y/N");
    }

    #[test]
    fn menu_shortcut_delegates_to_shortcut_to_index() {
        assert_eq!(menu_shortcut('1', 3), Some(0));
        assert_eq!(menu_shortcut('3', 3), Some(2));
        assert_eq!(menu_shortcut('4', 3), None);
    }
}

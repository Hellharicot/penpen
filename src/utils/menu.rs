use inquire::{Confirm, InquireError, Select};

/// Returns the index of the option, or `None` if cancelled.
pub fn select_menu(title: &str, options: Vec<String>) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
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

/// Returns `None` if cancelled.
pub fn confirm(prompt: &str, default_yes: bool) -> Option<bool> {
    match Confirm::new(prompt).with_default(default_yes).prompt() {
        Ok(value) => Some(value),
        Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
        Err(e) => {
            eprintln!("Confirm error: {e}");
            None
        }
    }
}

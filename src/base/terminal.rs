use std::env;
use std::io::IsTerminal;
use std::sync::LazyLock;

pub static IS_STDOUT_TERMINAL: LazyLock<bool> = LazyLock::new(|| std::io::stdout().is_terminal());
pub static IS_STDIN_TERMINAL: LazyLock<bool> = LazyLock::new(|| std::io::stdin().is_terminal());

/// Said at the start: what is piped is never taken for an answer, nor replaced by the terminal.
pub const CANNOT_ASK: &str = "The input of PenPen is not a terminal, so it cannot ask you: until \
    you leave, what needs your approval is refused, such as changes of files and other commands. \
    To be asked, give it with -f instead: penpen -f '`git diff`' explain";

pub const CODE_NEEDS_TERMINAL: &str = "CODE mode needs your approvals, and cannot ask for them \
    when the input of PenPen is not a terminal. Nothing was changed. Start it without a pipe or a \
    redirection, and attach with -f";

pub static NO_COLOR: LazyLock<bool> = LazyLock::new(|| {
    env::var("NO_COLOR")
        .ok()
        .and_then(|v| parse_bool(&v))
        .unwrap_or_default()
        || !*IS_STDOUT_TERMINAL
});

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

pub fn newline_prefix_for_col(col: u16) -> &'static str {
    if col == 0 { "" } else { "\n" }
}

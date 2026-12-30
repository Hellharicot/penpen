//! What PenPen shows and asks, through one interface: the logic says what happens and asks
//! its questions here, and never prints or prompts itself. Concrete adapters live in `ui/`
//! (`Terminal`, `TuiUi`) and `infra/acp/` (`NoTerminal`).
//!
//! The macros mirror `println!`: `say!(Done, "task {} done.", id)`, `show!("  {}", line)`.

#[cfg(test)]
pub mod recorder;
mod registry;
mod types;

pub use self::registry::{
    announce, answer, ask_valid, cancel_build_prompts, cancel_plan_prompts, choose, choose_many,
    choose_many_from, clear_history, confirm, edit_text, heading, is_mascot_shown, is_tui,
    mascot_head, mascot_hello, mascot_say, note, pick, quit_requested, render_error, request_quit,
    reset_quit_request, secret, select_design, set_diff_preview, set_mascot, set_ui, show_diff,
    show_message, show_window, shows_streams, spinner, start_line, start_spinner, step, stream_end,
    stream_start, stream_text, stream_thinking, styled_lines, suspend_external, text, tool_call,
    tool_end, ui_generation, wrap_ui_if,
};
pub(crate) use self::registry::{say, show};
pub use self::types::{Eye, Kind, Message, Pick, Ui, mascot_still};

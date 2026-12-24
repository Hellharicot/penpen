//! Sync/async bridge between PenPen's `Ui` trait and the Ratatui event loop.

mod handle;
mod scope;
#[cfg(test)]
mod tests;
mod ui;

pub use handle::{LaneProbe, TuiHandle};
pub use scope::{set_current_chat_tab, with_chat_tab, with_command_mode};
pub use ui::activate;

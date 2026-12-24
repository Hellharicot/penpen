//! Ratatui rendering for PenPen's multi-circuit TUI: tabs, split panes,
//! full 4-line mascot to the left of the input box, completion popup, status bar, and modals.

mod input_bar;
mod layout;
mod mascot_view;
mod overlay;
mod overlay_tasks;
mod pane;
mod sidebar;
mod status;
mod tabs;
#[cfg(test)]
mod tests;
mod wrap;

pub use self::layout::draw;

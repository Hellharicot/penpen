//! Pure state machine of the Ratatui UI: circuits, tabs, split view, modals,
//! input box, status bar snapshot, and mouse/keyboard routing.

mod events;
mod grid;
mod keys;
mod mascot_state;
mod mouse;
mod selection;
mod state;
mod tabs;
#[cfg(test)]
mod tests;
mod types;

pub use self::types::{
    AppCommand, AtMentionExtractor, DisplayPrefs, MascotPose, StatusSnapshot, TuiApp,
};

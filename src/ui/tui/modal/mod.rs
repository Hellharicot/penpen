//! Interactive dialogs answering `PromptRequest`:
//! - Inline prompts (`Choose`, `ChooseMany`, `Confirm`, `Text`) render inside the input box
//!   so the conversation and mascot stay unobstructed.
//! - Dedicated windows (`Pick`, `Diff`) render as centered overlays with filtering / scrolling.

mod input;
mod render;
#[cfg(test)]
mod tests;
mod types;
mod window;
mod wrap;

pub use types::{ActiveModal, ModalOutcome};
pub use window::{ScrollWindow, render_diff_window};

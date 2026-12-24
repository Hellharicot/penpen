//! Multi-line input box supporting Emacs and Vi (Normal/Insert) keybindings,
//! history navigation, bracketed paste, and `:command` completion.

mod completion;
mod editing;
mod history;
mod keys;
#[cfg(test)]
mod tests;
mod types;
mod wrap;

pub use types::{EditStyle, InputAction, InputBox, ViMode};

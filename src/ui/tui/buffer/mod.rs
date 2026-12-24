//! Per-circuit structured conversation buffer with cached Markdown rendering,
//! live reasoning folding, and manual-vs-auto-follow scrolling.

mod blocks;
mod circuit;
mod entries;
mod messages;
mod render;
mod state;
#[cfg(test)]
mod tests;
mod types;
mod wrap;

pub use self::circuit::CircuitBuffer;
pub use self::types::{CopyLine, format_elapsed};

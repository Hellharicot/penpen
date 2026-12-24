//! Native Rust summary for PenPen `logs.csv` harness logs.
//!
//! Reads rotated (`*.1`) and current log files in chronological order without spawning
//! Python or any external process.

mod accumulator;
mod csv;
mod format;
mod parse;
#[cfg(test)]
mod tests;
mod types;

pub use self::format::summarize_dir;

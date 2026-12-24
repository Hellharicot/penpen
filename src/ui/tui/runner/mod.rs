//! Top-level TUI runner: owns the dedicated OS render/input thread and connects it to the
//! async CODE-mode loop and per-tab CHAT-mode worker runtimes.

mod coordinator;
mod quit;
mod run;
mod status;
#[cfg(test)]
mod tests;
mod types;
mod ui_loop;
mod worker_loops;
mod workers;

pub use self::run::run;
pub use self::types::{StoredUiPrefs, TuiServices};

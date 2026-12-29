//! Runs the commands of the agents, with their output, a time limit and CTRL+C.

mod output;
mod runner;
mod test_count;
#[cfg(all(test, unix))]
mod tests;
mod watch;

pub use self::runner::{Job, run, run_cancellable};
#[cfg(unix)]
pub use crate::infra::sys::detach;

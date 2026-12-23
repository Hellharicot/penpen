//! Running an async task behind the active UI's spinner, abortable by Ctrl-C or signal.
use crate::base::{AbortSignal, IS_STDOUT_TERMINAL, wait_abort_signal};
use crate::domain::ui_port;

use anyhow::{Result, bail};

use std::future::Future;

/// Runs `task` behind the active UI's spinner, aborting on Ctrl-C or `abort_signal`.
pub async fn abortable_run_with_spinner<F, T>(
    task: F,
    message: &str,
    abort_signal: AbortSignal,
) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    let _spinner = ui_port::start_spinner(message, &abort_signal);
    if *IS_STDOUT_TERMINAL {
        tokio::select! {
            ret = task => ret,
            _ = tokio::signal::ctrl_c() => {
                abort_signal.set_ctrlc();
                bail!("Aborted!")
            },
            _ = wait_abort_signal(&abort_signal) => {
                bail!("Aborted.");
            },
        }
    } else {
        tokio::select! {
            ret = task => ret,
            _ = wait_abort_signal(&abort_signal) => bail!("Aborted."),
        }
    }
}

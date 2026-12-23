//! Production [`SystemEnv`] adapter backed by host environment, git, editor, and Ctrl-C.
use crate::base::{AbortSignal, IS_STDOUT_TERMINAL, wait_abort_signal};
use crate::domain::config::settings::TuiSettings;
use crate::domain::conversation::system_prompt::SystemEnv;

use anyhow::{Context, Result};

use std::path::{Path, PathBuf};

/// Default [`SystemEnv`] delegating to the host system helpers in `infra::sys`.
#[derive(Debug, Default, Clone, Copy)]
pub struct InfraSystemEnv;

#[async_trait::async_trait]
impl SystemEnv for InfraSystemEnv {
    fn interpolate_variables(&self, text: &mut String) {
        super::variables::interpolate_variables(text);
    }

    fn current_branch(&self) -> Option<String> {
        super::git::current_branch().ok()
    }

    fn current_dir(&self) -> Result<PathBuf> {
        std::env::current_dir().context("Unable to read current directory")
    }

    fn remove_file(&self, path: &Path) -> Result<()> {
        std::fs::remove_file(path).with_context(|| format!("Failed to delete '{}'", path.display()))
    }

    fn edit_file(&self, tui: &TuiSettings, path: &Path) -> Result<()> {
        let editor = super::editor::editor(tui)?;
        super::command::edit_file(&editor, path)
    }

    async fn wait_for_interrupt(&self, abort_signal: &AbortSignal) -> &'static str {
        if *IS_STDOUT_TERMINAL {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    abort_signal.set_ctrlc();
                    "Aborted!"
                },
                _ = wait_abort_signal(abort_signal) => "Aborted.",
            }
        } else {
            wait_abort_signal(abort_signal).await;
            "Aborted."
        }
    }
}

//! The acceptance command of a deliverable, where it costs the least.
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::backlog::Deliverable;
use crate::infra::harness::board::lock::WORKTREE;
use crate::infra::harness::sandbox::oracle::{run_acceptance_command, run_acceptance_in_copy};
use crate::infra::harness::sandbox::tester::OracleCopy;
use crate::infra::harness::workspace::git::{head_commit, is_git_dirty};

use anyhow::Result;
use serde_json::Value;
use tokio::task::spawn_blocking;

/// In the copy of the async oracles first, which has just built the same code. Only the project
/// can say that it fails, as the copy lacks what Git ignores.
pub(super) async fn check_acceptance(
    config: &AppContext,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<Value> {
    if config.settings.harness.read().async_oracle
        && let Some(result) = check_in_copy(config, deliverable, abort_signal).await?
    {
        if result["exit_code"] == 0 {
            return Ok(result);
        }
        say!(Dim, "Checking {} again, in the project.", deliverable.id);
    }
    let project = std::env::current_dir()?;
    let _worktree = WORKTREE.write().await;
    let signal = Some(abort_signal.clone());
    run_acceptance_command(&config.settings, &project, deliverable, signal).await
}

/// `None` when the copy cannot stand for the project, or only the user can allow the command.
async fn check_in_copy(
    config: &AppContext,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<Option<Value>> {
    let project = std::env::current_dir()?;
    if is_git_dirty()? {
        return Ok(None);
    }
    let head = head_commit();
    let copy = spawn_blocking(move || OracleCopy::export_commit(&project, &head)).await?;
    let Ok(copy) = copy else {
        return Ok(None);
    };
    let signal = Some(abort_signal.clone());
    run_acceptance_in_copy(
        &config.settings,
        copy.root(),
        copy.env(),
        deliverable,
        signal,
    )
    .await
}

//! The `final_checks`, once all is built and trimmed: the last word on the branch is not an
//! agent's.
use super::journal::{about, note};
use crate::base::AbortSignal;
use crate::base::icons::NEXT;
use crate::domain::ui_port::{confirm, say};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::control::add_check_corrections;
use crate::infra::harness::board::final_checks::FinalChecks;
use crate::infra::harness::board::lock::WORKTREE;
use crate::infra::harness::sandbox::final_check::{CheckResult, run_final_check};
use crate::infra::harness::workspace::git::{head_commit, is_git_dirty};

use anyhow::Result;
use tokio::task::spawn_blocking;

use std::path::Path;

pub(super) enum Checked {
    /// To the review or the closing menu, which says what does not pass.
    GoOn,
    /// A deliverable corrects what failed, then they run again.
    Correcting,
}

#[derive(Debug, Default)]
struct Outcome {
    head: String,
    /// What to correct: the command, why, and its output.
    to_correct: Vec<(String, String, String)>,
    for_the_user: Vec<String>,
}

impl Outcome {
    fn failed(&self) -> Vec<String> {
        let to_correct = self.to_correct.iter().map(|(_, why, _)| why.clone());
        to_correct.chain(self.for_the_user.clone()).collect()
    }
}

pub(super) async fn check_branch(
    config: &AppContext,
    dir: &Path,
    abort_signal: &AbortSignal,
) -> Result<Checked> {
    let commands = config.settings.harness.read().final_checks.clone();
    if commands.is_empty() {
        return Ok(Checked::GoOn);
    }
    let mut saved = FinalChecks::load(dir);
    let is_known_good = saved
        .problem(&commands, &head_commit(), is_git_dirty()?)
        .is_none();
    if is_known_good {
        return Ok(Checked::GoOn);
    }
    about("");
    let outcome = run_checks(config, &commands, abort_signal).await?;
    saved.head = outcome.head.clone();
    saved.commands = commands;
    saved.failed = outcome.failed();
    if saved.failed.is_empty() {
        saved.rounds = 0;
        saved.save(dir)?;
        note(config, "final_checks_passed", &saved.commands.join("; "));
        say!(Done, "The final checks pass.");
        return Ok(Checked::GoOn);
    }
    saved.save(dir)?;
    let failed = saved.failed.join("; ");
    note(config, "final_checks_failed", &failed);
    say!(Failed, "The final checks fail: {failed}");
    // Correcting the code would not change what only the user can.
    if !outcome.for_the_user.is_empty() {
        return Ok(Checked::GoOn);
    }
    let limit = config.settings.harness_limits().review_rounds;
    if saved.rounds >= limit {
        note(
            config,
            "limit_reached",
            &format!("final checks, review_rounds {limit}"),
        );
        return Ok(Checked::GoOn);
    }
    if !may_correct(config, &failed).await? {
        return Ok(Checked::GoOn);
    }
    let round = saved.rounds + 1;
    let max_command = config.settings.harness.read().max_command_length;
    let id = add_check_corrections(dir, &outcome.to_correct, round, max_command)?;
    saved.rounds = round;
    saved.save(dir)?;
    note(
        config,
        "corrections_added",
        &format!("{id}, {} final check(s)", outcome.to_correct.len()),
    );
    say!(
        Next,
        "{id} corrects what the final checks found {NEXT} they run again"
    );
    Ok(Checked::Correcting)
}

async fn run_checks(
    config: &AppContext,
    commands: &[String],
    abort_signal: &AbortSignal,
) -> Result<Outcome> {
    let project = config.project()?;
    let _worktree = WORKTREE.write().await;
    let mut outcome = Outcome {
        head: head_commit(),
        ..Default::default()
    };
    if is_git_dirty()? {
        outcome
            .for_the_user
            .push("not run, as changes are not committed".to_string());
        return Ok(outcome);
    }
    // All of them, so that one deliverable corrects all.
    for line in commands {
        let signal = Some(abort_signal.clone());
        let result = run_final_check(&config.settings, &project, line, signal).await?;
        if is_git_dirty()? || head_commit() != outcome.head {
            outcome.for_the_user.push(format!(
                "`{line}` changed the project: a final check must only check"
            ));
            break;
        }
        match result {
            CheckResult::Passed => {}
            CheckResult::Failed { why, output } => {
                outcome.to_correct.push((line.clone(), why, output));
            }
            CheckResult::CannotRun { why } => outcome.for_the_user.push(why),
        }
    }
    Ok(outcome)
}

async fn may_correct(config: &AppContext, failed: &str) -> Result<bool> {
    if !config.settings.harness.read().ask_before_corrections {
        return Ok(true);
    }
    let mode = config.settings.auto_mode();
    if mode.auto_approves_commits() {
        let detail = format!("{}: corrective deliverable", mode.name());
        note(config, "auto_approved", &detail);
        return Ok(true);
    }
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async("The final checks fail").await
    else {
        return Ok(false);
    };
    let question = format!("The final checks fail ({failed}). Build a deliverable to fix them?");
    let answer = spawn_blocking(move || confirm(&question, true)).await?;
    let is_yes = answer == Some(true);
    let choice = match is_yes {
        true => "corrective deliverable",
        false => "no corrective deliverable",
    };
    note(config, "user_decision", choice);
    Ok(is_yes)
}

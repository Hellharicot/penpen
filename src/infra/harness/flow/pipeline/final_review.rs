//! The review of the whole branch.
use crate::base::AbortSignal;
use crate::domain::ui_port::{confirm, edit_text, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::board::run;
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::close::current_review_verdict;

use anyhow::{Result, bail};
use tokio::task::spawn_blocking;

use super::journal::about;
use super::journal::note;
use super::turn::run_pilot_turn;
use std::path::Path;

/// Makes what the final review found into a deliverable, unless the user, when asked,
/// declines: the closing menu then lets them decide. Returns the deliverable, if any.
pub(super) async fn correct_final_review(
    config: &AppContext,
    dir: &Path,
) -> Result<Option<String>> {
    let pending = run::take_final_defects(dir)?;
    if pending.is_empty() {
        return Ok(None);
    }
    run::set_final_defects(dir, &pending)?;
    let mut make = true;
    if config.settings.harness.read().ask_before_corrections {
        let mode = config.settings.auto_mode();
        if mode.auto_approves_commits() {
            say!(
                Dim,
                "Auto-approved ({}): create corrective deliverable.",
                mode.badge()
            );
            note(
                config,
                "auto_approved",
                &format!("{}: corrective deliverable", mode.name()),
            );
        } else {
            for (objective, finding) in &pending {
                show!("  {objective}: {finding}");
            }
            let question =
                "The final review found these defects. Correct them in a new deliverable?";
            let answer = spawn_blocking(move || confirm(question, true)).await?;
            make = answer == Some(true);
            let choice = match make {
                true => "corrective deliverable",
                false => "no corrective deliverable",
            };
            note(config, "user_decision", choice);
        }
    }
    let id = crate::infra::harness::agents::control::settle_final_defects(dir, make)?;
    if let Some(id) = &id {
        note(
            config,
            "corrections_added",
            &format!("{id}, {} defect(s)", pending.len()),
        );
    }
    Ok(id)
}

/// The final review of the whole branch, in the build: its questions wait for `:answer`.
/// Returns whether it gave its verdict.
pub(super) async fn final_review(
    config: &AppContext,
    dir: &Path,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    struct ClearFinalReviewInc;
    impl Drop for ClearFinalReviewInc {
        fn drop(&mut self) {
            crate::infra::harness::runtime::build::set_final_review_increment(None);
        }
    }
    let pinned = crate::infra::harness::board::increments::last_planned(dir)?.map(|v| v.id);
    crate::infra::harness::runtime::build::set_final_review_increment(pinned);
    let _clear_pinned = ClearFinalReviewInc;

    crate::infra::harness::board::setup::ensure_blackboard_file(dir, "review.md")?;
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "review.md",
        &[("verdict", "PENDING")],
    )?;
    crate::infra::harness::board::state::set_tester_ran_tests(dir, false)?;
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_reviewer");
    about("");
    note(config, "final_review_start", "");
    say!(Next, "_reviewer reviews the whole branch");
    let mut message = crate::infra::harness::flow::phases::phase_kickoff("review").to_string();
    if crate::infra::harness::board::increments::current(dir)?.is_some_and(|v| !v.planned) {
        message += " A newer increment is being designed meanwhile: review what was built.";
    }
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_reviewer");
        let signal = abort_signal.clone();
        let reply = run_pilot_turn(config, signal, "_reviewer", None, &message, false).await?;
        let Some(reply) = reply else {
            bail!("interrupted (CTRL+C)");
        };
        if current_review_verdict(dir)? != Verdict::Pending {
            return Ok(true);
        }
        let question = format!(
            "_reviewer asks, in the final review:\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, "")).await?;
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            return Ok(false);
        };
        message = answer;
    }
}

/// Each deliverable is finished. With `merge_after: deliverable`, each one was merged too,
/// so there is no final review.
pub(super) fn finish_deliverables(config: &AppContext) -> Result<()> {
    if config.settings.harness.read().merges_each() {
        let detail = if config.settings.harness.read().review_deliverables {
            "each deliverable was reviewed and merged"
        } else {
            "each deliverable was built and merged without review"
        };
        note(config, "feature_merged", detail);
    }
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(())
}

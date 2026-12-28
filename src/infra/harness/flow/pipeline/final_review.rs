//! The review of the whole branch.
use super::close_menu::show_review_doc;
use super::closing_choices::collect_review_text;
use super::journal::about;
use super::journal::note;
use super::turn::run_pilot_turn;
use crate::base::AbortSignal;
use crate::base::icons::{COMMENT, NEXT, READ};
use crate::domain::ui_port::{choose, edit_text, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::board::run;
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::close::current_review_verdict;

use anyhow::{Result, bail};
use tokio::task::spawn_blocking;

use std::path::Path;

fn defect_count_label(count: usize) -> String {
    match count {
        1 => "1 defect".to_string(),
        _ => format!("{count} defects"),
    }
}

fn final_review_settled(dir: &Path) -> Result<bool> {
    Ok(current_review_verdict(dir)? != Verdict::Pending || !run::final_defects(dir)?.is_empty())
}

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
            for defect in &pending {
                show!("  {}: {}", defect.objective, defect.finding);
            }
            let count_label = defect_count_label(pending.len());
            let prompt = format!(
                "Review finished: {count_label} found (CHANGES_REQUESTED) · Esc: skip to closing menu"
            );
            let options = vec![
                format!("{READ} Inspect review.md ({count_label})"),
                format!("{NEXT} Fix the {count_label} now (Phase 4 {NEXT} final review)"),
                format!("{COMMENT} Skip to closing menu"),
            ];
            loop {
                let p = prompt.clone();
                let opts = options.clone();
                match spawn_blocking(move || choose(&p, &opts)).await? {
                    Some(0) => {
                        let doc = collect_review_text(dir, true);
                        show_review_doc(doc).await;
                    }
                    Some(1) => {
                        make = true;
                        break;
                    }
                    Some(2) | None => {
                        make = false;
                        break;
                    }
                    _ => {}
                }
            }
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
            crate::infra::harness::runtime::build::set_final_review_active(false);
            crate::infra::harness::runtime::build::set_final_review_increment(None);
        }
    }
    let pinned = crate::infra::harness::board::increments::last_planned(dir)?.map(|v| v.id);
    crate::infra::harness::runtime::build::set_final_review_active(true);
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
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenCare");
    about("");
    note(config, "final_review_start", "");
    say!(Next, "PenCare reviews the whole branch");
    let mut message = crate::infra::harness::flow::phases::phase_kickoff("review").to_string();
    if crate::infra::harness::board::increments::current(dir)?.is_some_and(|v| !v.planned) {
        message += " A newer increment is being designed meanwhile: review what was built.";
    }
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenCare");
        let signal = abort_signal.clone();
        let reply = run_pilot_turn(config, signal, "PenCare", None, &message, false).await?;
        let Some(reply) = reply else {
            bail!("interrupted (CTRL+C)");
        };
        if final_review_settled(dir)? {
            return Ok(true);
        }
        let question = format!(
            "PenCare asks, in the final review:\n\n{}\n\nYour answer:",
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

#[cfg(test)]
mod tests {
    use super::{defect_count_label, final_review_settled};
    use crate::infra::harness::board::run;
    use crate::infra::harness::board::setup::ensure_blackboard_file;

    #[test]
    fn final_review_settles_when_pending_defects_are_recorded() {
        let dir = std::env::temp_dir().join(format!(
            "penpen-final-review-settled-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ensure_blackboard_file(&dir, "review.md").unwrap();

        assert!(!final_review_settled(&dir).unwrap());
        run::set_final_defects(
            &dir,
            &[run::FinalDefect::objective("OBJ-15", "till repeat bug")],
        )
        .unwrap();
        assert!(final_review_settled(&dir).unwrap());

        assert_eq!(defect_count_label(1), "1 defect");
        assert_eq!(defect_count_label(2), "2 defects");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

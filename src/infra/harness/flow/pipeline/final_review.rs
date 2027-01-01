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
use crate::infra::harness::board::backlog::load_deliverables;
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
            make = ask_fix_defects(config, dir, &pending).await?;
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

async fn ask_fix_defects(
    config: &AppContext,
    dir: &Path,
    pending: &[run::FinalDefect],
) -> Result<bool> {
    for defect in pending {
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
    let make = loop {
        let p = prompt.clone();
        let opts = options.clone();
        match spawn_blocking(move || choose(&p, &opts)).await? {
            Some(0) => {
                let doc = collect_review_text(dir, true);
                show_review_doc(doc).await;
            }
            Some(1) => break true,
            Some(2) | None => break false,
            _ => {}
        }
    };
    let choice = match make {
        true => "corrective deliverable",
        false => "no corrective deliverable",
    };
    note(config, "user_decision", choice);
    Ok(make)
}

/// The commit that the last final review judged, when it asked for changes and the branch goes
/// on from there.
fn reviewed_before(dir: &Path) -> Result<Option<String>> {
    let commit = run::final_reviewed(dir)?;
    if commit.is_empty() || run::final_rejections(dir)? == 0 {
        return Ok(None);
    }
    Ok(is_ancestor(&commit, "HEAD").then_some(commit))
}

fn is_ancestor(commit: &str, of: &str) -> bool {
    let args = ["merge-base", "--is-ancestor", commit, of];
    matches!(crate::infra::sys::git(&args), Ok((true, ..)))
}

/// What the reviewer is asked once its last review was answered: the changes since, and what
/// they can have broken.
fn describe_later_round(dir: &Path, base: &str) -> Result<String> {
    let runs = run::load_deliverable_runs(dir)?;
    let mut built = load_deliverables(dir)?;
    built.retain(|d| {
        let run = runs.get(&d.id);
        run.is_some_and(|v| v.status.is_finished() && is_ancestor(base, &v.base))
    });
    let built: String = built
        .iter()
        .map(|d| {
            format!(
                "\n### {}: {}\n\nCovers {}.\n\n{}\n",
                d.id,
                d.title,
                d.covers.join(", "),
                d.description.trim()
            )
        })
        .collect();
    Ok(format!(
        "This is a new round of the final review. Your last review judged the branch at commit \
         `{base}`, and asked for changes. Review what changed since: `get_git_diff` now gives \
         these changes only.\n\n\
         1. For each defect below, check that it is fixed on every path its rule covers.\n\
         2. From the changes, find the objectives whose code they touch, and check those that \
         the changes can have broken.\n\
         3. Run the whole test suite of the project once, with `run_oracle`. It stands for the \
         rest of the branch.\n\n\
         The other objectives keep the verdict of your last review (`read_review`): copy it, and \
         do not have them tested again. Then write the review with `write_review`, and give the \
         verdict with `finish_review`.\n\n## Built since your last review\n{built}"
    ))
}

/// The final review of the whole branch, in the build: its questions wait for `:answer`.
/// Returns whether it gave its verdict.
pub async fn final_review(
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
    let since = reviewed_before(dir)?;
    run::set_final_review_base(dir, since.as_deref().unwrap_or_default())?;
    let mut message = match &since {
        Some(base) => describe_later_round(dir, base)?,
        None => crate::infra::harness::flow::phases::phase_kickoff("review").to_string(),
    };
    if crate::infra::harness::board::increments::current(dir)?.is_some_and(|v| !v.planned) {
        message += " A newer increment is being designed meanwhile: review what was built.";
    }
    if let Ok(project) = crate::infra::harness::workspace::project::project_root()
        && let Ok(Some(suite_summary)) =
            crate::infra::harness::sandbox::suite::describe_suite(&project)
    {
        message = format!("{message}\n\n{suite_summary}");
    }
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenCare");
        let signal = abort_signal.clone();
        let reply = run_pilot_turn(config, signal, "PenCare", None, &message, false).await?;
        let Some(reply) = reply else {
            bail!("interrupted (CTRL+C)");
        };
        if final_review_settled(dir)? {
            crate::infra::harness::agents::tester_turn::forget_waiting();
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

/// Each deliverable is finished. With `merge_after = "deliverable"`, each one was merged too,
/// so there is no final review.
pub(super) fn finish_deliverables(config: &AppContext) -> Result<()> {
    if config.settings.harness.read().merges_each() {
        let detail = if config.settings.harness.read().reviews_deliverable() {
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

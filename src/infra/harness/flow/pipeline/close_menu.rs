use super::closing_choices::{Closing, closing_choices, closing_choices_merged, count_commits};
use super::journal::note;
use super::queue::{handoff_lock, reset_deferred_work};
use super::turn::run_pilot_turn;
use crate::base::AbortSignal;
use crate::base::icons::{NEXT, OK};
use crate::domain::ui_port::{Eye, confirm, edit_text, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead::{self, Route};
use crate::infra::harness::board::backlog::all_deliverables_finished;
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::close::{
    CloseAction, CloseOutcome, Feature, apply_close_action, current_review_verdict,
};
use crate::infra::harness::runtime::approval::{print_diff, print_files, printable};
use crate::infra::harness::workspace::git::{is_git_dirty, workbench_branch};
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::{Result, bail};
use std::path::Path;
use tokio::task::spawn_blocking;

/// The user stopped the work on `id`: what they say goes to the lead, who chooses who goes
/// on. An error when they say nothing: the build stays stopped.
pub(super) async fn ask_lead_how(
    config: &AppContext,
    abort_signal: &AbortSignal,
    id: &str,
) -> Result<Option<Route>> {
    let question = format!("How should PenBuild go on with {id}? (empty: stay stopped)");
    let answer = spawn_blocking(move || edit_text(&question, "")).await?;
    let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
        bail!("stopped");
    };
    let dir = project_harness_dir()?;
    lead::tell(
        &dir,
        id,
        &format!("The user says how to go on:\n\n{answer}"),
    );
    let subject = lead::current_subject(&dir)?;
    let message =
        format!("{answer}\n\nChoose who goes on with `route_task`, from what the user says.");
    let signal = abort_signal.clone();
    run_pilot_turn(
        config,
        signal,
        "PenBuild",
        subject.as_ref(),
        &message,
        false,
    )
    .await?;
    Ok(lead::take_route())
}

pub(super) fn prompt_closing_choice(
    feature: &Feature,
    merges_each: bool,
    global_review_ran: bool,
    global_verdict: Verdict,
    has_review: bool,
) -> Result<(Vec<(Closing, String)>, String)> {
    let parent = feature.parent.as_str();
    let heading = match (merges_each, global_review_ran, has_review) {
        (true, _, true) => "Each deliverable is reviewed and merged".to_string(),
        (true, _, false) => "Each deliverable is built and merged".to_string(),
        (false, true, _) => format!("Review finished: {}", global_verdict.as_str()),
        (false, false, true) => "Deliverables built and reviewed".to_string(),
        (false, false, false) => "The work is finished — no review configured".to_string(),
    };
    crate::domain::ui_port::heading(&heading);
    show!(
        "{} {NEXT} {parent}: {}",
        workbench_branch(parent),
        count_commits(feature.commits.len())
    );
    for commit in &feature.commits {
        show!("  {}", printable(commit));
    }
    show!();
    print_files(&feature.before, &feature.after)?;
    let dirty = is_git_dirty()?;
    if dirty {
        say!(Warning, "Some changes are not committed.");
    }
    let merge_and_continue =
        crate::infra::harness::runtime::plan::is_running() && !feature.commits.is_empty();
    let choices = match merges_each {
        true => closing_choices_merged(
            has_review,
            parent,
            !feature.commits.is_empty(),
            merge_and_continue,
        ),
        false => closing_choices(
            has_review,
            global_review_ran.then_some(global_verdict),
            parent,
            merge_and_continue,
        ),
    };
    let dirty_note = if dirty { " · uncommitted changes" } else { "" };
    let title = if merges_each && feature.commits.is_empty() {
        format!("{heading}{dirty_note} · Esc: decide later")
    } else {
        format!(
            "{heading} ({} {NEXT} {parent}, {}{dirty_note}) · Esc: decide later",
            workbench_branch(parent),
            count_commits(feature.commits.len()),
        )
    };
    Ok((choices, title))
}

pub(super) async fn merge_and_keep_open(
    config: &AppContext,
    dir: &Path,
    parent: &str,
    history: crate::domain::config::settings::History,
    global_review_ran: bool,
    global_verdict: Verdict,
) -> bool {
    let question = format!(
        "The review asks for changes. Merge the finished work into `{parent}` anyway and keep working?"
    );
    if global_review_ran && global_verdict != Verdict::Approved && !is_sure(question).await {
        return false;
    }
    crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    let final_review = global_review_ran.then_some(global_verdict == Verdict::Approved);
    let integrated = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
        crate::infra::harness::flow::close::integrate(dir, history, true, true, final_review)
    };
    match integrated {
        Ok(merged) => {
            crate::infra::harness::workspace::setup::record_repo_state();
            let merged = if merged.is_empty() {
                "finished work".to_string()
            } else {
                merged.join(", ")
            };
            note(
                config,
                "merged",
                &format!("{merged} into {parent}; session kept open"),
            );
            crate::domain::ui_port::mascot_say(
                Eye::Happy,
                OK,
                &format!("{merged} merged into `{parent}`. The session stays open."),
            );
            say!(
                Next,
                "Plan and Design were left running. Use `:finish` to close the feature later."
            );
            true
        }
        Err(err) => {
            note(config, "merge_failed", &format!("{err:#}"));
            say!(Warning, "{err:#}");
            false
        }
    }
}

pub(super) async fn show_review_doc(review_doc: Option<(String, String)>) {
    let Some((doc_title, text)) = review_doc else {
        return;
    };
    let lines: Vec<String> = text.trim_end().lines().map(|v| v.to_string()).collect();
    let for_ui = lines.clone();
    let handled = spawn_blocking(move || crate::domain::ui_port::show_window(&doc_title, &for_ui))
        .await
        .unwrap_or(false);
    if !handled {
        for line in &lines {
            show!("{line}");
        }
    }
}

pub(super) async fn show_feature_diff(feature: &Feature) -> Result<()> {
    let diff = feature.before.diff(&feature.after)?;
    let diff_for_ui = diff.clone();
    let handled =
        spawn_blocking(move || crate::domain::ui_port::show_diff("Feature diff", &diff_for_ui))
            .await
            .unwrap_or(false);
    if !handled {
        print_diff(&diff, usize::MAX);
    }
    Ok(())
}

pub(super) fn summarize_and_announce_close(
    config: &AppContext,
    archive: &Path,
    action: CloseAction,
    merges_each: bool,
    parent: &str,
) {
    if crate::infra::harness::logs::activity::activity_log_enabled(&config.settings.harness)
        && crate::infra::harness::logs::activity::take_logged_this_run()
    {
        crate::infra::harness::logs::activity::set_last_log_dir(archive.to_path_buf());
        if let Err(err) = crate::infra::harness::logs::activity::write_summary(archive) {
            say!(Warning, "Could not summarize logs: {err:#}");
        }
    } else {
        let _ = crate::infra::harness::logs::activity::take_last_log_dir();
    }
    match action {
        CloseAction::Merge if merges_each => {
            crate::domain::ui_port::mascot_say(Eye::Happy, OK, "The feature is closed.")
        }
        CloseAction::Merge => {
            crate::domain::ui_port::mascot_say(Eye::Happy, OK, &format!("Merged into `{parent}`."))
        }
        _ => say!(Done, "Discarded. `{parent}` is as it was."),
    }
    say!(Done, "Its documents are in `{}`.", archive.display());
}

pub(super) async fn run_close_action_locked(
    dir: &Path,
    action: CloseAction,
    history: crate::domain::config::settings::History,
    final_review: Option<bool>,
    stamp_config: Option<&AppContext>,
) -> Result<CloseOutcome> {
    let worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
    let handoff = handoff_lock();
    crate::infra::harness::runtime::plan::stop();
    if let Some(config) = stamp_config {
        crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    }
    let outcome = apply_close_action(dir, action, history, final_review, stamp_config);
    if outcome.is_ok() {
        reset_deferred_work();
    }
    drop(handoff);
    drop(worktree);
    outcome
}

pub(super) fn ensure_close_menu_ready(config: &AppContext, dir: &Path) -> Result<(Verdict, bool)> {
    let global_verdict = current_review_verdict(dir).unwrap_or(Verdict::Pending);
    let global_review_ran = global_verdict != Verdict::Pending;
    let ready_without_global = !config.settings.harness.read().effective_review_global()
        && all_deliverables_finished(dir)?;
    if !global_review_ran && !ready_without_global {
        bail!("The review has no verdict yet");
    }
    Ok((global_verdict, global_review_ran))
}

pub(super) async fn confirm_merge_or_quit(
    closing: Closing,
    feature: &Feature,
    parent: &str,
    global_review_ran: bool,
    global_verdict: Verdict,
) -> Option<CloseAction> {
    match closing {
        Closing::Merge => {
            let question = format!("The review asks for changes. Merge into `{parent}` anyway?");
            if global_review_ran && global_verdict != Verdict::Approved && !is_sure(question).await
            {
                return None;
            }
            Some(CloseAction::Merge)
        }
        Closing::Quit => {
            let count = count_commits(feature.commits.len());
            let workbench = workbench_branch(parent);
            let question = format!("Delete `{workbench}` and quit PenPen? You lose {count}.");
            is_sure(question).await.then_some(CloseAction::Abandon)
        }
        _ => None,
    }
}

/// What keeps the branch from having passed the final checks, if anything.
pub(super) fn final_checks_problem(config: &AppContext, dir: &Path) -> Result<Option<String>> {
    let commands = config.settings.harness.read().final_checks.clone();
    if commands.is_empty() {
        return Ok(None);
    }
    let head = crate::infra::harness::workspace::git::head_commit();
    let saved = crate::infra::harness::board::final_checks::FinalChecks::load(dir);
    Ok(saved.problem(&commands, &head, is_git_dirty()?))
}

pub(super) async fn confirm_unchecked_merge(problem: Option<&str>, parent: &str) -> bool {
    match problem {
        Some(problem) => is_sure(format!("{problem}. Merge into `{parent}` anyway?")).await,
        None => true,
    }
}

async fn is_sure(question: String) -> bool {
    let answer = spawn_blocking(move || confirm(&question, false)).await;
    matches!(answer, Ok(Some(true)))
}

//! One deliverable after the other: built, checked, reviewed, merged.
use crate::base::AbortSignal;
use crate::base::icons::OK;
use crate::domain::config::settings::AskBefore;
use crate::domain::tools::truncate_tool_output_with;
use crate::domain::ui_port::{Eye, confirm, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead;
use crate::infra::harness::agents::lead::Route;
use crate::infra::harness::board::attempts;
use crate::infra::harness::board::backlog::{
    Deliverable, all_deliverables_finished, has_pending_plan_deliverables, load_backlog,
    load_deliverables, next_deliverable, waiting_tasks,
};
use crate::infra::harness::board::folders::execution_file;
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::sandbox::oracle::run_acceptance_command;
use crate::infra::harness::workspace::git::head_commit;
use crate::infra::harness::workspace::project::project_harness_dir;

use anyhow::{Result, bail};
use tokio::task::spawn_blocking;

use super::escalation::Next;
use super::escalation::ask_user_acceptance;
use super::escalation::choose_route;
use super::escalation::follow_route;
use super::journal::about;
use super::journal::note;
use super::review::correct_defects;
use super::review::review_deliverable;
use super::review::start_review;
use super::task::run_tasks;
use super::turn::run_pilot_turn;
use std::path::Path;

async fn run_single_deliverable(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    route: &mut Option<Route>,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let id = &deliverable.id;
    loop {
        let run = run::deliverable_run(dir, id)?;
        let goes_on = match run.status {
            // `next_deliverable` never gives one, as the planner plans it again.
            DeliverableStatus::Drafting | DeliverableStatus::Stale => return Ok(false),
            DeliverableStatus::Planned => {
                let base = head_commit();
                if !run::try_start_deliverable(dir, id, &base)? {
                    break;
                }
                let covers = deliverable.covers.join(" ");
                note(
                    config,
                    "deliverable_start",
                    &format!("covers {covers}, base {base}"),
                );
                // What the build changed after the plan: the outliner checks it.
                let changed = crate::infra::harness::agents::outline::changed_between(
                    &deliverable.planned_at,
                    &base,
                );
                if !changed.is_empty() {
                    run::set_changed_since_plan(dir, id, &changed)?;
                    note(config, "changed_since_plan", &changed.join(" "));
                    say!(
                        Warning,
                        "{id}: {} file(s) changed since its plan, which PenTrace checks",
                        changed.len()
                    );
                }
                true
            }
            DeliverableStatus::Building => {
                correct_defects(config, dir, id, &run, abort_signal).await?
                    && build_deliverable(config, dir, id, route, abort_signal).await?
            }
            DeliverableStatus::Built => {
                if should_review_deliverable(config, dir)? {
                    start_review(config, dir, id).await?
                } else {
                    finish_deliverable_without_review(config, dir, id)?
                }
            }
            DeliverableStatus::Reviewing => {
                review_deliverable(config, dir, id, abort_signal).await?
            }
            DeliverableStatus::Reviewed | DeliverableStatus::Done
                if !run.merged && config.settings.harness.read().merges_each() =>
            {
                if !merge_reviewed(config, dir, deliverable).await? {
                    return Ok(false);
                }
                break;
            }
            DeliverableStatus::Reviewed
            | DeliverableStatus::Done
            | DeliverableStatus::Superseded => break,
        };
        if !goes_on {
            return Ok(false);
        }
    }
    Ok(true)
}

fn finish_deliverable_without_review(config: &AppContext, dir: &Path, id: &str) -> Result<bool> {
    run::finish_without_review(dir, id)?;
    note(config, "review_skipped", id);
    if !config.settings.harness.read().review_deliverables {
        say!(
            Dim,
            "{id} is built — `review_deliverables = false` in code.toml: done, no deliverable review."
        );
    } else {
        say!(
            Dim,
            "{id} is built — single deliverable: skipping per-deliverable review in favour of the global review."
        );
    }
    Ok(true)
}

/// Returns whether all the deliverables are finished. `route` is what the lead chose for
/// the task, or the acceptance, in progress: it goes there first.
pub async fn run_deliverables(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut route: Option<Route>,
) -> Result<bool> {
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenBuild");
    let dir = project_harness_dir()?;
    while let Some(deliverable) = next_deliverable(&dir)? {
        let id = &deliverable.id;
        about(id);
        say!(Next, "deliverable {id}: {}", deliverable.title);
        if !run_single_deliverable(config, &dir, &deliverable, &mut route, &abort_signal).await? {
            return Ok(false);
        }
    }
    about("");
    let plan_active = crate::infra::harness::runtime::plan::is_running();
    let plan_pending = has_pending_plan_deliverables(&dir)?;
    if !plan_active && !plan_pending && all_deliverables_finished(&dir)? {
        note(config, "deliverables_finished", "");
        return Ok(true);
    }
    if plan_active || plan_pending {
        crate::infra::harness::runtime::build::step(
            "waiting for Plan to finish or release the next deliverable",
        );
        return Ok(false);
    }
    say!(Warning, "No task can start:");
    for (task, waits) in waiting_tasks(&dir)? {
        show!("  {task} waits for {}", waits.join(", "));
    }
    Ok(false)
}

/// Whether a built deliverable should go through a per-deliverable review.
/// Skipped when `review_deliverables = false`, OR when there is only a single deliverable in the
/// backlog (and Plan is no longer adding more) and the global review will run instead.
fn should_review_deliverable(config: &AppContext, dir: &Path) -> Result<bool> {
    let harness = config.settings.harness.read();
    if !harness.review_deliverables {
        return Ok(false);
    }
    let planning_more = crate::infra::harness::runtime::plan::is_running()
        || has_pending_plan_deliverables(dir)?
        || crate::infra::harness::board::increments::current(dir)?.is_some_and(|inc| !inc.planned);
    Ok(
        !(!planning_more
            && harness.effective_review_global()
            && load_deliverables(dir)?.len() == 1),
    )
}

/// Merges what `penpen` has into the branch of the user, once the deliverable is finished
/// (`reviewed` or `done`). When the user declines, the next merge carries it. Returns whether
/// to go on: not after a conflict.
async fn merge_reviewed(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
) -> Result<bool> {
    let id = &deliverable.id;
    let parent = crate::infra::harness::flow::close::parent_branch(dir)?;
    let state = run::deliverable_run(dir, id)?.status.as_str();
    // Merges into the user's branch are never auto-approved; when task commits were
    // auto-approved, ask before merging even if `ask_before` is not `merge`.
    let asks = config.settings.harness.read().ask_before == AskBefore::Merge
        || config.settings.auto_mode().auto_approves_commits();
    if asks {
        let question = format!("{id} is {state}. Merge it into `{parent}`?");
        let answer = spawn_blocking(move || confirm(&question, true)).await?;
        if answer != Some(true) {
            note(config, "user_decision", "merge later");
            say!(Next, "{id} is not merged: the next merge carries it.");
            return Ok(true);
        }
    }
    let history = config.settings.harness.read().history;
    crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
    match crate::infra::harness::flow::close::integrate(dir, history, asks, true, None) {
        Ok(merged) => {
            note(
                config,
                "merged",
                &format!("{} into {parent}", merged.join(" ")),
            );
            crate::domain::ui_port::mascot_say(
                Eye::Happy,
                OK,
                &format!("{} merged into `{parent}`.", merged.join(", ")),
            );
            Ok(true)
        }
        Err(err) => {
            note(config, "merge_failed", &format!("{err:#}"));
            say!(Warning, "{err:#}");
            say!(
                Paused,
                "{id} is {state}, not merged — `:resume` tries again."
            );
            Ok(false)
        }
    }
}

/// Its tasks, then its acceptance command, until it passes or the user decides. Returns
/// whether it is finished.
async fn build_deliverable(
    config: &AppContext,
    dir: &Path,
    id: &str,
    route: &mut Option<Route>,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    loop {
        if !run_tasks(config, abort_signal.clone(), route, Some(id)).await? {
            return Ok(false);
        }
        let deliverables = load_deliverables(dir)?;
        let Some(deliverable) = deliverables.into_iter().find(|d| d.id == id) else {
            bail!("Deliverable `{id}` is no longer in `backlog.toml`");
        };
        let subject = lead::Subject::acceptance(&deliverable, &load_backlog(dir)?);
        if let Some(route) = route.take() {
            // The user stopped it, then told the lead how to go on.
            if attempts::failure_count(id) == 0 {
                attempts::record_failure(id, "The user stopped the work, then resumed it.");
            }
            let failures = attempts::failure_count(id);
            match settle_acceptance(config, dir, &subject, failures, Some(route), abort_signal)
                .await?
            {
                Acceptance::Again => continue,
                Acceptance::Finished => return Ok(true),
                Acceptance::Stopped => return Ok(false),
            }
        }
        let project = std::env::current_dir()?;
        let signal = Some(abort_signal.clone());
        about(id);
        let result = {
            let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
            run_acceptance_command(&config.settings, &project, &deliverable, signal).await?
        };
        let command = deliverable.acceptance_command();
        let exit = result["exit_code"].to_string();
        note(
            config,
            "acceptance_run",
            &format!("`{command}` exit {exit}"),
        );
        if result["exit_code"] == 0 {
            super::tag::tag_deliverable(config, dir, &deliverable, abort_signal).await?;
            super::trim::trim_deliverable(config, dir, &deliverable, abort_signal).await?;
            summarize_deliverable(config, dir, &subject, false, abort_signal).await?;
            finish_deliverable(dir, id, false)?;
            note(
                config,
                "deliverable_built",
                &format!("head {}", head_commit()),
            );
            crate::domain::ui_port::mascot_say(Eye::Happy, OK, &format!("deliverable {id} built."));
            return Ok(true);
        }
        let max_chars = config.settings.tools.read().max_tool_output_chars;
        let output = result["output"].as_str().unwrap_or_default();
        let output = truncate_tool_output_with(output.trim().to_string(), max_chars);
        let failure = format!("The acceptance command `{command}` fails:\n\n{output}");
        let failures = attempts::record_failure(id, &failure);
        note(config, "acceptance_failed", &format!("attempt {failures}"));
        lead::tell(dir, id, &failure);
        say!(
            Failed,
            "deliverable {id} failed its acceptance (attempt {failures})."
        );
        match settle_acceptance(config, dir, &subject, failures, None, abort_signal).await? {
            Acceptance::Again => continue,
            Acceptance::Finished => return Ok(true),
            Acceptance::Stopped => return Ok(false),
        }
    }
}

/// What comes after a failed acceptance.
enum Acceptance {
    /// Its new tasks, if any, then its acceptance command again.
    Again,
    Finished,
    Stopped,
}

/// The lead chooses who goes on, until it asks for a new try or the user decides. A
/// helper answers once per failure: the lead then chooses again, with what it found.
async fn settle_acceptance(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    failures: usize,
    mut route: Option<Route>,
    abort_signal: &AbortSignal,
) -> Result<Acceptance> {
    let mut consulted = vec![];
    loop {
        let chosen = match route.take() {
            Some(route) => route,
            None => choose_route(config, subject, failures, abort_signal).await?,
        };
        let is_repeated = consulted.contains(&chosen.next);
        let next = match chosen.next {
            lead::Next::Explorer | lead::Next::Fixer if is_repeated => {
                note(config, "helper_repeated", chosen.next.as_str());
                say!(
                    Warning,
                    "{} already answered: the user decides.",
                    chosen.next.as_str()
                );
                Next::AskUser
            }
            helper @ (lead::Next::Explorer | lead::Next::Fixer) => {
                consulted.push(helper);
                follow_route(config, dir, subject, failures, chosen, abort_signal).await?;
                continue;
            }
            _ => follow_route(config, dir, subject, failures, chosen, abort_signal).await?,
        };
        match next {
            Next::Retry => return Ok(Acceptance::Again),
            Next::AskUser => match ask_user_acceptance(config, dir, subject).await? {
                Next::Retry => return Ok(Acceptance::Again),
                Next::Accept => {
                    summarize_deliverable(config, dir, subject, true, abort_signal).await?;
                    finish_deliverable(dir, &subject.id, true)?;
                    note(
                        config,
                        "deliverable_built",
                        "accepted by the user, without its check",
                    );
                    crate::domain::ui_port::mascot_say(
                        Eye::Happy,
                        OK,
                        &format!("deliverable {} accepted.", subject.id),
                    );
                    return Ok(Acceptance::Finished);
                }
                Next::AskUser => continue,
                Next::Stop => return Ok(Acceptance::Stopped),
            },
            Next::Accept => unreachable!("only the user accepts"),
            Next::Stop => return Ok(Acceptance::Stopped),
        }
    }
}

/// Built, or accepted by the user: its review comes next.
fn finish_deliverable(dir: &Path, id: &str, accepted: bool) -> Result<()> {
    run::finish_deliverable(dir, id, accepted, &head_commit())?;
    attempts::forget_task(id);
    Ok(())
}

/// The lead writes, for the review, what happened on the deliverable. It is still building:
/// `outcome` is how it ends.
async fn summarize_deliverable(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    accepted: bool,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &subject.id;
    let file = execution_file(id);
    if dir.join(&file).exists() {
        return Ok(());
    }
    let base = run::deliverable_run(dir, id)?.base;
    let commits = commits_since(&base);
    let max_chars = config.settings.tools.read().max_tool_output_chars;
    let request = lead::build_summary_request(dir, id, &commits, max_chars)?;
    say!(Next, "PenBuild sums up {id}");
    // Interrupted, it may still have written it.
    let signal = abort_signal.clone();
    run_pilot_turn(config, signal, "PenBuild", Some(subject), &request, false).await?;
    if dir.join(&file).exists() {
        note(config, "summary_written", &file);
        return Ok(());
    }
    note(config, "summary_plain", "the lead wrote none");
    say!(
        Warning,
        "PenBuild wrote no summary: `{file}` only has the facts."
    );
    let plain = lead::plain_summary(dir, id, accepted, &commits)?;
    crate::infra::harness::agents::control::finish_execution(dir, &plain).map(|_| ())
}

/// The subjects of the commits after `base`, oldest first.
fn commits_since(base: &str) -> Vec<String> {
    if base.is_empty() {
        return vec![];
    }
    let range = format!("{base}..HEAD");
    match crate::infra::sys::git(&["log", "--reverse", "--no-merges", "--format=%s", &range]) {
        Ok((true, out, _)) => out.lines().map(String::from).collect(),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {

    fn tmp_bb(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-repl-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn single_deliverable_skips_deliverable_review_when_global_review_runs() {
        use super::should_review_deliverable;
        use crate::domain::config::settings::MergeAfter;
        use crate::infra::chat::AppContext;
        use crate::infra::harness::board::backlog::{Deliverable, save_deliverables};

        let dir = tmp_bb("single-deliv-review");
        let make = |id: &str| Deliverable {
            id: id.into(),
            title: id.into(),
            ..Default::default()
        };
        let config = AppContext::default();

        // Single deliverable + both reviews on -> skip per-deliverable review (global runs instead).
        save_deliverables(&dir, &[make("D-1")]).unwrap();
        assert!(!should_review_deliverable(&config, &dir).unwrap());

        // Single deliverable + global review off -> per-deliverable review runs.
        config.settings.harness.write().review_global = false;
        assert!(should_review_deliverable(&config, &dir).unwrap());

        // Single deliverable + merge_after: deliverable (no global review) -> per-deliverable review runs.
        config.settings.harness.write().review_global = true;
        config.settings.harness.write().merge_after = MergeAfter::Deliverable;
        assert!(should_review_deliverable(&config, &dir).unwrap());

        // Two deliverables + both reviews on -> per-deliverable review runs.
        config.settings.harness.write().merge_after = MergeAfter::Feature;
        save_deliverables(&dir, &[make("D-1"), make("D-2")]).unwrap();
        assert!(should_review_deliverable(&config, &dir).unwrap());

        // review_deliverables: false -> never runs per-deliverable review.
        config.settings.harness.write().review_deliverables = false;
        assert!(!should_review_deliverable(&config, &dir).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

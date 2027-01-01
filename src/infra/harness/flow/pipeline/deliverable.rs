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
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::workspace::git::head_commit;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::tools::lsp::ServersGuard;

use anyhow::{Result, bail};
use tokio::task::spawn_blocking;

use super::acceptance::check_acceptance;
use super::closing::{self, defers_closing, should_review_deliverable, summarize_deliverable};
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
                    // The plan may have grown since it was built.
                    closing::close_deferred(config, dir, abort_signal).await?;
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

fn spawn_deferred_background(
    config: &AppContext,
    dir: &Path,
    deliverable: &crate::infra::harness::board::backlog::Deliverable,
    deferred: bool,
    abort_signal: &AbortSignal,
) {
    if !deferred {
        return;
    }
    closing::spawn_tag(config, dir, deliverable, abort_signal);
    if config.settings.harness.read().reviews_branch() {
        closing::spawn_author_tests(config, dir, deliverable, abort_signal);
    }
}

fn finish_deliverable_without_review(config: &AppContext, dir: &Path, id: &str) -> Result<bool> {
    run::finish_without_review(dir, id)?;
    note(config, "review_skipped", id);
    if !config.settings.harness.read().review {
        say!(
            Dim,
            "{id} is built — `review = false` in code.toml: done, no review."
        );
    } else {
        say!(Dim, "{id} is built — deferred to the final branch review.");
    }
    Ok(true)
}

/// Returns whether all the deliverables are finished. `route` is what the lead chose for
/// the task, or the acceptance, in progress: it goes there first.
pub async fn run_deliverables(
    config: &AppContext,
    abort_signal: AbortSignal,
    route: Option<Route>,
) -> Result<bool> {
    let result = run_each_deliverable(config, abort_signal, route).await;
    super::trace_ahead::stop().await;
    result
}

async fn run_each_deliverable(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut route: Option<Route>,
) -> Result<bool> {
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenBuild");
    // Or each PenTrace would start them again, and wait for the project to be indexed.
    let _servers = ServersGuard::acquire();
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
        about(id);
        let result = check_acceptance(config, &deliverable, abort_signal).await?;
        let command = deliverable.acceptance_command();
        let exit = result["exit_code"].to_string();
        note(
            config,
            "acceptance_run",
            &format!("`{command}` exit {exit}"),
        );
        if result["exit_code"] == 0 {
            let deferred = defers_closing(config, dir)?;
            if deferred {
                closing::defer(dir, id)?;
            } else {
                super::tag::tag_deliverable(config, dir, &deliverable, abort_signal).await?;
                super::trim::trim_deliverable(config, dir, &deliverable, abort_signal).await?;
                summarize_deliverable(config, dir, &subject, false, abort_signal).await?;
            }
            finish_deliverable(dir, id, false)?;
            spawn_deferred_background(config, dir, &deliverable, deferred, abort_signal);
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

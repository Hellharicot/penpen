//! The review of a deliverable, and what corrects it.
use crate::base::AbortSignal;
use crate::base::icons::{COMMENT, OK, PAUSED};
use crate::domain::ui_port::{Eye, choose, edit_text, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::backlog::{Deliverable, load_backlog, load_deliverables};
use crate::infra::harness::board::folders::execution_file;
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::flow::gate::{open_document, read_label};

use anyhow::{Result, bail};
use serde_json::json;
use tokio::task::spawn_blocking;

use super::journal::note;
use super::turn::ask_agent;
use super::turn::run_pilot_turn;
use std::path::Path;

/// Starts the review of a built deliverable. Returns whether to go on.
pub(super) async fn start_review(config: &AppContext, dir: &Path, id: &str) -> Result<bool> {
    run::start_review(dir, id)?;
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenCare");
    let round = run::deliverable_run(dir, id)?.rejections + 1;
    note(config, "review_start", &format!("round {round}"));
    // Each review has its own tests, and its own conversation.
    crate::infra::harness::board::state::set_tester_ran_tests(dir, false)?;
    lead::forget_review(dir, id);
    Ok(true)
}

/// What the reviewer is given about the deliverable under review.
pub(super) fn review_subject(dir: &Path, id: &str) -> Result<lead::Subject> {
    let deliverables = load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == id).cloned() else {
        bail!("Deliverable `{id}` is no longer in `backlog.yaml`");
    };
    let objectives = crate::infra::harness::board::increments::specs_for(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        &deliverable.increment,
    )?;
    let objectives = objectives.objectives;
    let run = run::deliverable_run(dir, id)?;
    let mut subject = lead::Subject::review(&deliverable, &load_backlog(dir)?, &objectives, &run);
    subject.context += &describe_removals(dir, &deliverable, &deliverables)?;
    Ok(subject)
}

/// What a deliverable that removes objectives takes out: the objective as it was, and the
/// commits of the deliverable that built it, which stay as they are.
fn describe_removals(
    dir: &Path,
    deliverable: &Deliverable,
    deliverables: &[Deliverable],
) -> Result<String> {
    let mut text = String::new();
    for objective in &deliverable.removes {
        let built = deliverables
            .iter()
            .find(|d| d.id != deliverable.id && d.covers.contains(objective));
        let Some(built) = built else {
            continue;
        };
        let specs = crate::infra::harness::board::increments::specs_for(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            &built.increment,
        )?;
        let found = specs.objectives.iter().find(|v| v.id == *objective);
        let what = found.map_or(String::new(), |v| {
            format!(": given {}, when {}, then {}", v.given, v.when, v.then)
        });
        let built_run = run::deliverable_run(dir, &built.id)?;
        text += &format!(
            "\n## It removes {objective}\n\n{objective} was{what}. {} built it, in commits `{}` \
             to `{}`. Check that what they added for it is gone, and that nothing else \
             depended on it.\n",
            built.id, built_run.base, built_run.head
        );
    }
    Ok(text)
}

/// A turn of `_reviewer` on the deliverable. Returns whether to go on: not while it waits
/// for an answer of the user.
pub(super) async fn review_deliverable(
    config: &AppContext,
    dir: &Path,
    id: &str,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let subject = review_subject(dir, id)?;
    say!(Next, "PenCare reviews {id}");
    let message = format!(
        "Review the deliverable {id}, from the context above. Have the tester run one \
         end-to-end scenario per objective against the real deliverable. \
         Sort each finding carefully: a broken objective is a defect (`kind: \"objective\"`), \
         a failing existing repository test or architectural invariant is a blocking defect \
         (`kind: \"invariant\"`), and anything no objective states and no invariant forbids is a \
         non-blocking spec gap for the specifier. Write your review with \
         `write_review`, then give the verdict with `finish_review`: `APPROVED`, or \
         `CHANGES_REQUESTED` with the `defects`, and the `spec_gaps` either way."
    );
    let reviewed = run_reviewer_turn(config, dir, &subject, &message, abort_signal).await?;
    Ok(reviewed)
}

/// Returns whether the deliverable left its review: approved, or reopened.
pub(super) async fn run_reviewer_turn(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    message: &str,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let id = &subject.id;
    let mut message = message.to_string();
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenCare");
        let signal = abort_signal.clone();
        let reply = run_pilot_turn(config, signal, "PenCare", Some(subject), &message, false).await;
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenBuild");
        let Some(reply) = reply? else {
            bail!("interrupted (CTRL+C)");
        };
        let is_waiting = run::deliverable_run(dir, id)?.status == DeliverableStatus::Reviewing;
        if !is_waiting
            || crate::infra::harness::lane::current() != crate::infra::harness::lane::Lane::Build
        {
            break;
        }
        // In the background, its question waits for `:answer`.
        note(
            config,
            "review_waiting",
            "no verdict: the reviewer asks the user",
        );
        let question = format!("PenCare asks, on {id}:\n\n{}\n\nYour answer:", reply.trim());
        let answer = spawn_blocking(move || edit_text(&question, "")).await?;
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            break;
        };
        message = answer;
    }
    match run::deliverable_run(dir, id)?.status {
        DeliverableStatus::Reviewing => {
            note(
                config,
                "review_waiting",
                "no verdict: the reviewer waits for the user",
            );
            say!(Paused, "PenCare waits for you on {id}: type your answer.");
            Ok(false)
        }
        DeliverableStatus::Reviewed => {
            note(config, "review_approved", "");
            crate::domain::ui_port::mascot_say(
                Eye::Happy,
                OK,
                &format!("deliverable {id} reviewed."),
            );
            Ok(true)
        }
        _ => {
            let run = run::deliverable_run(dir, id)?;
            let detail = format!("rejection {}: {}", run.rejections, run.defects.join(" | "));
            note(config, "review_changes", &detail);
            say!(Next, "the review of {id} asks for changes.");
            Ok(true)
        }
    }
}

/// After a review that asked for changes, the backlogger writes corrective tasks, which the
/// user accepts. After `review_rounds` such reviews, the user decides. Returns whether to
/// go on.
pub(super) async fn correct_defects(
    config: &AppContext,
    dir: &Path,
    id: &str,
    run: &run::DeliverableRun,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    if run.defects.is_empty() {
        return Ok(true);
    }
    let defects = run
        .defects
        .iter()
        .map(|v| format!("- {v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let review_rounds = config.settings.harness_limits().review_rounds;
    if run.rejections >= review_rounds {
        let Some(_turn) = crate::infra::harness::runtime::turns::turn_async(&format!(
            "{id}: the reviews ask for changes"
        ))
        .await
        else {
            return Ok(false);
        };
        note(
            config,
            "limit_reached",
            &format!("review_rounds {review_rounds}"),
        );
        show!("{defects}");
        let title = format!(
            "{} reviews of {id} asked for changes. What do you want to do?",
            run.rejections
        );
        let review = crate::infra::harness::board::folders::review_file(id);
        let options = vec![
            format!("{COMMENT} Have corrective tasks written once more"),
            format!("{OK} Accept the deliverable as it is"),
            format!("{PAUSED} Stop here"),
            read_label(&review),
        ];
        let picked = loop {
            let (title, options) = (title.clone(), options.clone());
            match spawn_blocking(move || choose(&title, &options)).await? {
                Some(3) => open_document(&config.settings, dir, &review).await,
                picked => break picked,
            }
        };
        let choice = match picked {
            Some(0) => "corrective tasks once more",
            Some(1) => "accept as it is",
            _ => "stop",
        };
        note(config, "user_decision", choice);
        match picked {
            Some(0) => {}
            Some(1) => {
                run::accept_after_review(dir, id)?;
                crate::domain::ui_port::mascot_say(
                    Eye::Happy,
                    OK,
                    &format!("deliverable {id} accepted."),
                );
                return Ok(true);
            }
            _ => {
                crate::infra::harness::runtime::build::stopped_on(id);
                say!(Paused, "stopped on {id} — `:resume` goes on.");
                return Ok(false);
            }
        }
    }
    say!(Next, "PenShip writes corrective tasks for {id}");
    let question = corrections_request(id, &run.defects, &defects);
    let args = json!({"deliverable": id, "question": question});
    let count = |dir: &Path| -> Result<usize> {
        Ok(load_backlog(dir)?
            .iter()
            .filter(|t| t.deliverable == id)
            .count())
    };
    let before = count(dir)?;
    ask_agent(config, "dispatch_penship", &args, abort_signal).await?;
    let added = count(dir)?.saturating_sub(before);
    note(config, "corrective_tasks", &format!("{added} added"));
    run::clear_defects(dir, id)?;
    lead::tell(
        dir,
        id,
        &format!("The review asked for changes:\n\n{defects}"),
    );
    // Its summary is written again, with the corrective tasks.
    let summary = dir.join(execution_file(id));
    if summary.exists() {
        std::fs::remove_file(&summary)?;
    }
    Ok(true)
}

/// What `PenShip` is asked, whether a review found them or the final checks did.
fn corrections_request(id: &str, found: &[String], defects: &str) -> String {
    crate::infra::harness::agents::control::check_corrections_request(id, found).unwrap_or_else(
        || {
            format!(
                "The review of {id} found these defects, each against one of its objectives:\n\n\
         {defects}\n\nAdd to {id} the corrective tasks that fix them, each with a success \
         command that fails until it is fixed. The review that found them is in its folder, \
         and the code of {id} is already there: change only what the defects need."
            )
        },
    )
}

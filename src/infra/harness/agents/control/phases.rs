use super::types::{AUDIT_VERDICTS, REVIEW_VERDICTS, validate_verdict};
use crate::infra::harness::board::state::{Phase, Status};
use crate::infra::harness::board::transitions::update_state_typed;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// Locks nothing: the user does.
pub fn finish_specs(dir: &Path) -> Result<()> {
    if crate::infra::harness::board::specs::load_specs(dir)?
        .objectives
        .is_empty()
    {
        bail!("`finish_specs` rejected: `specs.toml` has no objective yet");
    }
    crate::infra::harness::board::stories::validate_stories_cover_specs(dir)?;
    crate::infra::harness::runtime::routing::set_specs_finished(true);
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(())
}

pub fn finish_audit(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &AUDIT_VERDICTS, "finish_audit")?;
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "audit.md",
        &[("verdict", verdict)],
    )?;
    // A new verdict is a new question for the user.
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(Vec::new())
}

pub fn finish_review(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "review.md",
        &[("verdict", verdict)],
    )?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(Vec::new())
}

/// Set by the planner, it unlocks `add_task`. Requires a non-empty `architecture.md`.
pub fn finish_architecture(dir: &Path) -> Result<Vec<Phase>> {
    let path = crate::infra::harness::board::increments::document_path(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
    );
    if !path.exists() {
        bail!("`finish_architecture` requires `architecture.md` to have been created (Phase 3)");
    }
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("Unable to read `{}`", path.display()))?;
    if body.trim().is_empty() {
        bail!(
            "`finish_architecture` requires a non-empty `architecture.md` — call `write_architecture` first"
        );
    }
    if path != dir.join("architecture.md") {
        let user_edited = dir.join("architecture.md").exists()
            && crate::infra::harness::board::state::changed_files(dir)?
                .iter()
                .any(|file| file == "architecture.md");
        if !user_edited {
            crate::infra::harness::board::copies::write_document(dir, "architecture.md", &body)?;
            crate::infra::harness::board::state::record_checksum(dir, "architecture.md")?;
        }
    }
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
        &[("status", "APPROVED")],
    )?;
    Ok(Vec::new())
}

pub fn architecture_approved(dir: &Path) -> Result<bool> {
    let state = crate::infra::harness::board::state::simple_state(dir, "architecture.md")?;
    Ok(state.status == Some(Status::Approved))
}

/// Whether `architecture.md` is approved globally OR already snapshotted for the increment
/// owning `deliverable_id` (so Build-lane backlogger edits on an already-planned increment
/// are never blocked after `open_next_increment` resets global `architecture: DRAFT`).
pub fn architecture_approved_for_deliverable(dir: &Path, deliverable_id: &str) -> Result<bool> {
    if architecture_approved(dir)? {
        return Ok(true);
    }
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == deliverable_id) else {
        return Ok(false);
    };
    if deliverable.increment.is_empty() {
        return Ok(false);
    }
    Ok(
        crate::infra::harness::board::increments::increment_folder(dir, &deliverable.increment)
            .join("architecture.md")
            .is_file(),
    )
}

/// Whether `architecture.md` is approved globally or for the deliverable owning `task_id`.
pub fn architecture_approved_for_task(dir: &Path, task_id: &str) -> Result<bool> {
    if architecture_approved(dir)? {
        return Ok(true);
    }
    let Ok(task) = crate::infra::harness::board::backlog::read_task(dir, task_id) else {
        return Ok(false);
    };
    architecture_approved_for_deliverable(dir, &task.deliverable)
}

/// Requires `architecture: APPROVED` (globally or on the deliverable's planned increment).
pub fn add_task(
    dir: &Path,
    deliverable: &str,
    task: crate::infra::harness::board::backlog::PlannedTask,
) -> Result<String> {
    if !architecture_approved_for_deliverable(dir, deliverable)? {
        bail!(
            "`add_task` locked: requires `architecture: APPROVED` in `state.json` (call `finish_architecture` after `write_architecture`)"
        );
    }
    crate::infra::harness::board::backlog::add_task(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        deliverable,
        task,
    )
}

#[cfg(test)]
pub(super) fn backlog_approved(dir: &Path) -> Result<bool> {
    let state = crate::infra::harness::board::state::simple_state(dir, "backlog.toml")?;
    Ok(state.status == Some(Status::Approved))
}

/// Requires `specs: LOCKED`, `gate: APPROVED` (the audit verdict is not enough),
/// `architecture: APPROVED`, and a plan that [`check_plan`] accepts: deliverables covering
/// every objective of `specs.toml`, each with tasks covering its own.
///
/// [`check_plan`]: crate::infra::harness::board::backlog::check_plan
pub fn finish_backlog(dir: &Path) -> Result<Vec<Phase>> {
    let _backlog =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::BACKLOG);
    let _specs =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let _stories =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    let errors = {
        let _state =
            crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
        let _increments = crate::infra::harness::board::lock::hold(
            &crate::infra::harness::board::lock::INCREMENTS,
        );
        let _run =
            crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
        let spec = crate::infra::harness::board::state::spec_state(dir)?;
        if spec.status != Some(Status::Locked) {
            bail!("`finish_backlog` locked: requires `specs: LOCKED` in `state.json`");
        }
        let audit = crate::infra::harness::board::state::audit_state(dir)?;
        if !audit.gate.is_some_and(|v| v.is_passed()) {
            bail!(
                "`finish_backlog` locked: requires `gate: APPROVED` or `SKIPPED` in `state.json` (never `audit: APPROVED` — audit GO+APPROVED is not enough)"
            );
        }
        if !architecture_approved(dir)? {
            bail!(
                "`finish_backlog` locked: requires `architecture: APPROVED` in `state.json` (call `finish_architecture` after `write_architecture`)"
            );
        }
        let actor = crate::infra::harness::runtime::actor::capture();
        let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
        let specs = crate::infra::harness::board::increments::current_specs(&actor, dir)?;
        let objectives: Vec<String> = specs.objectives.into_iter().map(|v| v.id).collect();
        let approval_id = crate::infra::harness::board::increments::planning_id(&actor, dir)?;
        let deliverable_runs = crate::infra::harness::board::run::load_deliverable_runs(dir)?;
        let task_runs = crate::infra::harness::board::run::load_runs(dir)?;
        let mut errors = crate::infra::harness::board::backlog::check_plan_with_status(
            &deliverables,
            &objectives,
            &deliverable_runs,
            &task_runs,
        );
        let current_increment = match approval_id.as_deref() {
            Some(id) => {
                let increment = crate::infra::harness::board::increments::get(dir, id)?;
                if increment.planned {
                    bail!(
                        "Increment `{}` is already approved and frozen",
                        increment.id
                    );
                }
                errors.extend(crate::infra::harness::board::backlog::check_increment(
                    &deliverables,
                    &increment,
                    &deliverable_runs,
                ));
                Some(increment)
            }
            None => None,
        };
        let stories = crate::infra::harness::board::increments::current_stories(&actor, dir)?;
        errors.extend(crate::infra::harness::board::backlog::check_stories_plan(
            &deliverables,
            &stories.stories,
            &deliverable_runs,
            approval_id.as_deref(),
            current_increment.as_ref(),
        ));
        errors
    };
    if !errors.is_empty() {
        bail!(
            "`finish_backlog` rejected, the plan in `backlog.toml` is not complete:\n- {}",
            errors.join("\n- ")
        );
    }
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "backlog.toml",
        &[("status", "APPROVED")],
    )?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(Vec::new())
}

tokio::task_local! {
    static SUMMARIZED: String;
}

/// Runs `turn`, in which the lead sums up the deliverable `id`, maybe once others are built.
pub async fn summarizing<F: std::future::Future>(id: &str, turn: F) -> F::Output {
    SUMMARIZED.scope(id.to_string(), turn).await
}

/// The deliverable currently being summed up inside [`summarizing`], if any.
pub fn summarized_deliverable() -> Option<String> {
    SUMMARIZED.try_with(Clone::clone).ok()
}

/// Written by the lead once the deliverable, by default the one that is building, has passed
/// its acceptance, or the user accepted it. Returns the file it went to.
pub fn finish_execution(dir: &Path, summary: &str) -> Result<String> {
    if summary.trim().is_empty() {
        bail!("`summary` is empty: write the summary of the deliverable, for the reviewer");
    }
    let id = match summarized_deliverable() {
        Some(id) => id,
        None => crate::infra::harness::board::run::building_deliverable(dir)?
            .context("`finish_execution` rejected: no deliverable is being built")?,
    };
    let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
    let pending: Vec<&str> = tasks
        .iter()
        .filter(|t| t.deliverable == id && !t.status().is_closed())
        .map(|t| t.id.as_str())
        .collect();
    if !pending.is_empty() {
        bail!(
            "`finish_execution` rejected: tasks of {id} still to finish: {}",
            pending.join(", ")
        );
    }
    let file = crate::infra::harness::board::folders::execution_file(&id);
    std::fs::create_dir_all(
        dir.join(crate::infra::harness::board::folders::deliverable_folder(
            &id,
        )),
    )?;
    crate::infra::harness::board::state::write_body(dir, &file, summary)?;
    Ok(file)
}

/// Each deliverable is built or accepted, with its summary: the review can start.
#[cfg(test)]
pub fn execution_approved(dir: &Path) -> Result<bool> {
    if !crate::infra::harness::board::backlog::all_deliverables_finished(dir)? {
        return Ok(false);
    }
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let has_summary = |id: &str| {
        dir.join(crate::infra::harness::board::folders::execution_file(id))
            .exists()
    };
    Ok(deliverables.iter().all(|d| has_summary(&d.id)))
}

use super::checks::{StoryLinkTarget, check_deliverable_ready, check_deliverable_story_link};
use super::store::{load_backlog, load_deliverables, save_deliverables};
use super::types::{Deliverable, DeliverableChange, clean_exploration_names, default_commit_type};
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::{DeliverableStatus, TaskStatus};
use crate::infra::harness::lane::Actor;
use anyhow::{Result, bail};
use std::path::Path;

pub(super) fn id_max(prefix: &str, ids: impl Iterator<Item = String>) -> u64 {
    ids.filter_map(|id| id.strip_prefix(prefix).and_then(|r| r.parse::<u64>().ok()))
        .max()
        .unwrap_or(0)
}

pub(super) struct MutationLocks {
    _backlog: crate::infra::harness::board::lock::Guard,
    _specs: crate::infra::harness::board::lock::Guard,
    _stories: crate::infra::harness::board::lock::Guard,
    _state: crate::infra::harness::board::lock::Guard,
    _increments: crate::infra::harness::board::lock::Guard,
    _run: crate::infra::harness::board::lock::Guard,
}

/// One consistent order for plan mutation and checksum/increment/run updates.
pub(super) fn mutation_locks() -> MutationLocks {
    let backlog =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::BACKLOG);
    let specs =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let stories =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    let state =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
    let increments =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    let run = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    MutationLocks {
        _backlog: backlog,
        _specs: specs,
        _stories: stories,
        _state: state,
        _increments: increments,
        _run: run,
    }
}

pub(super) fn ensure_plan_target(
    actor: &Actor,
    dir: &Path,
    id: &str,
    status: crate::infra::harness::board::run::DeliverableStatus,
) -> Result<()> {
    match actor.lane {
        crate::infra::harness::lane::Lane::Plan => {
            if !matches!(
                status,
                DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
            ) {
                bail!(
                    "Deliverable `{id}` is {}: active or completed Build work is frozen; create follow-up work in the new increment",
                    status.as_str()
                );
            }
        }
        crate::infra::harness::lane::Lane::Build => {
            if matches!(
                status,
                DeliverableStatus::Drafting
                    | DeliverableStatus::Stale
                    | DeliverableStatus::Superseded
            ) {
                bail!(
                    "Deliverable `{id}` is {}: Build cannot mutate deliverables owned by Plan",
                    status.as_str()
                );
            }
            if let Some(active) = crate::infra::harness::board::run::building_deliverable(dir)?
                && active != id
            {
                bail!("Deliverable `{id}` is not the active Build deliverable (`{active}`)");
            }
        }
        crate::infra::harness::lane::Lane::Design => {}
    }
    Ok(())
}

pub(super) fn ensure_supersensible(
    actor: &Actor,
    dir: &Path,
    id: &str,
    status: crate::infra::harness::board::run::DeliverableStatus,
) -> Result<()> {
    if status == DeliverableStatus::Superseded
        && actor.lane != crate::infra::harness::lane::Lane::Build
    {
        return Ok(());
    }
    ensure_plan_target(actor, dir, id, status)?;
    if !matches!(
        status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` is {}: only drafting, planned, or stale work can be superseded",
            status.as_str()
        );
    }
    Ok(())
}

fn ensure_new_increment(actor: &Actor, increment: &str) -> Result<()> {
    if actor.lane == crate::infra::harness::lane::Lane::Plan
        && let Some(active) = actor.planning.as_deref()
        && active != increment
    {
        bail!("New deliverables belong to {active}, not {increment}");
    }
    Ok(())
}

pub(super) fn deliverable_mut<'a>(
    deliverables: &'a mut [Deliverable],
    id: &str,
) -> Result<&'a mut Deliverable> {
    let found = deliverables.iter_mut().find(|d| d.id == id);
    found.ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.toml`"))
}

fn check_deliverable_dependencies(
    dir: &Path,
    deliverables: &[Deliverable],
    id: &str,
    depends_on: &[String],
) -> Result<()> {
    for dep in depends_on {
        if dep == id {
            bail!("Deliverable `{id}` cannot depend on itself");
        }
        if !deliverables.iter().any(|d| d.id == *dep) {
            bail!("Deliverable `{dep}` not found in `backlog.toml`");
        }
        if run::deliverable_run(dir, dep)?.status.is_superseded() {
            bail!("Deliverable `{dep}` is superseded and cannot satisfy a dependency");
        }
    }
    Ok(())
}

/// Returns the id it gets. `deliverable.id` and `deliverable.tasks` are ignored: the
/// backlogger adds the tasks.
pub fn add_deliverable(actor: &Actor, dir: &Path, deliverable: Deliverable) -> Result<String> {
    add_deliverable_inner(actor, dir, deliverable, true)
}

/// Harness-owned follow-up work, assigned explicitly to its new increment.
pub fn add_followup_deliverable(
    actor: &Actor,
    dir: &Path,
    mut deliverable: Deliverable,
    increment: String,
) -> Result<String> {
    deliverable.increment = increment;
    add_deliverable_inner(actor, dir, deliverable, false)
}

fn parse_deliverable_commit_type(value: &str) -> Result<String> {
    let commit_type = crate::domain::harness::commit::CommitType::parse(value)?;
    if commit_type == crate::domain::harness::commit::CommitType::Test {
        bail!(
            "`type` cannot be `test`: tests accompany a deliverable rather than being one on their own"
        );
    }
    Ok(commit_type.as_str().to_string())
}

fn add_deliverable_inner(
    actor: &Actor,
    dir: &Path,
    deliverable: Deliverable,
    check_owner: bool,
) -> Result<String> {
    let _locks = mutation_locks();
    if deliverable.title.trim().is_empty() {
        bail!("`add_deliverable` requires a non-empty `title`");
    }
    if deliverable.acceptance_command().is_empty() {
        bail!("`add_deliverable` requires an `acceptance` command");
    }
    let commit_type = match deliverable.commit_type.trim() {
        "" => default_commit_type(),
        value => parse_deliverable_commit_type(value)?,
    };
    // The increment being planned, unless the harness gives one: agents cannot.
    let increment = match deliverable.increment.is_empty() {
        true => {
            crate::infra::harness::board::increments::planning_id(actor, dir)?.unwrap_or_default()
        }
        false => deliverable.increment.clone(),
    };
    if check_owner {
        ensure_new_increment(actor, &increment)?;
    }
    let deliverable = Deliverable {
        commit_type,
        scope: deliverable.scope.trim().to_string(),
        story: deliverable.story.trim().to_string(),
        followup: !check_owner,
        explorations: clean_exploration_names(deliverable.explorations)?,
        increment,
        planned_at: crate::infra::sys::git::head_commit(),
        ..deliverable
    };
    let mut deliverables = load_deliverables(dir)?;
    if check_owner {
        let deliverable_runs = run::load_deliverable_runs(dir)?;
        let stories = crate::infra::harness::board::increments::stories_for(
            actor,
            dir,
            &deliverable.increment,
        )?;
        let current_increment = if deliverable.increment.is_empty() {
            None
        } else {
            Some(crate::infra::harness::board::increments::get(
                dir,
                &deliverable.increment,
            )?)
        };
        check_deliverable_story_link(
            StoryLinkTarget {
                story_id: &deliverable.story,
                covers: &deliverable.covers,
                removes: &deliverable.removes,
                increment: &deliverable.increment,
                editing_id: None,
                current_increment: current_increment.as_ref(),
            },
            &stories.stories,
            &deliverables,
            &deliverable_runs,
        )?;
    }
    let id = run::allocate_deliverable_id(
        dir,
        id_max("D-", deliverables.iter().map(|d| d.id.clone())),
        |id| check_deliverable_dependencies(dir, &deliverables, id, &deliverable.depends_on),
    )?;
    deliverables.push(Deliverable {
        id: id.clone(),
        tasks: Vec::new(),
        ..deliverable
    });
    save_deliverables(dir, &deliverables)?;
    if actor.lane == crate::infra::harness::lane::Lane::Plan {
        run::set_deliverable_drafting(dir, &id)?;
    }
    Ok(id)
}

fn validate_deliverable_story_update(
    actor: &crate::infra::harness::lane::Actor,
    dir: &Path,
    id: &str,
    next_increment: &str,
    change: &DeliverableChange,
    deliverables: &[Deliverable],
    deliverable_runs: &std::collections::BTreeMap<String, run::DeliverableRun>,
) -> Result<()> {
    let current = deliverables
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.toml`"))?;
    let next_story = change
        .story
        .as_deref()
        .map(str::trim)
        .unwrap_or(current.story.as_str());
    let next_covers = change.covers.as_deref().unwrap_or(&current.covers);
    let next_removes = change.removes.as_deref().unwrap_or(&current.removes);
    let stories =
        crate::infra::harness::board::increments::stories_for(actor, dir, next_increment)?;
    let current_increment = if next_increment.is_empty() {
        None
    } else {
        Some(crate::infra::harness::board::increments::get(
            dir,
            next_increment,
        )?)
    };
    check_deliverable_story_link(
        StoryLinkTarget {
            story_id: next_story,
            covers: next_covers,
            removes: next_removes,
            increment: next_increment,
            editing_id: Some(id),
            current_increment: current_increment.as_ref(),
        },
        &stories.stories,
        deliverables,
        deliverable_runs,
    )
}

pub fn update_deliverable(
    actor: &Actor,
    dir: &Path,
    id: &str,
    change: DeliverableChange,
) -> Result<()> {
    let _locks = mutation_locks();
    let deliverable_runs = run::load_deliverable_runs(dir)?;
    let status = deliverable_runs
        .get(id)
        .map(|v| v.status)
        .unwrap_or_default();
    ensure_plan_target(actor, dir, id, status)?;
    let mut deliverables = load_deliverables(dir)?;
    let is_followup = deliverables
        .iter()
        .find(|d| d.id == id)
        .is_some_and(|d| d.followup);
    if let Some(depends_on) = &change.depends_on {
        check_deliverable_dependencies(dir, &deliverables, id, depends_on)?;
    }
    let replanning = matches!(
        status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
    ) && actor.lane != crate::infra::harness::lane::Lane::Build;
    let next_increment = if replanning {
        crate::infra::harness::board::increments::planning_id(actor, dir)?.unwrap_or_default()
    } else {
        deliverables
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.increment.clone())
            .unwrap_or_default()
    };
    let should_check_story = (replanning
        || change.story.is_some()
        || change.covers.is_some()
        || change.removes.is_some())
        && (!is_followup || change.story.is_some());
    if should_check_story {
        validate_deliverable_story_update(
            actor,
            dir,
            id,
            &next_increment,
            &change,
            &deliverables,
            &deliverable_runs,
        )?;
    }
    let deliverable = deliverable_mut(&mut deliverables, id)?;
    if let Some(title) = change.title.filter(|v| !v.trim().is_empty()) {
        deliverable.title = title;
    }
    if let Some(description) = change.description {
        deliverable.description = description;
    }
    if let Some(story) = change.story {
        deliverable.story = story.trim().to_string();
    }
    if let Some(covers) = change.covers {
        deliverable.covers = covers;
    }
    if let Some(depends_on) = change.depends_on {
        deliverable.depends_on = depends_on;
    }
    if let Some(explorations) = change.explorations {
        deliverable.explorations = clean_exploration_names(explorations)?;
    }
    if let Some(value) = change.commit_type.filter(|v| !v.trim().is_empty()) {
        deliverable.commit_type = parse_deliverable_commit_type(value.trim())?;
    }
    if let Some(scope) = change.scope {
        deliverable.scope = scope.trim().to_string();
    }
    if let Some(removes) = change.removes {
        deliverable.removes = removes;
    }
    // Plan and direct planning callers replan; Build preserves ownership.
    if replanning {
        deliverable.increment = next_increment;
        deliverable.planned_at = crate::infra::sys::git::head_commit();
        if actor.lane == crate::infra::harness::lane::Lane::Plan {
            run::set_deliverable_drafting(dir, id)?;
        } else {
            run::refresh(dir, id)?;
        }
    }
    let mut event = None;
    let acceptance = change.acceptance.map(|v| v.trim().to_string());
    if let Some(acceptance) = acceptance.filter(|v| !v.is_empty() && *v != deliverable.acceptance) {
        event = Some(format!(
            "acceptance `{}` -> `{acceptance}`",
            deliverable.acceptance
        ));
        deliverable.acceptance = acceptance;
    }
    save_deliverables(dir, &deliverables)?;
    match event {
        Some(event) => run::record_deliverable(dir, id, &event),
        None => Ok(()),
    }
}

/// Releases a drafted deliverable so Build can pick it up immediately without waiting for
/// the rest of the increment's deliverables.
pub fn release_deliverable(
    actor: &crate::infra::harness::lane::Actor,
    dir: &Path,
    id: &str,
    build_running: &dyn Fn() -> bool,
) -> Result<()> {
    let _locks = mutation_locks();
    let mut deliverables = load_deliverables(dir)?;
    let deliverable_runs = run::load_deliverable_runs(dir)?;
    let task_runs = run::load_runs(dir)?;
    let deliverable = deliverables
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.toml`"))?;
    let status = deliverable_runs
        .get(id)
        .map(|v| v.status)
        .unwrap_or_default();
    let story_error = if deliverable.followup {
        None
    } else {
        let stories = crate::infra::harness::board::increments::stories_for(
            actor,
            dir,
            &deliverable.increment,
        )?;
        let current_increment = if deliverable.increment.is_empty() {
            None
        } else {
            Some(crate::infra::harness::board::increments::get(
                dir,
                &deliverable.increment,
            )?)
        };
        check_deliverable_story_link(
            StoryLinkTarget {
                story_id: &deliverable.story,
                covers: &deliverable.covers,
                removes: &deliverable.removes,
                increment: &deliverable.increment,
                editing_id: Some(id),
                current_increment: current_increment.as_ref(),
            },
            &stories.stories,
            &deliverables,
            &deliverable_runs,
        )
        .err()
        .map(|e| e.to_string())
    };
    if status == DeliverableStatus::Planned {
        let mut errors =
            check_deliverable_ready(&deliverables, deliverable, &deliverable_runs, &task_runs);
        if let Some(err) = story_error {
            errors.push(err);
        }
        if !errors.is_empty() {
            bail!(
                "`release_deliverable` rejected for `{id}`:\n- {}",
                errors.join("\n- ")
            );
        }
        return Ok(());
    }
    if status != DeliverableStatus::Drafting {
        bail!(
            "Deliverable `{id}` is {}: only a drafting deliverable can be released (call `update_deliverable` first if it is stale)",
            status.as_str()
        );
    }
    let mut errors =
        check_deliverable_ready(&deliverables, deliverable, &deliverable_runs, &task_runs);
    if let Some(err) = story_error {
        errors.push(err);
    }
    if !errors.is_empty() {
        bail!(
            "`release_deliverable` rejected for `{id}`:\n- {}",
            errors.join("\n- ")
        );
    }
    let deliverable = deliverable_mut(&mut deliverables, id)?;
    deliverable.planned_at = crate::infra::sys::git::head_commit();
    save_deliverables(dir, &deliverables)?;
    run::release_deliverable(dir, id)?;
    if !build_running()
        && dir.join("review.md").exists()
        && crate::infra::harness::board::state::simple_state(dir, "review.md")?.verdict
            != Some(crate::infra::harness::board::state::Verdict::Pending)
    {
        crate::infra::harness::board::state::set_state(
            dir,
            "review.md",
            &[("verdict", "PENDING")],
        )?;
    }
    Ok(())
}

/// Supersedes a not-started deliverable and its pending tasks, preserving every entry.
pub fn remove_deliverable(actor: &Actor, dir: &Path, id: &str) -> Result<()> {
    let _locks = mutation_locks();
    let deliverables = load_deliverables(dir)?;
    let deliverable = deliverables
        .iter()
        .find(|d| d.id == id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.toml`"))?;
    let status = run::deliverable_run(dir, id)?.status;
    ensure_supersensible(actor, dir, id, status)?;
    let tasks = load_backlog(dir)?;
    if let Some(task) = tasks
        .iter()
        .find(|t| t.deliverable == id && t.status().is_closed() && !t.status().is_superseded())
    {
        bail!(
            "Deliverable `{id}` locked: its task `{}` is `{}`, supersession forbidden",
            task.id,
            task.status().as_str()
        );
    }
    for task in &deliverable.tasks {
        if run::task_run(dir, &task.id)?.status == TaskStatus::Pending {
            run::supersede_task(dir, &task.id)?;
        }
    }
    run::supersede_deliverable(dir, id)
}

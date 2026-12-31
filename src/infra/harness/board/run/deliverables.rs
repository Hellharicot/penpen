use super::types::{DeliverableRun, DeliverableStatus, id_number, load, save};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

/// Allocates a deliverable ID above both the persistent serial and every retained ID.
pub fn allocate_deliverable_id(
    dir: &Path,
    minimum: u64,
    validate: impl FnOnce(&str) -> Result<()>,
) -> Result<String> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let retained = run
        .deliverables
        .keys()
        .map(|id| id_number("D-", id))
        .max()
        .unwrap_or(0);
    run.deliverable_serial = run.deliverable_serial.max(minimum).max(retained) + 1;
    let id = format!("D-{}", run.deliverable_serial);
    validate(&id)?;
    save(dir, &run)?;
    Ok(id)
}

/// Marks a not-started deliverable as replaced, preserving its plan and history.
pub fn supersede_deliverable(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status == DeliverableStatus::Superseded {
        return Ok(());
    }
    if !matches!(
        deliverable.status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` is {}: only drafting, planned, or stale work can be superseded",
            deliverable.status.as_str()
        );
    }
    deliverable.status = DeliverableStatus::Superseded;
    deliverable.history.push("superseded".to_string());
    save(dir, &run)
}

/// Marks a deliverable as drafting so Build cannot pick it up while Plan edits it.
pub fn set_deliverable_drafting(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status == DeliverableStatus::Drafting {
        return Ok(());
    }
    if !matches!(
        deliverable.status,
        DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` is {}: only planned or stale work can return to drafting",
            deliverable.status.as_str()
        );
    }
    deliverable.status = DeliverableStatus::Drafting;
    deliverable.history.push("status -> drafting".to_string());
    save(dir, &run)
}

/// Releases a drafted deliverable to Build (`drafting` -> `planned`).
pub fn release_deliverable(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let Some(deliverable) = run.deliverables.get_mut(id) else {
        bail!("Deliverable `{id}` has no run entry to release");
    };
    match deliverable.status {
        DeliverableStatus::Planned => Ok(()),
        DeliverableStatus::Drafting => {
            deliverable.status = DeliverableStatus::Planned;
            deliverable.history.push("status -> planned".to_string());
            save(dir, &run)
        }
        other => bail!(
            "Deliverable `{id}` is {}: only a drafting deliverable can be released",
            other.as_str()
        ),
    }
}

/// A planned or drafting deliverable whose objectives changed in a new increment: it is planned again.
pub fn mark_stale(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if !matches!(
        deliverable.status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned
    ) {
        return Ok(());
    }
    deliverable.status = DeliverableStatus::Stale;
    deliverable.history.push("status -> stale".to_string());
    save(dir, &run)
}

/// Planned again, from the current increment.
pub fn set_changed_since_plan(dir: &Path, id: &str, files: &[String]) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.changed_since_plan = files.to_vec();
    save(dir, &run)
}

pub fn refresh(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let Some(deliverable) = run.deliverables.get_mut(id) else {
        return Ok(());
    };
    if deliverable.status != DeliverableStatus::Stale {
        return Ok(());
    }
    deliverable.status = DeliverableStatus::Planned;
    deliverable.history.push("status -> planned".to_string());
    save(dir, &run)
}

/// Every deliverable, by id. One the harness never started is missing, and is planned.
pub fn load_deliverable_runs(dir: &Path) -> Result<BTreeMap<String, DeliverableRun>> {
    Ok(load(dir)?.deliverables)
}

pub fn deliverable_run(dir: &Path, id: &str) -> Result<DeliverableRun> {
    Ok(load(dir)?.deliverables.remove(id).unwrap_or_default())
}

/// Starts it from `base` unless Plan reclaimed/superseded it before Build locked `RUN`.
/// Returns `Ok(false)` when Plan moved it to `drafting`/`stale`/`superseded` in the meantime.
pub fn try_start_deliverable(dir: &Path, id: &str, base: &str) -> Result<bool> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    match deliverable.status {
        DeliverableStatus::Building => return Ok(true),
        DeliverableStatus::Planned => {}
        DeliverableStatus::Drafting | DeliverableStatus::Stale | DeliverableStatus::Superseded => {
            return Ok(false);
        }
        finished => bail!("Deliverable `{id}` is already {}", finished.as_str()),
    }
    deliverable.status = DeliverableStatus::Building;
    deliverable.base = base.to_string();
    deliverable.history.push("status -> building".to_string());
    save(dir, &run)?;
    Ok(true)
}

/// Starts it from `base`, unless it had already started: its changes go on from there.
#[cfg(test)]
pub fn start_deliverable(dir: &Path, id: &str, base: &str) -> Result<()> {
    if !try_start_deliverable(dir, id, base)? {
        let status = deliverable_run(dir, id)?.status;
        bail!("Deliverable `{id}` is already {}", status.as_str());
    }
    Ok(())
}

fn set_deliverable_status(
    dir: &Path,
    id: &str,
    from: DeliverableStatus,
    to: DeliverableStatus,
    change: impl FnOnce(&mut DeliverableRun),
) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status != from {
        bail!(
            "Deliverable `{id}` is {}: only one that is {} can become {}",
            deliverable.status.as_str(),
            from.as_str(),
            to.as_str()
        );
    }
    deliverable.status = to;
    change(deliverable);
    deliverable
        .history
        .push(format!("status -> {}", to.as_str()));
    save(dir, &run)
}

/// Its acceptance passed or, when `accepted`, the user accepted it without it. `head` is the
/// commit its changes end on.
pub fn finish_deliverable(dir: &Path, id: &str, accepted: bool, head: &str) -> Result<()> {
    set_deliverable_status(
        dir,
        id,
        DeliverableStatus::Building,
        DeliverableStatus::Built,
        |v| {
            v.accepted |= accepted;
            v.head = head.to_string();
        },
    )
}

/// Finishes a built deliverable without running a per-deliverable review: it becomes
/// `done` (never `reviewed`), so commits honestly record that no deliverable review ran.
pub fn finish_without_review(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Built, DeliverableStatus::Done);
    set_deliverable_status(dir, id, from, to, |_| {})
}

pub fn start_review(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Built, DeliverableStatus::Reviewing);
    set_deliverable_status(dir, id, from, to, |_| {})
}

/// Approved: what depends on it can start.
pub fn approve_deliverable(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Reviewing, DeliverableStatus::Reviewed);
    set_deliverable_status(dir, id, from, to, |_| {})
}

/// The review asked for changes: it is built again, with corrective tasks for `defects`,
/// from where it was. Returns how many reviews asked for changes so far.
pub fn reopen_deliverable(dir: &Path, id: &str, defects: &[String]) -> Result<usize> {
    let (from, to) = (DeliverableStatus::Reviewing, DeliverableStatus::Building);
    set_deliverable_status(dir, id, from, to, |v| {
        v.rejections += 1;
        v.defects = defects.to_vec();
    })?;
    Ok(deliverable_run(dir, id)?.rejections)
}

/// Built, then reviewed and approved, as the harness would have done it.
#[cfg(test)]
pub fn build_and_approve(dir: &Path, id: &str) -> Result<()> {
    finish_deliverable(dir, id, false, "head")?;
    start_review(dir, id)?;
    approve_deliverable(dir, id)
}

/// The corrective deliverable that a final review asked for: it starts building from
/// Records correction metadata while the deliverable stays planned for a future lease.
pub fn plan_corrections(dir: &Path, id: &str, base: &str, defects: &[String]) -> Result<usize> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.final_rejections += 1;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.base = base.to_string();
    deliverable.defects = defects.to_vec();
    save(dir, &run)?;
    Ok(run.final_rejections)
}

pub fn integrated(dir: &Path) -> Result<String> {
    Ok(load(dir)?.integrated)
}

pub fn set_integrated(dir: &Path, commit: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.integrated = commit.to_string();
    save(dir, &run)
}

/// The fields a merge changes, saved without freezing unrelated task/deliverable updates.
pub struct IntegrationBackup {
    integrated: String,
    merged: BTreeMap<String, bool>,
}

pub fn backup_integration(dir: &Path) -> Result<IntegrationBackup> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let run = load(dir)?;
    Ok(IntegrationBackup {
        integrated: run.integrated,
        merged: run
            .deliverables
            .into_iter()
            .map(|(id, deliverable)| (id, deliverable.merged))
            .collect(),
    })
}

/// Restores only the merge fields, under RUN, preserving updates made while Git was busy.
pub fn restore_integration(dir: &Path, backup: &IntegrationBackup) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.integrated = backup.integrated.clone();
    for (id, merged) in &backup.merged {
        if let Some(deliverable) = run.deliverables.get_mut(id) {
            deliverable.merged = *merged;
        }
    }
    save(dir, &run)
}

/// Each reviewed deliverable not merged yet: a merge carries them all. Returns them.
pub fn mark_merged(dir: &Path) -> Result<Vec<String>> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let mut merged = vec![];
    for (id, deliverable) in run.deliverables.iter_mut() {
        if deliverable.status.is_finished() && !deliverable.merged {
            deliverable.merged = true;
            deliverable.history.push("merged".to_string());
            merged.push(id.clone());
        }
    }
    save(dir, &run)?;
    Ok(merged)
}

pub fn final_rejections(dir: &Path) -> Result<usize> {
    Ok(load(dir)?.final_rejections)
}

pub fn final_reviewed(dir: &Path) -> Result<String> {
    Ok(load(dir)?.final_reviewed)
}

pub fn set_final_reviewed(dir: &Path, commit: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.final_reviewed = commit.to_string();
    save(dir, &run)
}

pub fn final_review_base(dir: &Path) -> Result<String> {
    Ok(load(dir)?.final_review_base)
}

pub fn set_final_review_base(dir: &Path, commit: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.final_review_base = commit.to_string();
    save(dir, &run)
}

pub fn set_closing(dir: &Path, id: &str, closing: bool) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.deliverables.entry(id.to_string()).or_default().closing = closing;
    save(dir, &run)
}

pub fn final_defects(dir: &Path) -> Result<Vec<super::types::FinalDefect>> {
    Ok(load(dir)?.final_defects)
}

pub fn set_final_defects(dir: &Path, defects: &[super::types::FinalDefect]) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.final_defects = defects.to_vec();
    save(dir, &run)
}

/// Forgets them too.
pub fn take_final_defects(dir: &Path) -> Result<Vec<super::types::FinalDefect>> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let defects = std::mem::take(&mut run.final_defects);
    if !defects.is_empty() {
        save(dir, &run)?;
    }
    Ok(defects)
}

pub fn set_deliverable_tests(
    dir: &Path,
    id: &str,
    tests: Vec<super::types::ReportedTest>,
) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let entry = run.deliverables.entry(id.to_string()).or_default();
    entry.tagged_tests = tests;
    save(dir, &run)
}

/// Once corrective tasks are asked for.
pub fn clear_defects(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.defects.is_empty() {
        return Ok(());
    }
    deliverable.defects.clear();
    save(dir, &run)
}

/// After the last round, the user accepts it as it is.
pub fn accept_after_review(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Building, DeliverableStatus::Reviewed);
    set_deliverable_status(dir, id, from, to, |v| {
        v.accepted_after_review = true;
        v.defects.clear();
    })
}

pub fn record_deliverable(dir: &Path, id: &str, event: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.history.push(event.to_string());
    save(dir, &run)
}

/// The deliverable that is building, if any. There is at most one.
pub fn building_deliverable(dir: &Path) -> Result<Option<String>> {
    deliverable_in(dir, DeliverableStatus::Building)
}

/// The deliverable under review, if any. There is at most one.
pub fn reviewing_deliverable(dir: &Path) -> Result<Option<String>> {
    deliverable_in(dir, DeliverableStatus::Reviewing)
}

fn deliverable_in(dir: &Path, status: DeliverableStatus) -> Result<Option<String>> {
    let deliverables = load(dir)?.deliverables;
    let mut found = deliverables.into_iter().filter(|(_, v)| v.status == status);
    Ok(found.next().map(|(id, _)| id))
}

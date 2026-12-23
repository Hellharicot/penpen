//! Changes of the states of the blackboard, with what follows from them: the increment keeps
//! what gets locked or approved.
use crate::infra::harness::board::backlog;
use crate::infra::harness::board::increments;
use crate::infra::harness::board::lock;
use crate::infra::harness::board::run;
use crate::infra::harness::board::state::set_state;
use crate::infra::harness::lane::Actor;

use anyhow::Result;

use std::path::Path;

pub fn update_state_typed(
    actor: &Actor,
    dir: &Path,
    file: &str,
    updates: &[(&str, &str)],
) -> Result<()> {
    // Held over what follows, so that no one changes the states in between.
    let _lock = lock::hold(&lock::STATE);
    set_state(dir, file, updates)?;
    for (key, value) in updates {
        on_lock(actor, dir, file, key, value)?;
    }
    Ok(())
}

/// Called whenever a lock of `state.yaml` changes: the increment follows the design.
pub fn on_lock(actor: &Actor, dir: &Path, file: &str, key: &str, value: &str) -> Result<()> {
    match (file, key, value) {
        ("specs.yaml", "status", "LOCKED") => lock_specs(dir).map(|_| ()),
        ("audit.md", "gate", "APPROVED") => increments::keep(actor, dir, "audit.md"),
        ("architecture.md", "status", "APPROVED") => {
            increments::keep(actor, dir, "architecture.md")
        }
        ("backlog.yaml", "status", "APPROVED") => increments::mark_planned(actor, dir),
        _ => Ok(()),
    }
}

/// Locks the specs as an increment, and returns it. A new one makes stale what was planned
/// from the older specs: planned again.
pub fn lock_specs(dir: &Path) -> Result<Option<String>> {
    let _lock = lock::hold(&lock::INCREMENTS);
    let before = increments::current(dir)?.map(|v| v.id);
    let id = increments::lock(dir)?;
    if let Some(new) = id.as_deref().filter(|v| before.as_deref() != Some(v)) {
        let increment = increments::get(dir, new)?;
        let deliverables = backlog::load_deliverables(dir)?;
        let runs = run::load_deliverable_runs(dir)?;
        for stale in backlog::outdated_by(&deliverables, &increment, &runs) {
            run::mark_stale(dir, &stale)?;
        }
    }
    Ok(id)
}

#[cfg(test)]
pub fn write_blackboard_file(
    actor: &Actor,
    dir: &Path,
    file: &str,
    header: &str,
    body: &str,
) -> Result<()> {
    use anyhow::Context;

    std::fs::create_dir_all(dir)
        .with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let pairs: Vec<(String, String)> = header
        .lines()
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    update_state_typed(actor, dir, file, &refs)?;
    crate::infra::harness::board::state::write_body(dir, file, body)?;
    crate::infra::harness::board::state::record_checksum(dir, file)
}

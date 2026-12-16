//! Increments: each locked version of the design. Locking the specs takes a snapshot of
//! them in `increments/I-n/`, with what changed since the increment before. The audit and
//! the architecture are added to it once approved. A deliverable is planned from one, and
//! its build reads that one, while the specs may already be drafted further.
//!
//! An increment is a version of the whole design, not only of what changed: the diff says
//! what changed. Only the harness writes here.
use crate::harness::specs::{SPECS_FILE, SpecObjective, SpecsYaml, load_specs_yaml};
use crate::harness::yaml_text::to_spaced_yaml;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{copy, create_dir_all, read_dir, read_to_string};
use std::path::{Path, PathBuf};

pub const INCREMENTS_DIR: &str = "increments";
const INCREMENT_FILE: &str = "increment.yaml";

/// What an increment is, and what changed since the one before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Increment {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub previous: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Its deliverables are planned, and the backlog approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub planned: bool,
    /// Its lock is in the activity log.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub logged: bool,
}

impl Increment {
    pub fn is_first(&self) -> bool {
        self.previous.is_empty()
    }

    /// For the agents that design it: what changed, in one line each.
    pub fn describe(&self) -> String {
        if self.is_first() {
            return format!(
                "{} is the first increment: every objective is new.",
                self.id
            );
        }
        let list = |ids: &[String]| match ids.is_empty() {
            true => "none".to_string(),
            false => ids.join(", "),
        };
        format!(
            "{} follows {}. Added: {}. Changed: {}. Removed: {}.",
            self.id,
            self.previous,
            list(&self.added),
            list(&self.changed),
            list(&self.removed)
        )
    }
}

pub fn increment_folder(dir: &Path, id: &str) -> PathBuf {
    dir.join(INCREMENTS_DIR).join(id)
}

fn number(id: &str) -> u64 {
    id.strip_prefix("I-")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Every increment, the first first.
pub fn load_increments(dir: &Path) -> Result<Vec<Increment>> {
    let root = dir.join(INCREMENTS_DIR);
    let Ok(entries) = read_dir(&root) else {
        return Ok(vec![]);
    };
    let mut increments = vec![];
    for entry in entries.flatten() {
        let path = entry.path().join(INCREMENT_FILE);
        if !path.is_file() {
            continue;
        }
        let text = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        let increment: Increment = serde_yaml_ng::from_str(&text)
            .with_context(|| format!("Malformed `{}`", path.display()))?;
        increments.push(increment);
    }
    increments.sort_by_key(|v| number(&v.id));
    Ok(increments)
}

/// The last one locked.
pub fn current(dir: &Path) -> Result<Option<Increment>> {
    Ok(load_increments(dir)?.pop())
}

/// The specs as `id` locked them.
pub fn specs_of(dir: &Path, id: &str) -> Result<SpecsYaml> {
    load_specs_yaml(&increment_folder(dir, id))
}

/// The specs of `id` when it has a snapshot, or else the live ones.
pub fn specs_for(dir: &Path, id: &str) -> Result<SpecsYaml> {
    match !id.is_empty() && increment_folder(dir, id).join(SPECS_FILE).is_file() {
        true => specs_of(dir, id),
        false => load_specs_yaml(dir),
    }
}

/// The specs of the increment being designed, or the live ones before the first lock.
pub fn current_specs(dir: &Path) -> Result<SpecsYaml> {
    let id = current(dir)?.map(|v| v.id).unwrap_or_default();
    specs_for(dir, &id)
}

/// The last increment planned: what the branch is built from.
pub fn last_planned(dir: &Path) -> Result<Option<Increment>> {
    Ok(load_increments(dir)?.into_iter().rev().find(|v| v.planned))
}

/// The specs of the last increment planned.
pub fn planned_specs(dir: &Path) -> Result<SpecsYaml> {
    let id = last_planned(dir)?.map(|v| v.id).unwrap_or_default();
    specs_for(dir, &id)
}

fn save(dir: &Path, increment: &Increment) -> Result<()> {
    let folder = increment_folder(dir, &increment.id);
    create_dir_all(&folder).with_context(|| format!("Unable to create `{}`", folder.display()))?;
    let path = folder.join(INCREMENT_FILE);
    let text = to_spaced_yaml(increment, INCREMENT_FILE)?;
    crate::harness::lock::write_whole(&path, &text)
}

/// What changed between two versions of the specs, by objective.
fn diff(
    before: &[SpecObjective],
    after: &[SpecObjective],
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let find = |list: &[SpecObjective], id: &str| list.iter().find(|v| v.id == id).cloned();
    let mut added = vec![];
    let mut changed = vec![];
    for objective in after {
        match find(before, &objective.id) {
            None => added.push(objective.id.clone()),
            Some(old) if old != *objective => changed.push(objective.id.clone()),
            Some(_) => {}
        }
    }
    let removed = before
        .iter()
        .filter(|v| find(after, &v.id).is_none())
        .map(|v| v.id.clone())
        .collect();
    (added, changed, removed)
}

/// The increment of the specs as they are now: the current one when they did not change
/// since, or else a new one. Returns its id.
pub fn lock(dir: &Path) -> Result<Option<String>> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::INCREMENTS);
    if !dir.join(SPECS_FILE).exists() {
        return Ok(None);
    }
    let specs = load_specs_yaml(dir)?;
    let last = current(dir)?;
    let before = match &last {
        Some(last) => specs_of(dir, &last.id)?.objectives,
        None => vec![],
    };
    if let Some(last) = &last
        && before == specs.objectives
    {
        return Ok(Some(last.id.clone()));
    }
    let (added, changed, removed) = diff(&before, &specs.objectives);
    let id = format!("I-{}", last.as_ref().map_or(0, |v| number(&v.id)) + 1);
    let increment = Increment {
        id: id.clone(),
        previous: last.map(|v| v.id).unwrap_or_default(),
        added,
        changed,
        removed,
        ..Default::default()
    };
    save(dir, &increment)?;
    let folder = increment_folder(dir, &id);
    copy(dir.join(SPECS_FILE), folder.join(SPECS_FILE)).context("Unable to keep the specs")?;
    // Planned from older specs: planned again.
    let deliverables = crate::harness::backlog::load_deliverables(dir)?;
    let runs = crate::harness::run::load_deliverable_runs(dir)?;
    for stale in crate::harness::backlog::outdated_by(&deliverables, &increment, &runs) {
        crate::harness::run::mark_stale(dir, &stale)?;
    }
    Ok(Some(id))
}

/// Keeps `file` of the blackboard with the current increment, once approved.
pub fn keep(dir: &Path, file: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::INCREMENTS);
    let (Some(increment), true) = (current(dir)?, dir.join(file).is_file()) else {
        return Ok(());
    };
    let folder = increment_folder(dir, &increment.id);
    copy(dir.join(file), folder.join(file))
        .with_context(|| format!("Unable to keep `{file}` with {}", increment.id))?;
    Ok(())
}

/// The current increment, the first time it is asked for after its lock: to log it once.
pub fn take_unlogged(dir: &Path) -> Result<Option<Increment>> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::INCREMENTS);
    let Some(mut increment) = current(dir)? else {
        return Ok(None);
    };
    if increment.logged {
        return Ok(None);
    }
    increment.logged = true;
    save(dir, &increment)?;
    Ok(Some(increment))
}

pub fn mark_planned(dir: &Path) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::INCREMENTS);
    let Some(mut increment) = current(dir)? else {
        return Ok(());
    };
    if !increment.planned {
        increment.planned = true;
        save(dir, &increment)?;
    }
    Ok(())
}

/// Called whenever a lock of `state.yaml` changes: the increment follows the design.
pub fn on_lock(dir: &Path, file: &str, key: &str, value: &str) -> Result<()> {
    match (file, key, value) {
        ("specs.yaml", "status", "LOCKED") => lock(dir).map(|_| ()),
        ("audit.md", "gate", "APPROVED") => keep(dir, "audit.md"),
        ("architecture.md", "status", "APPROVED") => keep(dir, "architecture.md"),
        ("backlog.yaml", "status", "APPROVED") => mark_planned(dir),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{current, lock, on_lock, specs_of};
    use crate::harness::specs::{add_spec, remove_spec, update_spec};

    #[test]
    fn each_lock_of_changed_specs_makes_an_increment() {
        let dir = std::env::temp_dir().join(format!("penpen-increments-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for title in ["one", "two", "three"] {
            add_spec(&dir, title, "g", "w", "t", &[], &[]).unwrap();
        }
        assert_eq!(lock(&dir).unwrap().as_deref(), Some("I-1"));
        let first = current(&dir).unwrap().unwrap();
        assert!(first.is_first() && first.added.len() == 3, "{first:?}");
        // Nothing changed: the same increment.
        assert_eq!(lock(&dir).unwrap().as_deref(), Some("I-1"));

        update_spec(
            &dir,
            "OBJ-2",
            Some("two, again"),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        remove_spec(&dir, "OBJ-3").unwrap();
        add_spec(&dir, "four", "g", "w", "t", &[], &[]).unwrap();
        on_lock(&dir, "specs.yaml", "status", "LOCKED").unwrap();
        let second = current(&dir).unwrap().unwrap();
        assert_eq!(second.id, "I-2");
        assert_eq!(second.previous, "I-1");
        assert_eq!(
            (second.added.clone(), second.changed.clone()),
            (vec!["OBJ-4".to_string()], vec!["OBJ-2".to_string()])
        );
        assert_eq!(second.removed, ["OBJ-3"]);
        assert!(
            second.describe().contains("Removed: OBJ-3."),
            "{}",
            second.describe()
        );
        // The first keeps the specs as it locked them.
        assert_eq!(specs_of(&dir, "I-1").unwrap().objectives.len(), 3);

        std::fs::write(dir.join("architecture.md"), "# design").unwrap();
        on_lock(&dir, "architecture.md", "status", "APPROVED").unwrap();
        assert!(dir.join("increments/I-2/architecture.md").exists());
        on_lock(&dir, "backlog.yaml", "status", "APPROVED").unwrap();
        assert!(current(&dir).unwrap().unwrap().planned);
        // A deliverable is planned from the current one.
        let deliverable = crate::harness::backlog::Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-4".into()],
            acceptance: "true".into(),
            ..Default::default()
        };
        crate::harness::backlog::add_deliverable(&dir, deliverable).unwrap();
        let deliverables = crate::harness::backlog::load_deliverables(&dir).unwrap();
        assert_eq!(deliverables[0].increment, "I-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_build_takes_only_what_an_approved_plan_has() {
        use crate::harness::backlog::{Deliverable, add_deliverable, next_deliverable};
        let dir = std::env::temp_dir().join(format!("penpen-planned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let deliverable = |title: &str| Deliverable {
            title: title.into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        };
        add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
        lock(&dir).unwrap();
        add_deliverable(&dir, deliverable("first")).unwrap();
        assert!(
            next_deliverable(&dir).unwrap().is_none(),
            "I-1 is not planned"
        );
        on_lock(&dir, "backlog.yaml", "status", "APPROVED").unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");

        // The design plans I-2 while the build has D-1.
        crate::harness::run::start_deliverable(&dir, "D-1", "base").unwrap();
        crate::harness::run::finish_deliverable(&dir, "D-1", true, "head").unwrap();
        crate::harness::run::start_review(&dir, "D-1").unwrap();
        crate::harness::run::approve_deliverable(&dir, "D-1").unwrap();
        add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
        lock(&dir).unwrap();
        add_deliverable(&dir, deliverable("second")).unwrap();
        assert!(
            next_deliverable(&dir).unwrap().is_none(),
            "I-2 is not planned"
        );
        on_lock(&dir, "backlog.yaml", "status", "APPROVED").unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_increment_plans_again_what_it_changed_and_never_the_past() {
        use crate::harness::backlog::{
            Deliverable, DeliverableChange, PlannedTask, add_deliverable, add_task,
            check_increment, load_deliverables, update_deliverable,
        };
        use crate::harness::run::{self, DeliverableStatus};
        let dir = std::env::temp_dir().join(format!("penpen-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for title in ["one", "two", "three"] {
            add_spec(&dir, title, "g", "w", "t", &[], &[]).unwrap();
        }
        lock(&dir).unwrap();
        let deliverable = |covers: &[&str]| Deliverable {
            title: "d".into(),
            covers: covers.iter().map(|v| v.to_string()).collect(),
            acceptance: "true".into(),
            ..Default::default()
        };
        add_deliverable(&dir, deliverable(&["OBJ-1"])).unwrap();
        add_deliverable(&dir, deliverable(&["OBJ-2"])).unwrap();
        add_deliverable(&dir, deliverable(&["OBJ-3"])).unwrap();
        // D-1 is built and reviewed; D-2 and D-3 are still planned.
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        run::build_and_approve(&dir, "D-1").unwrap();

        update_spec(
            &dir,
            "OBJ-1",
            Some("one, again"),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        update_spec(
            &dir,
            "OBJ-2",
            Some("two, again"),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        remove_spec(&dir, "OBJ-3").unwrap();
        assert_eq!(lock(&dir).unwrap().as_deref(), Some("I-2"));
        let runs = run::load_deliverable_runs(&dir).unwrap();
        let status = |id: &str| runs.get(id).map(|v| v.status).unwrap_or_default();
        assert_eq!(status("D-1"), DeliverableStatus::Reviewed, "never the past");
        assert_eq!(status("D-2"), DeliverableStatus::Stale);
        assert_eq!(status("D-3"), DeliverableStatus::Stale);

        let increment = current(&dir).unwrap().unwrap();
        let check = |dir: &std::path::Path| {
            let deliverables = load_deliverables(dir).unwrap();
            let runs = run::load_deliverable_runs(dir).unwrap();
            check_increment(&deliverables, &increment, &runs)
        };
        let errors = check(&dir);
        for expected in [
            "D-2 is stale",
            "D-3 is stale",
            "OBJ-1 is new or changed",
            "OBJ-2 is new or changed",
        ] {
            assert!(
                errors.iter().any(|v| v.starts_with(expected)),
                "{expected}: {errors:#?}"
            );
        }
        // D-3 was never built: removing OBJ-3 needs no deliverable.
        assert!(
            !errors.iter().any(|v| v.starts_with("OBJ-3")),
            "{errors:#?}"
        );

        update_deliverable(&dir, "D-2", DeliverableChange::default()).unwrap();
        crate::harness::backlog::remove_deliverable(&dir, "D-3").unwrap();
        add_deliverable(&dir, deliverable(&["OBJ-1"])).unwrap();
        let errors = check(&dir);
        assert!(errors.is_empty(), "{errors:#?}");
        let deliverables = load_deliverables(&dir).unwrap();
        assert_eq!(deliverables[0].increment, "I-1", "D-1 stays as it was");
        assert_eq!(deliverables[1].increment, "I-2", "D-2 is planned again");

        // Removing what D-1 built takes a deliverable of its own.
        remove_spec(&dir, "OBJ-1").unwrap();
        lock(&dir).unwrap();
        let increment = current(&dir).unwrap().unwrap();
        let deliverables = load_deliverables(&dir).unwrap();
        let runs = run::load_deliverable_runs(&dir).unwrap();
        let errors = check_increment(&deliverables, &increment, &runs);
        assert!(
            errors
                .iter()
                .any(|v| v.contains("add a deliverable that `removes` it")),
            "{errors:#?}"
        );
        let removal = Deliverable {
            removes: vec!["OBJ-1".into()],
            ..deliverable(&[])
        };
        let id = add_deliverable(&dir, removal).unwrap();
        let task = PlannedTask {
            covers: vec!["OBJ-1".into()],
            ..crate::harness::backlog::planned("", "take it out", &[])
        };
        add_task(&dir, &id, task).unwrap();
        let deliverables = load_deliverables(&dir).unwrap();
        let errors = check_increment(&deliverables, &increment, &runs);
        assert!(
            !errors.iter().any(|v| v.starts_with("OBJ-1")),
            "{errors:#?}"
        );
        let objectives = ["OBJ-2".to_string(), "OBJ-4".to_string()];
        let plan = crate::harness::backlog::check_plan(&deliverables, &objectives);
        assert!(!plan.iter().any(|v| v.contains(&id)), "{plan:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

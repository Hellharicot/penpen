//! Increments: each locked version of the design. Locking the specs takes a snapshot of
//! them in `increments/I-n/`, with what changed since the increment before. The audit and
//! the architecture are added to it once approved. A deliverable is planned from one, and
//! its build reads that one, while the specs may already be drafted further.
//!
//! An increment is a version of the whole design, not only of what changed: the diff says
//! what changed. Only the harness writes here.
use crate::infra::harness::board::specs::{SPECS_FILE, SpecObjective, Specs, load_specs};
use crate::infra::harness::board::stories::{STORIES_FILE, load_stories};
use crate::infra::harness::lane::Actor;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{copy, create_dir_all, read_dir, read_to_string};
use std::path::{Path, PathBuf};

pub const INCREMENTS_DIR: &str = "increments";
const INCREMENT_FILE: &str = "increment.json";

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

/// The Plan-scoped `architecture.md` path while Plan runs, or the live document otherwise.
/// Already-scoped increment folders are accepted without being nested again.
pub fn document_path(actor: &Actor, dir: &Path, file: &str) -> PathBuf {
    if file == "architecture.md"
        && actor.lane == crate::infra::harness::lane::Lane::Plan
        && let Some(increment) = actor.planning.as_deref()
    {
        if dir.ends_with(Path::new(INCREMENTS_DIR).join(increment)) {
            return dir.join(file);
        }
        return increment_folder(dir, increment).join(file);
    }
    dir.join(file)
}

/// Ensures `increments/<id>/architecture.md` exists so Plan edits do not overwrite
/// earlier increments' architecture snapshots while Build reads them.
pub fn ensure_increment_architecture(dir: &Path, id: &str) -> Result<()> {
    let folder = increment_folder(dir, id);
    create_dir_all(&folder).with_context(|| format!("Unable to create `{}`", folder.display()))?;
    let target = folder.join("architecture.md");
    let source = dir.join("architecture.md");
    if !target.exists() && source.exists() {
        copy(&source, &target).with_context(|| {
            format!(
                "Unable to initialize `{}` from `{}`",
                target.display(),
                source.display()
            )
        })?;
    }
    Ok(())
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
        let increment: Increment = serde_json::from_str(&text)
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

pub(crate) fn get(dir: &Path, id: &str) -> Result<Increment> {
    load_increments(dir)?
        .into_iter()
        .find(|increment| increment.id == id)
        .ok_or_else(|| anyhow::anyhow!("Increment `{id}` not found"))
}

/// The increment owned by the active Plan draft, or the latest locked one outside Plan.
pub fn planning_id(actor: &Actor, dir: &Path) -> Result<Option<String>> {
    if actor.lane == crate::infra::harness::lane::Lane::Plan
        && let Some(increment) = actor.planning.as_deref()
    {
        return Ok(Some(increment.to_string()));
    }
    Ok(current(dir)?.map(|increment| increment.id))
}

/// Whether a snapshot is mandatory: approved or currently being planned.
pub fn is_active_increment(actor: &Actor, dir: &Path, id: &str) -> Result<bool> {
    if actor.planning.as_deref() == Some(id) {
        return Ok(true);
    }
    Ok(load_increments(dir)?
        .into_iter()
        .any(|increment| increment.id == id && increment.planned))
}

/// The specs as `id` locked them.
pub fn specs_of(dir: &Path, id: &str) -> Result<Specs> {
    load_specs(&increment_folder(dir, id))
}

/// The specs of `id` when it has a snapshot, or else the live ones.
pub fn specs_for(actor: &Actor, dir: &Path, id: &str) -> Result<Specs> {
    if !id.is_empty() {
        let path = increment_folder(dir, id).join(SPECS_FILE);
        if path.is_file() {
            return specs_of(dir, id);
        }
        if is_active_increment(actor, dir, id)? {
            bail!(
                "Approved specs snapshot is missing for `{id}` at `{}`",
                path.display()
            );
        }
    }
    load_specs(dir)
}

/// The specs of the increment being designed, or the live ones before the first lock.
pub fn current_specs(actor: &Actor, dir: &Path) -> Result<Specs> {
    let id = planning_id(actor, dir)?.unwrap_or_default();
    specs_for(actor, dir, &id)
}

/// The user stories of `id` when it has a snapshot, or else the live ones.
///
/// Mirrors [`specs_for`]: an active increment (approved or currently being planned) must have
/// its locked `stories.toml` snapshot so planning cannot drift against live edits.
pub fn stories_for(
    actor: &Actor,
    dir: &Path,
    id: &str,
) -> Result<crate::infra::harness::board::stories::Stories> {
    if !id.is_empty() {
        let folder = increment_folder(dir, id);
        let path = folder.join(crate::infra::harness::board::stories::STORIES_FILE);
        if path.is_file() {
            return crate::infra::harness::board::stories::load_stories(&folder);
        }
        if is_active_increment(actor, dir, id)? {
            bail!(
                "Approved stories snapshot is missing for `{id}` at `{}`",
                path.display()
            );
        }
    }
    crate::infra::harness::board::stories::load_stories(dir)
}

/// The user stories of the increment being designed, or the live ones before the first lock.
pub fn current_stories(
    actor: &Actor,
    dir: &Path,
) -> Result<crate::infra::harness::board::stories::Stories> {
    let id = planning_id(actor, dir)?.unwrap_or_default();
    stories_for(actor, dir, &id)
}

/// The last increment planned: what the branch is built from.
pub fn last_planned(dir: &Path) -> Result<Option<Increment>> {
    Ok(load_increments(dir)?.into_iter().rev().find(|v| v.planned))
}

/// The specs of the last increment planned.
pub fn planned_specs(actor: &Actor, dir: &Path) -> Result<Specs> {
    let id = last_planned(dir)?.map(|v| v.id).unwrap_or_default();
    specs_for(actor, dir, &id)
}

fn save(dir: &Path, increment: &Increment) -> Result<()> {
    let folder = increment_folder(dir, &increment.id);
    create_dir_all(&folder).with_context(|| format!("Unable to create `{}`", folder.display()))?;
    let path = folder.join(INCREMENT_FILE);
    let text = serde_json::to_string_pretty(increment)
        .with_context(|| format!("Unable to serialize `{INCREMENT_FILE}`"))?;
    crate::infra::harness::board::lock::write_whole(&path, &text)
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
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    if !dir.join(SPECS_FILE).exists() {
        return Ok(None);
    }
    let specs = load_specs(dir)?;
    let has_stories = dir.join(STORIES_FILE).is_file();
    let stories = load_stories(dir)?;
    let last = current(dir)?;
    let before = match &last {
        Some(last) => specs_of(dir, &last.id)?.objectives,
        None => vec![],
    };
    let before_stories = match &last {
        Some(last) => load_stories(&increment_folder(dir, &last.id))?.stories,
        None => vec![],
    };
    if let Some(last) = &last
        && before == specs.objectives
        && before_stories == stories.stories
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
    if has_stories {
        copy(dir.join(STORIES_FILE), folder.join(STORIES_FILE))
            .context("Unable to keep the stories")?;
    } else {
        let empty = crate::domain::harness::document::Document::<
            crate::infra::harness::board::stories::UserStory,
        > {
            next_id: Some(1),
            items: Vec::new(),
        };
        std::fs::write(folder.join(STORIES_FILE), empty.to_toml(None)?)
            .context("Unable to keep the stories")?;
    }
    Ok(Some(id))
}

/// Creates a fresh increment for review corrections, even when specs did not change.
pub fn create_followup(actor: &Actor, dir: &Path) -> Result<String> {
    let _backlog =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::BACKLOG);
    let _state =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    if let Some(current) = current(dir)?
        && !current.planned
    {
        bail!(
            "Cannot create follow-up work while `{}` is an unplanned draft; finish or cancel it first",
            current.id
        );
    }
    let last = last_planned(dir)?.ok_or_else(|| anyhow::anyhow!("No increment to follow up"))?;
    let next = load_increments(dir)?
        .iter()
        .map(|increment| number(&increment.id))
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("I-{next}");
    let increment = Increment {
        id: id.clone(),
        previous: last.id.clone(),
        ..Default::default()
    };
    save(dir, &increment)?;
    let specs = specs_for(actor, dir, &last.id)?;
    crate::infra::harness::board::specs::persist_specs(&increment_folder(dir, &id), &specs)?;
    let prev_stories = increment_folder(dir, &last.id).join(STORIES_FILE);
    let live_stories = dir.join(STORIES_FILE);
    if prev_stories.is_file() {
        copy(prev_stories, increment_folder(dir, &id).join(STORIES_FILE))
            .context("Unable to keep the stories")?;
    } else if live_stories.is_file() {
        copy(live_stories, increment_folder(dir, &id).join(STORIES_FILE))
            .context("Unable to keep the stories")?;
    }
    ensure_increment_architecture(dir, &id)?;
    Ok(id)
}

/// Keeps `file` of the blackboard with the current increment, once approved.
pub fn keep(actor: &Actor, dir: &Path, file: &str) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    let source = document_path(actor, dir, file);
    let (Some(id), true) = (planning_id(actor, dir)?, source.is_file()) else {
        return Ok(());
    };
    let increment = get(dir, &id)?;
    let target = increment_folder(dir, &increment.id).join(file);
    if source == target {
        return Ok(());
    }
    copy(&source, &target)
        .with_context(|| format!("Unable to keep `{file}` with {}", increment.id))?;
    Ok(())
}

/// The current increment, the first time it is asked for after its lock: to log it once.
pub fn take_unlogged(actor: &Actor, dir: &Path) -> Result<Option<Increment>> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    let Some(id) = planning_id(actor, dir)? else {
        return Ok(None);
    };
    let mut increment = get(dir, &id)?;
    if increment.logged {
        return Ok(None);
    }
    increment.logged = true;
    save(dir, &increment)?;
    Ok(Some(increment))
}

pub fn mark_planned(actor: &Actor, dir: &Path) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    let Some(id) = planning_id(actor, dir)? else {
        return Ok(());
    };
    let mut increment = get(dir, &id)?;
    if !increment.planned {
        increment.planned = true;
        save(dir, &increment)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{create_followup, current, current_specs, get, mark_planned, specs_of};
    use crate::infra::harness::board::specs::{SpecPatch, add_spec, remove_spec, update_spec};
    use crate::infra::harness::board::transitions::{lock_specs, on_lock};

    #[test]
    fn followup_refuses_unplanned_draft_and_follows_last_planned() {
        let dir =
            std::env::temp_dir().join(format!("penpen-followup-draft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
        lock_specs(&dir).unwrap();
        mark_planned(&crate::infra::harness::runtime::actor::capture(), &dir).unwrap();
        add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
        lock_specs(&dir).unwrap();

        let err =
            create_followup(&crate::infra::harness::runtime::actor::capture(), &dir).unwrap_err();
        assert!(err.to_string().contains("unplanned draft"), "{err}");
        assert_eq!(current(&dir).unwrap().unwrap().id, "I-2");

        mark_planned(&crate::infra::harness::runtime::actor::capture(), &dir).unwrap();
        let id = create_followup(&crate::infra::harness::runtime::actor::capture(), &dir).unwrap();
        assert_eq!(id, "I-3");
        let followup = get(&dir, &id).unwrap();
        assert_eq!(followup.previous, "I-2");
        assert_eq!(specs_of(&dir, &id).unwrap().objectives.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn design_can_edit_live_specs_while_plan_works_on_its_snapshot() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
                crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
            }
        }
        let dir =
            std::env::temp_dir().join(format!("penpen-concurrent-specs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
        lock_specs(&dir).unwrap();
        crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        let _reset = Reset;

        // Design keeps drafting I-2 on the live specs.toml while Plan runs on I-1.
        add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
        assert_eq!(
            current_specs(&crate::infra::harness::runtime::actor::capture(), &dir)
                .unwrap()
                .objectives
                .len(),
            1
        );
        assert_eq!(specs_of(&dir, "I-1").unwrap().objectives.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_lock_of_changed_specs_makes_an_increment() {
        let dir = std::env::temp_dir().join(format!("penpen-increments-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for title in ["one", "two", "three"] {
            add_spec(&dir, title, "g", "w", "t", &[], &[]).unwrap();
        }
        assert_eq!(lock_specs(&dir).unwrap().as_deref(), Some("I-1"));
        let first = current(&dir).unwrap().unwrap();
        assert!(first.is_first() && first.added.len() == 3, "{first:?}");
        // Nothing changed: the same increment.
        assert_eq!(lock_specs(&dir).unwrap().as_deref(), Some("I-1"));

        update_spec(
            &dir,
            "OBJ-2",
            SpecPatch {
                title: Some("two, again"),
                ..Default::default()
            },
        )
        .unwrap();
        remove_spec(&dir, "OBJ-3").unwrap();
        add_spec(&dir, "four", "g", "w", "t", &[], &[]).unwrap();
        on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.toml",
            "status",
            "LOCKED",
        )
        .unwrap();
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
        on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            "status",
            "APPROVED",
        )
        .unwrap();
        assert!(dir.join("increments/I-2/architecture.md").exists());
        on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "backlog.toml",
            "status",
            "APPROVED",
        )
        .unwrap();
        assert!(current(&dir).unwrap().unwrap().planned);
        // A deliverable is planned from the current one.
        let deliverable = crate::infra::harness::board::backlog::Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-4".into()],
            acceptance: "true".into(),
            ..Default::default()
        };
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable,
        )
        .unwrap();
        let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir).unwrap();
        assert_eq!(deliverables[0].increment, "I-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_build_takes_only_released_deliverables() {
        use crate::infra::harness::board::backlog::{
            Deliverable, add_deliverable, next_deliverable,
        };
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
                crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
            }
        }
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
        lock_specs(&dir).unwrap();
        crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        let _reset = Reset;

        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first"),
        )
        .unwrap();
        assert!(
            next_deliverable(&dir).unwrap().is_none(),
            "D-1 is still drafting"
        );
        crate::infra::harness::board::run::release_deliverable(&dir, "D-1").unwrap();
        assert_eq!(
            next_deliverable(&dir).unwrap().unwrap().id,
            "D-1",
            "D-1 can start as soon as it is released, even before I-1 finishes planning"
        );

        // The design plans I-2 while the build builds D-1.
        crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
        crate::infra::harness::board::run::finish_deliverable(&dir, "D-1", true, "head").unwrap();
        crate::infra::harness::board::run::start_review(&dir, "D-1").unwrap();
        crate::infra::harness::board::run::approve_deliverable(&dir, "D-1").unwrap();
        on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "backlog.toml",
            "status",
            "APPROVED",
        )
        .unwrap();

        add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
        crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
        lock_specs(&dir).unwrap();
        crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-2".into()));
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("second"),
        )
        .unwrap();
        assert!(
            next_deliverable(&dir).unwrap().is_none(),
            "D-2 is still drafting"
        );
        crate::infra::harness::board::run::release_deliverable(&dir, "D-2").unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn a_new_increment_plans_again_what_it_changed_and_never_the_past() {
        use crate::infra::harness::board::backlog::{
            Deliverable, DeliverableChange, PlannedTask, add_deliverable, add_task,
            check_increment, load_deliverables, update_deliverable,
        };
        use crate::infra::harness::board::run;
        use crate::infra::harness::board::run::DeliverableStatus;
        let dir = std::env::temp_dir().join(format!("penpen-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for title in ["one", "two", "three"] {
            add_spec(&dir, title, "g", "w", "t", &[], &[]).unwrap();
        }
        lock_specs(&dir).unwrap();
        let deliverable = |covers: &[&str]| Deliverable {
            title: "d".into(),
            covers: covers.iter().map(|v| v.to_string()).collect(),
            acceptance: "true".into(),
            ..Default::default()
        };
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable(&["OBJ-1"]),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable(&["OBJ-2"]),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable(&["OBJ-3"]),
        )
        .unwrap();
        // D-1 is built and reviewed; D-2 and D-3 are still planned.
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        run::build_and_approve(&dir, "D-1").unwrap();

        update_spec(
            &dir,
            "OBJ-1",
            SpecPatch {
                title: Some("one, again"),
                ..Default::default()
            },
        )
        .unwrap();
        update_spec(
            &dir,
            "OBJ-2",
            SpecPatch {
                title: Some("two, again"),
                ..Default::default()
            },
        )
        .unwrap();
        remove_spec(&dir, "OBJ-3").unwrap();
        assert_eq!(lock_specs(&dir).unwrap().as_deref(), Some("I-2"));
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

        update_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
            DeliverableChange::default(),
        )
        .unwrap();
        crate::infra::harness::board::backlog::remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-3",
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable(&["OBJ-1"]),
        )
        .unwrap();
        let errors = check(&dir);
        assert!(errors.is_empty(), "{errors:#?}");
        let deliverables = load_deliverables(&dir).unwrap();
        assert_eq!(deliverables[0].increment, "I-1", "D-1 stays as it was");
        assert_eq!(deliverables[1].increment, "I-2", "D-2 is planned again");

        // Removing what D-1 built takes a deliverable of its own.
        remove_spec(&dir, "OBJ-1").unwrap();
        lock_specs(&dir).unwrap();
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
        let id = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            removal,
        )
        .unwrap();
        let task = PlannedTask {
            oracle: "true".into(),
            covers: vec!["OBJ-1".into()],
            ..crate::infra::harness::board::backlog::planned("", "take it out", &[])
        };
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            &id,
            task,
        )
        .unwrap();
        let deliverables = load_deliverables(&dir).unwrap();
        let errors = check_increment(&deliverables, &increment, &runs);
        assert!(
            !errors.iter().any(|v| v.starts_with("OBJ-1")),
            "{errors:#?}"
        );
        let objectives = ["OBJ-2".to_string(), "OBJ-4".to_string()];
        let plan = crate::infra::harness::board::backlog::check_plan(&deliverables, &objectives);
        assert!(!plan.iter().any(|v| v.contains(&id)), "{plan:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

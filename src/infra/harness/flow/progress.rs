//! Macro progress snapshot for the CODE harness (Stories, Objectives, Plan, and Build backlog).
//!
//! Read-only summary of `.penpen/harness/` state used by the TUI Plan & Backlog sidebar so
//! the user sees every user story, objective, increment, deliverable, and task by name and status.
pub use crate::domain::harness::progress::{
    DeliverableProgress, DeliverableStage, FinalReviewStage, HarnessProgress, IncrementProgress,
    IncrementStage, ObjectiveProgress, ObjectiveStage, StoryProgress, TaskProgress, TaskStage,
};
use crate::infra::harness::board::backlog::load_deliverables;
use crate::infra::harness::board::increments::load_increments;
use crate::infra::harness::board::run::{DeliverableStatus, load_deliverable_runs, load_runs};
use crate::infra::harness::board::specs::load_specs;
use crate::infra::harness::board::state::{Gate, Status, Verdict, load_state};
use crate::infra::harness::board::stories::load_stories;

use std::path::Path;

/// Reads a best-effort macro progress snapshot from the active project harness directory.
pub fn current_snapshot() -> Option<HarnessProgress> {
    let dir = crate::infra::harness::workspace::project::project_harness_dir().ok()?;
    if !dir.is_dir() {
        return None;
    }
    let plan_running = crate::infra::harness::runtime::plan::is_running();
    let active_inc = crate::infra::harness::runtime::plan::active_increment();
    let build_running = crate::infra::harness::runtime::build::is_running();
    Some(snapshot_from(
        &dir,
        plan_running,
        active_inc.as_deref(),
        build_running,
    ))
}

/// Pure filesystem reader for macro progress (used directly in unit tests).
fn build_increment_progress(
    dir: &Path,
    plan_running: bool,
    active_increment: Option<&str>,
    audit_passed: bool,
) -> Vec<IncrementProgress> {
    load_increments(dir)
        .unwrap_or_default()
        .into_iter()
        .map(|inc| {
            let stage = if inc.planned {
                IncrementStage::Planned
            } else if plan_running && active_increment == Some(inc.id.as_str()) {
                if inc.is_first() && !audit_passed {
                    IncrementStage::Auditing
                } else {
                    IncrementStage::Planning
                }
            } else {
                IncrementStage::Queued
            };
            let objectives_count = crate::infra::harness::board::increments::specs_of(dir, &inc.id)
                .map(|s| s.objectives.len())
                .unwrap_or(inc.added.len() + inc.changed.len());
            IncrementProgress {
                id: inc.id,
                previous: inc.previous,
                added: inc.added,
                changed: inc.changed,
                removed: inc.removed,
                stage,
                objectives_count,
            }
        })
        .collect()
}

fn deliverable_stage(
    run: Option<&crate::infra::harness::board::run::DeliverableRun>,
) -> DeliverableStage {
    match run {
        Some(r) if r.merged => DeliverableStage::Merged,
        Some(r) => match r.status {
            DeliverableStatus::Drafting => DeliverableStage::Drafting,
            DeliverableStatus::Planned => DeliverableStage::Planned,
            DeliverableStatus::Stale => DeliverableStage::Stale,
            DeliverableStatus::Superseded => DeliverableStage::Superseded,
            DeliverableStatus::Building => DeliverableStage::Building,
            DeliverableStatus::Built => DeliverableStage::Built,
            DeliverableStatus::Done => DeliverableStage::Done,
            DeliverableStatus::Reviewing => DeliverableStage::Reviewing,
            DeliverableStatus::Reviewed => DeliverableStage::Reviewed,
        },
        None => DeliverableStage::Planned,
    }
}

fn build_deliverable_progress(dir: &Path) -> Vec<DeliverableProgress> {
    let task_runs = load_runs(dir).unwrap_or_default();
    let deliv_runs = load_deliverable_runs(dir).unwrap_or_default();
    load_deliverables(dir)
        .unwrap_or_default()
        .into_iter()
        .map(|d| {
            let stage = deliverable_stage(deliv_runs.get(&d.id));
            let mut marked_active = false;
            let tasks: Vec<TaskProgress> = d
                .tasks
                .iter()
                .map(|t| {
                    let t_stage = if task_runs
                        .get(&t.id)
                        .is_some_and(|r| r.status.is_superseded())
                    {
                        TaskStage::Superseded
                    } else if task_runs.get(&t.id).is_some_and(|r| r.status.is_closed()) {
                        TaskStage::Done
                    } else if stage == DeliverableStage::Building && !marked_active {
                        marked_active = true;
                        TaskStage::InProgress
                    } else {
                        TaskStage::Pending
                    };
                    TaskProgress {
                        id: t.id.clone(),
                        title: t.title.clone(),
                        description: t.description.clone(),
                        oracle: t.oracle.clone(),
                        depends_on: t.depends_on.clone(),
                        covers: t.covers.clone(),
                        notes: t.notes.clone(),
                        stage: t_stage,
                    }
                })
                .collect();
            let tasks_total = tasks.len();
            let tasks_done = tasks.iter().filter(|t| t.stage == TaskStage::Done).count();
            DeliverableProgress {
                id: d.id,
                title: d.title,
                story: d.story,
                increment: d.increment,
                description: d.description,
                covers: d.covers,
                removes: d.removes,
                depends_on: d.depends_on,
                acceptance: d.acceptance,
                commit_type: d.commit_type,
                scope: d.scope,
                stage,
                tasks_done,
                tasks_total,
                tasks,
            }
        })
        .collect()
}

fn build_objective_progress(
    specs_objectives: Vec<crate::infra::harness::board::specs::SpecObjective>,
    deliverables: &[DeliverableProgress],
) -> Vec<ObjectiveProgress> {
    specs_objectives
        .into_iter()
        .map(|obj| {
            let covering: Vec<&DeliverableProgress> = deliverables
                .iter()
                .filter(|d| d.covers.iter().any(|c| c == &obj.id))
                .collect();
            let stage = if covering.is_empty() {
                ObjectiveStage::Draft
            } else if covering.iter().all(|d| d.stage.is_done()) {
                ObjectiveStage::Done
            } else if covering
                .iter()
                .any(|d| d.stage.is_active() || d.stage.is_done())
            {
                ObjectiveStage::InProgress
            } else {
                ObjectiveStage::Planned
            };
            ObjectiveProgress {
                id: obj.id,
                title: obj.title,
                given: obj.given,
                when: obj.when,
                then: obj.then,
                examples: obj.examples,
                covers: obj.covers,
                stage,
            }
        })
        .collect()
}

fn build_story_progress(
    stories: Vec<crate::infra::harness::board::stories::UserStory>,
    objectives: &[ObjectiveProgress],
) -> Vec<StoryProgress> {
    stories
        .into_iter()
        .map(|s| {
            let member_stages: Vec<Option<ObjectiveStage>> = s
                .objectives
                .iter()
                .map(|id| objectives.iter().find(|o| &o.id == id).map(|o| o.stage))
                .collect();
            let has_missing = member_stages.iter().any(Option::is_none);
            let known: Vec<ObjectiveStage> = member_stages.into_iter().flatten().collect();
            let stage = if known.is_empty() {
                ObjectiveStage::Draft
            } else if !has_missing && known.iter().all(|st| *st == ObjectiveStage::Done) {
                ObjectiveStage::Done
            } else if known
                .iter()
                .any(|st| matches!(st, ObjectiveStage::InProgress | ObjectiveStage::Done))
            {
                ObjectiveStage::InProgress
            } else if !has_missing && known.iter().all(|st| *st == ObjectiveStage::Planned) {
                ObjectiveStage::Planned
            } else {
                ObjectiveStage::Draft
            };
            StoryProgress {
                id: s.id,
                title: s.title,
                summary: s.summary,
                objectives: s.objectives,
                stage,
            }
        })
        .collect()
}

pub fn snapshot_from(
    dir: &Path,
    plan_running: bool,
    active_increment: Option<&str>,
    build_running: bool,
) -> HarnessProgress {
    let specs = load_specs(dir).unwrap_or_default();
    let raw_stories = load_stories(dir).unwrap_or_default();
    let specs_objectives = specs.objectives.len();
    let state = load_state(dir).unwrap_or_default();
    let specs_locked = state.specs.as_ref().and_then(|s| s.status) == Some(Status::Locked);
    let audit_passed = state
        .audit
        .as_ref()
        .and_then(|a| a.gate)
        .is_some_and(Gate::is_passed);

    let increments = build_increment_progress(dir, plan_running, active_increment, audit_passed);
    let deliverables = build_deliverable_progress(dir);
    let objectives = build_objective_progress(specs.objectives, &deliverables);
    let stories = build_story_progress(raw_stories.stories, &objectives);

    let review_verdict = state.review.as_ref().and_then(|r| r.verdict);
    let all_deliverables_done =
        !deliverables.is_empty() && deliverables.iter().all(|d| d.stage.is_done());
    let final_review = match review_verdict {
        Some(Verdict::Approved) => FinalReviewStage::Approved,
        Some(Verdict::ChangesRequested) => FinalReviewStage::ChangesRequested,
        _ if build_running && all_deliverables_done => FinalReviewStage::Running,
        _ => FinalReviewStage::Pending,
    };

    HarnessProgress {
        specs_objectives,
        specs_locked,
        stories,
        objectives,
        increments,
        deliverables,
        final_review,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeliverableStage, FinalReviewStage, IncrementStage, ObjectiveStage, TaskStage,
        snapshot_from,
    };
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn reads_macro_progress_across_increments_deliverables_and_final_review() {
        let dir = std::env::temp_dir().join(format!(
            "penpen-progress-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("increments/I-1")).unwrap();
        fs::create_dir_all(dir.join("increments/I-2")).unwrap();

        fs::write(
            dir.join("specs.toml"),
            "next_id = 4\n[OBJ-1]\ntitle = \"Hello greeting\"\n[OBJ-2]\ntitle = \"Name flag\"\n\
             [OBJ-3]\ntitle = \"Unplanned goal\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("stories.toml"),
            "next_id = 3\n\
             [US-1]\ntitle = \"Greet user\"\nsummary = \"Say hello\"\nobjectives = [\"OBJ-1\"]\n\
             [US-2]\ntitle = \"Custom name\"\nsummary = \"Accept name flag\"\nobjectives = [\"OBJ-2\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("state.json"),
            r#"{"specs": {"status": "LOCKED"}, "audit": {"verdict": "GO", "gate": "APPROVED"},
                "review": {"verdict": "PENDING"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("increments/I-1/increment.json"),
            r#"{"id": "I-1", "planned": true}"#,
        )
        .unwrap();
        fs::write(
            dir.join("increments/I-2/increment.json"),
            r#"{"id": "I-2", "previous": "I-1", "planned": false}"#,
        )
        .unwrap();
        fs::write(
            dir.join("backlog.toml"),
            "[D-1]\ntitle = \"First\"\nstory = \"US-1\"\ncovers = [\"OBJ-1\"]\n\
             [D-1.T-1]\ntitle = \"A\"\n\
             [D-2]\ntitle = \"Second\"\nstory = \"US-2\"\ncovers = [\"OBJ-2\"]\n\
             [D-2.T-2]\ntitle = \"B\"\n[D-2.T-3]\ntitle = \"C\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("run.json"),
            r#"{
                "deliverables": {"D-1": {"status": "reviewed"}, "D-2": {"status": "building"}},
                "tasks": {
                    "T-1": {"status": "done"}, "T-2": {"status": "done"}, "T-3": {"status": "pending"}
                }
            }"#,
        )
        .unwrap();

        let snap = snapshot_from(&dir, true, Some("I-2"), true);
        assert_eq!(snap.specs_objectives, 3);
        assert!(snap.specs_locked);
        assert_eq!(snap.stories.len(), 2);
        assert_eq!(snap.stories[0].id, "US-1");
        assert_eq!(snap.stories[0].title, "Greet user");
        assert_eq!(snap.stories[0].stage, ObjectiveStage::Done);
        assert_eq!(snap.stories[1].stage, ObjectiveStage::InProgress);
        assert_eq!(snap.stories_counts(), (1, 2));
        assert_eq!(snap.deliverables[0].story, "US-1");
        assert_eq!(snap.deliverables[1].story, "US-2");
        assert_eq!(snap.objectives.len(), 3);
        assert_eq!(snap.objectives[0].title, "Hello greeting");
        assert_eq!(snap.objectives[0].stage, ObjectiveStage::Done);
        assert_eq!(snap.objectives[1].stage, ObjectiveStage::InProgress);
        assert_eq!(snap.objectives[2].stage, ObjectiveStage::Draft);
        assert_eq!(snap.objectives_counts(), (1, 3));
        assert_eq!(snap.plan_counts(), (1, 2));
        assert_eq!(snap.increments[0].stage, IncrementStage::Planned);
        assert_eq!(snap.increments[1].stage, IncrementStage::Planning);
        assert_eq!(snap.build_counts(), (1, 2));
        assert_eq!(snap.deliverables[0].stage, DeliverableStage::Reviewed);
        assert_eq!(snap.deliverables[1].stage, DeliverableStage::Building);
        assert_eq!(
            (
                snap.deliverables[1].tasks_done,
                snap.deliverables[1].tasks_total
            ),
            (1, 2)
        );
        assert_eq!(snap.deliverables[1].tasks[0].stage, TaskStage::Done);
        assert_eq!(snap.deliverables[1].tasks[1].stage, TaskStage::InProgress);
        assert_eq!(snap.final_review, FinalReviewStage::Pending);
        assert!(snap.build_ratio() > 0.4 && snap.build_ratio() < 0.8);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn story_stage_stays_draft_for_empty_draft_or_dangling_objectives() {
        let dir = std::env::temp_dir().join(format!(
            "penpen-progress-story-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("specs.toml"),
            "next_id = 3\n[OBJ-1]\ntitle = \"Done\"\n[OBJ-2]\ntitle = \"Draft\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("stories.toml"),
            "next_id = 4\n\
             [US-1]\ntitle = \"Empty\"\nsummary = \"\"\nobjectives = []\n\
             [US-2]\ntitle = \"Unplanned\"\nsummary = \"\"\nobjectives = [\"OBJ-2\"]\n\
             [US-3]\ntitle = \"Dangling\"\nsummary = \"\"\nobjectives = [\"OBJ-1\", \"OBJ-99\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("backlog.toml"),
            "[D-1]\ntitle = \"Done\"\nstory = \"US-3\"\ncovers = [\"OBJ-1\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("run.json"),
            r#"{"deliverables": {"D-1": {"status": "reviewed"}}, "tasks": {}}"#,
        )
        .unwrap();
        let snap = snapshot_from(&dir, false, None, false);
        assert_eq!(snap.stories[0].stage, ObjectiveStage::Draft);
        assert_eq!(snap.stories[1].stage, ObjectiveStage::Draft);
        assert_eq!(snap.stories[2].stage, ObjectiveStage::InProgress);
        assert_eq!(snap.stories_counts(), (0, 3));
        let _ = fs::remove_dir_all(&dir);
    }
}

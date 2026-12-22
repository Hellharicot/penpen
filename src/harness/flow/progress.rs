//! Macro progress snapshot for the CODE harness (Objectives, Plan, and Build backlog).
//!
//! Read-only summary of `.penpen/harness/` state used by the TUI Plan & Backlog sidebar so
//! the user sees every objective, increment, deliverable, and task by name and status.
use crate::harness::board::backlog::load_deliverables;
use crate::harness::board::increments::load_increments;
use crate::harness::board::run::{DeliverableStatus, load_deliverable_runs, load_runs};
use crate::harness::board::specs::load_specs_yaml;
use crate::harness::board::state::{Gate, Status, Verdict, load_state};

use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ObjectiveStage {
    #[default]
    Draft,
    Planned,
    InProgress,
    Done,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObjectiveProgress {
    pub id: String,
    pub title: String,
    pub given: String,
    pub when: String,
    pub then: String,
    pub examples: Vec<String>,
    pub covers: Vec<String>,
    pub stage: ObjectiveStage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IncrementStage {
    #[default]
    Queued,
    Auditing,
    Planning,
    Planned,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncrementProgress {
    pub id: String,
    pub previous: String,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub stage: IncrementStage,
    pub objectives_count: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskStage {
    #[default]
    Pending,
    InProgress,
    Done,
    Superseded,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskProgress {
    pub id: String,
    pub title: String,
    pub description: String,
    pub oracle: String,
    pub depends_on: Vec<String>,
    pub covers: Vec<String>,
    pub notes: String,
    pub stage: TaskStage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeliverableStage {
    Drafting,
    #[default]
    Planned,
    Stale,
    Superseded,
    Building,
    Built,
    Done,
    Reviewing,
    Reviewed,
    Merged,
}

impl DeliverableStage {
    pub fn is_done(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Reviewed | Self::Merged | Self::Superseded
        )
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Building | Self::Built | Self::Reviewing)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliverableProgress {
    pub id: String,
    pub title: String,
    pub increment: String,
    pub description: String,
    pub covers: Vec<String>,
    pub removes: Vec<String>,
    pub depends_on: Vec<String>,
    pub acceptance: String,
    pub commit_type: String,
    pub scope: String,
    pub stage: DeliverableStage,
    pub tasks_done: usize,
    pub tasks_total: usize,
    pub tasks: Vec<TaskProgress>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FinalReviewStage {
    #[default]
    Pending,
    Running,
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessProgress {
    pub specs_objectives: usize,
    pub specs_locked: bool,
    pub objectives: Vec<ObjectiveProgress>,
    pub increments: Vec<IncrementProgress>,
    pub deliverables: Vec<DeliverableProgress>,
    pub final_review: FinalReviewStage,
}

impl HarnessProgress {
    pub fn objectives_counts(&self) -> (usize, usize) {
        let done = self
            .objectives
            .iter()
            .filter(|o| o.stage == ObjectiveStage::Done)
            .count();
        (done, self.objectives.len())
    }

    pub fn plan_counts(&self) -> (usize, usize) {
        let done = self
            .increments
            .iter()
            .filter(|i| i.stage == IncrementStage::Planned)
            .count();
        (done, self.increments.len())
    }

    pub fn build_counts(&self) -> (usize, usize) {
        let done = self
            .deliverables
            .iter()
            .filter(|d| d.stage.is_done())
            .count();
        (done, self.deliverables.len())
    }

    /// Fractional build completion in `[0.0, 1.0]`, weighting individual tasks as well as
    /// deliverable reviews so the macro bar moves smoothly during a build.
    pub fn build_ratio(&self) -> f32 {
        if self.deliverables.is_empty() {
            return 0.0;
        }
        let mut units_done = 0.0f32;
        let mut units_total = 0.0f32;
        for d in &self.deliverables {
            let weight = (d.tasks_total.max(1) + 1) as f32;
            units_total += weight;
            units_done += match d.stage {
                DeliverableStage::Done
                | DeliverableStage::Reviewed
                | DeliverableStage::Merged
                | DeliverableStage::Superseded => weight,
                DeliverableStage::Reviewing | DeliverableStage::Built => {
                    d.tasks_total.max(1) as f32 + 0.5
                }
                DeliverableStage::Building => d.tasks_done.min(d.tasks_total) as f32,
                DeliverableStage::Drafting
                | DeliverableStage::Planned
                | DeliverableStage::Stale => 0.0,
            };
        }
        if units_total == 0.0 {
            0.0
        } else {
            (units_done / units_total).clamp(0.0, 1.0)
        }
    }
}

/// Reads a best-effort macro progress snapshot from the active project harness directory.
pub fn current_snapshot() -> Option<HarnessProgress> {
    let dir = crate::harness::workspace::project::project_harness_dir().ok()?;
    if !dir.is_dir() {
        return None;
    }
    let plan_running = crate::harness::flow::plan::is_running();
    let active_inc = crate::harness::flow::plan::active_increment();
    let build_running = crate::harness::flow::build::is_running();
    Some(snapshot_from(
        &dir,
        plan_running,
        active_inc.as_deref(),
        build_running,
    ))
}

/// Pure filesystem reader for macro progress (used directly in unit tests).
pub fn snapshot_from(
    dir: &Path,
    plan_running: bool,
    active_increment: Option<&str>,
    build_running: bool,
) -> HarnessProgress {
    let specs = load_specs_yaml(dir).unwrap_or_default();
    let specs_objectives = specs.objectives.len();
    let state = load_state(dir).unwrap_or_default();
    let specs_locked = state.specs.as_ref().and_then(|s| s.status) == Some(Status::Locked);
    let audit_passed = state
        .audit
        .as_ref()
        .and_then(|a| a.gate)
        .is_some_and(Gate::is_passed);

    let increments = load_increments(dir)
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
            let objectives_count = crate::harness::board::increments::specs_of(dir, &inc.id)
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
        .collect();

    let task_runs = load_runs(dir).unwrap_or_default();
    let deliv_runs = load_deliverable_runs(dir).unwrap_or_default();
    let deliverables: Vec<DeliverableProgress> = load_deliverables(dir)
        .unwrap_or_default()
        .into_iter()
        .map(|d| {
            let stage = match deliv_runs.get(&d.id) {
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
            };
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
        .collect();

    let objectives: Vec<ObjectiveProgress> = specs
        .objectives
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
        .collect();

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
            dir.join("specs.yaml"),
            "objectives:
  - id: OBJ-1
    title: Hello greeting
  - id: OBJ-2
    title: Name flag
  - id: OBJ-3
    title: Unplanned goal
next_id: 4
",
        )
        .unwrap();
        fs::write(
            dir.join("state.yaml"),
            "specs:
  status: LOCKED
audit:
  verdict: GO
  gate: APPROVED
review:
  verdict: PENDING
",
        )
        .unwrap();
        fs::write(
            dir.join("increments/I-1/increment.yaml"),
            "id: I-1
planned: true
",
        )
        .unwrap();
        fs::write(
            dir.join("increments/I-2/increment.yaml"),
            "id: I-2
previous: I-1
planned: false
",
        )
        .unwrap();
        fs::write(
            dir.join("backlog.yaml"),
            concat!(
                "deliverables:\n",
                "- id: D-1\n",
                "  title: First\n",
                "  covers: [OBJ-1]\n",
                "  tasks:\n",
                "  - id: T-1\n",
                "    title: A\n",
                "- id: D-2\n",
                "  title: Second\n",
                "  covers: [OBJ-2]\n",
                "  tasks:\n",
                "  - id: T-2\n",
                "    title: B\n",
                "  - id: T-3\n",
                "    title: C\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("run.yaml"),
            concat!(
                "deliverables:\n",
                "  D-1:\n",
                "    status: reviewed\n",
                "  D-2:\n",
                "    status: building\n",
                "tasks:\n",
                "  T-1:\n",
                "    status: done\n",
                "  T-2:\n",
                "    status: done\n",
                "  T-3:\n",
                "    status: pending\n",
            ),
        )
        .unwrap();

        let snap = snapshot_from(&dir, true, Some("I-2"), true);
        assert_eq!(snap.specs_objectives, 3);
        assert!(snap.specs_locked);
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
}

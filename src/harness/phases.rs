//! Starting a phase, committing its tasks, and what to do when a task is blocked.

use crate::harness::phase_kickoff;
use crate::harness::state::Phase;
use crate::harness::{git_commit_task, project_harness_dir};

use anyhow::{Result, bail};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseStart {
    pub phase: Phase,
    pub pilot: &'static str,
    pub kickoff: &'static str,
}

/// `kickoff` is sent to the pilot as if the user had typed it. `phase` is a short name
/// such as `"specs"`.
pub fn start_phase_pilot(phase: &str) -> Result<PhaseStart> {
    let (p, kickoff) = match phase {
        "specs" => (Phase::Phase1Spec, phase_kickoff("specs")),
        "audit" => (Phase::Phase2Audit, phase_kickoff("audit")),
        "plan" => (Phase::Phase3Plan, phase_kickoff("plan")),
        "exec" => (Phase::Phase4Exec, phase_kickoff("exec")),
        "review" => (Phase::Phase5Review, phase_kickoff("review")),
        other => bail!("Unknown phase command `:{other}`"),
    };
    if kickoff.is_empty() {
        bail!("No kickoff defined for phase `:{phase}`");
    }
    if let Ok(dir) = project_harness_dir() {
        let files: &[&str] = match phase {
            "audit" => &["audit.md"],
            "plan" => &["backlog.yaml", "architecture.md"],
            "exec" => &["fix.md"],
            "review" => &["review.md"],
            _ => &[],
        };
        for f in files {
            if f.ends_with(".yaml") {
                let _ = crate::harness::backlog::ensure_backlog_file(&dir);
            } else {
                let _ = crate::harness::ensure_blackboard_file(&dir, f);
            }
        }
    }
    Ok(PhaseStart {
        phase: p,
        pilot: p.pilot(),
        kickoff,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    pub done: bool,
}

/// Returns whether there was anything to commit.
pub fn commit_task_if_dirty(task: &PlanTask, summary: &str) -> Result<bool> {
    git_commit_task(&task.id, summary)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escalation {
    ConsultExplorer,
    ConsultArchitect,
    Interrupt,
}

pub fn escalation_action(blocked_count: u32) -> Escalation {
    match blocked_count {
        1 => Escalation::ConsultExplorer,
        2 => Escalation::ConsultArchitect,
        _ => Escalation::Interrupt,
    }
}

/// How often each task was blocked. Never written to disk: a new phase starts from zero.
#[derive(Debug, Default)]
pub struct BlockedCounter {
    counts: HashMap<String, u32>,
}

impl BlockedCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_blocked(&mut self, task_id: &str) -> u32 {
        let c = self.counts.entry(task_id.to_string()).or_insert(0);
        *c += 1;
        *c
    }

    pub fn count(&self, task_id: &str) -> u32 {
        *self.counts.get(task_id).unwrap_or(&0)
    }

    pub fn reset(&mut self, task_id: &str) {
        self.counts.remove(task_id);
    }

    pub fn clear(&mut self) {
        self.counts.clear();
    }
}

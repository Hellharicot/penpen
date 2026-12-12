//! Starting a phase, and committing its tasks.

use crate::harness::phase_kickoff;
use crate::harness::state::Phase;
use crate::harness::{CommitType, git_commit_task, project_harness_dir};

use anyhow::{Result, bail};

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
pub fn commit_task_if_dirty(
    task: &PlanTask,
    commit_type: CommitType,
    title: &str,
    body: &str,
) -> Result<bool> {
    git_commit_task(&task.id, commit_type, title, body)
}

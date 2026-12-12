//! Phases, automatic transitions & Phase 4 execution loop.
//!
//! - Autonomous phase start: [`start_phase_pilot`] returns the pilot + the
//!   kickoff to inject as the first user message (no LLM call here: the actual
//!   injection into the pilot's RAM session is wired in the REPL).
//! - Automatic transitions derived from the state: [`check_auto_transitions`]
//!   applies the locks and returns the phases to chain without a manual
//!   command.
//! - Phase 4 loop `%lead%` -> `%dev%` per task: parsing of `T-x` tasks,
//!   automatic Angular commit `type(T-x): <subject>`, `[x]` check mark,
//!   BLOCKED #1/#2/#3 escalation protocol with a **RAM-only** counter (never
//!   persisted to a blackboard file).
//!
//! No function in this module makes a real LLM call.

use crate::harness::phase_kickoff;
use crate::harness::state::{
    Gate, Phase, Status, Verdict, audit_state, current_phase, read_state_file, simple_state,
    spec_state, update_state_typed,
};
// The plan's tasks live in `backlog.yaml`.
#[allow(unused_imports)]
use crate::harness::backlog;
use crate::harness::{git_commit_task, project_harness_dir};

use anyhow::{Result, bail};
use std::collections::HashMap;
use std::path::Path;

// --- Autonomous start + kickoff ---

/// Result of starting a phase: pilot to launch + kickoff to inject as the
/// first user message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseStart {
    pub phase: Phase,
    pub pilot: &'static str,
    pub kickoff: &'static str,
}

/// Starts a phase autonomously: returns the pilot and the kickoff message to
/// inject immediately as the first user message, without waiting for input.
///
/// Makes no LLM call. `phase` is the short name (`"specs"`, `"audit"`,
/// `"plan"`, `"exec"`, `"review"`).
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
    // Create the phase's files on entry.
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

// --- Automatic transitions ---

/// Applies the automatic transitions derived from the Blackboard state and
/// returns the list of phases to chain (0, 1 or more), in order.
///
/// Rules:
/// - `audit.md` `verdict: BLOCKED` + `gate: PENDING` -> stays in Phase 2
///   (`%auditor%`) for clarification, no transition;
/// - `audit.md` `gate: APPROVED` -> Phase 3 (`%planner%`) (the audit verdict
///   is indicative, only the gate validates the move);
/// - Phase 3 -> Phase 4 requires `backlog: APPROVED` +
///   `architecture: APPROVED` + non-empty backlog + `specs: LOCKED` +
///   `gate: APPROVED` (never `audit: APPROVED`);
/// - `backlog.yaml` `status: APPROVED` + all tasks `done` -> Phase 5
///   (`%reviewer%`) **only if Phase 4 has already been started** (`fix.md`
///   exists — created on entering `:exec`); otherwise -> Phase 4;
/// - `review.md` `verdict: APPROVED` -> end of pipeline (waits for the user).
///
/// Makes no LLM call.
///
/// Only used by tests: in production, transitions are manual via `:next`.
#[allow(dead_code)]
pub fn check_auto_transitions(dir: &Path) -> Result<Vec<Phase>> {
    let mut out: Vec<Phase> = Vec::new();
    // Read the state from `state.yaml` (default values for files not created
    // yet).
    let spec_s = spec_state(dir)?;
    let spec_status = spec_s.status.unwrap_or(Status::Draft);
    let audit_s = audit_state(dir)?;
    let audit_verdict = audit_s.verdict.unwrap_or(Verdict::Pending);
    let audit_gate = audit_s.gate.unwrap_or(Gate::Pending);
    let plan_status = simple_state(dir, "backlog.yaml")?
        .status
        .unwrap_or(Status::Draft);
    let review_verdict = simple_state(dir, "review.md")?
        .verdict
        .unwrap_or(Verdict::Pending);

    // End of pipeline: review APPROVED -> wait for user action.
    if review_verdict == Verdict::Approved {
        out.push(Phase::EndOfPipeline);
        return Ok(out);
    }

    // Audit BLOCKED + gate PENDING -> explicitly stay in Phase 2 (audit) for
    // clarification; no automatic transition.
    if spec_status == Status::Locked
        && audit_verdict == Verdict::Blocked
        && audit_gate == Gate::Pending
        && plan_status != Status::Approved
    {
        out.push(Phase::Phase2Audit);
        return Ok(out);
    }

    // Audit gate APPROVED -> Phase 3 (verdict indicative, not required).
    if spec_status == Status::Locked
        && audit_gate == Gate::Approved
        && plan_status != Status::Approved
    {
        out.push(Phase::Phase3Plan);
        return Ok(out);
    }

    // Backlog APPROVED -> Phase 4 (execution) also requires
    // `architecture: APPROVED` (set by `finish_architecture`), a non-empty
    // backlog, `specs: LOCKED` and `gate: APPROVED` (never `audit:
    // APPROVED`) — the Phase 3 chain planner -> write_architecture ->
    // finish_architecture -> dispatch_backlogger -> add_task -> finish_backlog
    // must be complete before Phase 4.
    // As soon as the backlog is approved and Phase 4 has not been started yet
    // (no fix.md), push Phase4Exec so that the loop starts automatically.
    // Phase 4 started + all tasks checked -> Phase 5.
    let arch_approved = crate::harness::control::architecture_approved(dir).unwrap_or(false);
    // Read `backlog.yaml` as is (created on entering Phase 3, filled via
    // `add_task`).
    let has_tasks = dir.join("backlog.yaml").exists()
        && !crate::harness::backlog::load_backlog_no_migrate(dir)
            .map(|t| t.is_empty())
            .unwrap_or(true);
    if spec_status == Status::Locked
        && audit_gate == Gate::Approved
        && plan_status == Status::Approved
        && arch_approved
        && has_tasks
    {
        let phase4_started = dir.join("fix.md").exists();
        if phase4_started {
            // Tasks live in `backlog.yaml`.
            if crate::harness::backlog::all_tasks_done(dir)? {
                // CHANGES_REQUESTED -> back to Phase 1 (specifier), never
                // restart the reviewer (it would loop forever
                // Phase5Review -> Phase5Review).
                if review_verdict == Verdict::ChangesRequested {
                    out.push(Phase::Phase1Spec);
                } else {
                    out.push(Phase::Phase5Review);
                }
                return Ok(out);
            }
        } else {
            out.push(Phase::Phase4Exec);
            return Ok(out);
        }
    }

    // Otherwise the current phase (no automatic transition). While the Phase 3
    // chain is incomplete (architecture APPROVED + non-empty backlog),
    // explicitly stay in Phase 3 even if the backlog is APPROVED.
    if spec_status == Status::Locked
        && audit_gate == Gate::Approved
        && plan_status == Status::Approved
        && !(arch_approved && has_tasks)
    {
        out.push(Phase::Phase3Plan);
        return Ok(out);
    }
    out.push(current_phase(dir)?);
    Ok(out)
}

// --- Phase 3 chain planner <-> backlogger ---

#[cfg(test)]
mod phase3_chain_tests {
    use super::{Path, Phase, check_auto_transitions, update_state_typed};
    use crate::harness::state::write_blackboard_file;
    use std::fs;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-phase3-chain-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_phase3(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        crate::harness::backlog::ensure_backlog_file(dir).unwrap();
    }

    #[test]
    fn phase3_to_4_blocked_without_architecture_approved() {
        // plan APPROVED but architecture not APPROVED -> NO transition to
        // Phase 4, stay on the current phase (Phase 3).
        let dir = temp_dir("blocked");
        init_phase3(&dir);
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase3Plan]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_to_4_blocked_with_empty_backlog() {
        // architecture APPROVED but empty backlog -> still not Phase 4.
        let dir = temp_dir("empty");
        init_phase3(&dir);
        write_blackboard_file(&dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase3Plan]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_to_4_unblocked_after_finish_architecture_and_add_task() {
        // Complete chain: architecture APPROVED + task in backlog.yaml
        // -> transition to Phase 4.
        let dir = temp_dir("unblocked");
        init_phase3(&dir);
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Archi\n").unwrap();
        crate::harness::control::finish_architecture(&dir).unwrap();
        crate::harness::control::add_task(&dir, "t", "d", "o", &[], &[], "n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Complete Phase 3 chain -> Phase 4 ---

    /// Complete chain planner -> write_architecture ->
    /// finish_architecture -> dispatch_backlogger -> add_task ->
    /// finish_backlog -> transition to Phase 4.
    #[test]
    fn phase3_to_4_after_full_chain_planner_to_finish_backlog() {
        let dir = temp_dir("chain");
        init_phase3(&dir);
        // planner writes the architecture then locks it.
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Archi\n").unwrap();
        crate::harness::control::finish_architecture(&dir).unwrap();
        // dispatch_backlogger -> add_task (non-empty backlog).
        crate::harness::control::add_task(&dir, "t", "d", "o", &[], &[], "n").unwrap();
        // finish_backlog sets backlog: APPROVED (requires specs LOCKED + gate
        // APPROVED + architecture APPROVED + non-empty backlog).
        crate::harness::control::finish_backlog(&dir).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The audit verdict does not matter for Phase 3 -> 4: only
    /// `gate: APPROVED` counts.
    #[test]
    fn phase3_to_4_requires_gate_not_audit_verdict() {
        let dir = temp_dir("gate");
        init_phase3(&dir);
        // audit verdict BLOCKED but gate APPROVED: moving from Phase 3 to 4
        // remains possible (the gate alone validates).
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "BLOCKED"), ("gate", "APPROVED")],
        )
        .unwrap();
        write_blackboard_file(&dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        let _ = fs::remove_dir_all(&dir);
    }
}

// --- Phase 4 loop (tasks, commits, BLOCKED escalation) ---

/// A `T-x` task of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    pub done: bool,
}

/// Parses the tasks of a plan body (the `---` block is ignored).
/// The `[ ]`/`[x]` checkbox is **optional**: `- [ ] T-x: title` is recognized
/// as well as `- **T-x**: title`, `### T-x`, `- T-x`, `**T-x**`.
/// Regex of a task line: `^
/// \s*(?:#+\s*)?(?:-\s+)?(?:\[([ xX])\]\s*)?\**\s*T-(\d+)\b`.
pub fn task_line_regex() -> fancy_regex::Regex {
    fancy_regex::Regex::new(r"^\s*(?:#+\s*)?(?:-\s+)?(?:\[([ xX])\]\s*)?\**\s*T-(\d+)\b").unwrap()
}

pub fn parse_plan_tasks(plan_body: &str) -> Vec<PlanTask> {
    let mut tasks = Vec::new();
    // Skip the leading state block.
    let body = if plan_body.trim_start().starts_with("---") {
        match plan_body.find("\n---") {
            Some(end) => &plan_body[end + 4..],
            None => "",
        }
    } else {
        plan_body
    };
    let re = task_line_regex();
    for line in body.lines() {
        let Some(caps) = re.captures(line).ok().flatten() else {
            continue;
        };
        let done = match caps.get(1).map(|m| m.as_str()) {
            Some("x") | Some("X") => true,
            // No checkbox -> unchecked task.
            Some(" ") | None => false,
            _ => continue,
        };
        let id = format!("T-{}", caps.get(2).map(|m| m.as_str()).unwrap_or(""));
        // Title: everything after the id on the line.
        let title = caps
            .get(0)
            .map(|m| {
                line[m.end()..]
                    .trim_start_matches(['*', ' ', ':'])
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        tasks.push(PlanTask { id, title, done });
    }
    tasks
}

/// `true` if all tasks of the plan are checked `[x]` (at least one task
/// required).
/// Only used by tests; production reads `backlog.yaml`.
#[allow(dead_code)]
pub fn all_tasks_done(plan_body: &str) -> bool {
    let tasks = parse_plan_tasks(plan_body);
    !tasks.is_empty() && tasks.iter().all(|t| t.done)
}

/// Next unchecked `[ ]` task, in plan order.
/// Only used by tests; production reads `backlog.yaml`.
#[allow(dead_code)]
pub fn next_pending_task(plan_body: &str) -> Option<PlanTask> {
    parse_plan_tasks(plan_body).into_iter().find(|t| !t.done)
}

/// Automatic commit following the Angular standard `type(T-x): <subject>` on
/// the `penpen` branch, the subject being the `summary` reported by
/// `report_task` (never the raw task title).
/// Returns `Ok(true)` if a commit was created, `Ok(false)` if the working
/// tree was clean (nothing to commit).
pub fn commit_task_if_dirty(task: &PlanTask, summary: &str) -> Result<bool> {
    git_commit_task(&task.id, summary)
}

/// BLOCKED escalation level of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escalation {
    /// BLOCKED #1: consult `%explorer%` then restart `%dev%`.
    ConsultExplorer,
    /// BLOCKED #2: consult `%backlogger%` then restart `%dev%`.
    ConsultArchitect,
    /// BLOCKED #3: interrupt the loop, user menu.
    Interrupt,
}

/// Escalation action for a given BLOCKED counter (1 -> explorer,
/// 2 -> backlogger, >= 3 -> interruption).
pub fn escalation_action(blocked_count: u32) -> Escalation {
    match blocked_count {
        1 => Escalation::ConsultExplorer,
        2 => Escalation::ConsultArchitect,
        _ => Escalation::Interrupt,
    }
}

/// BLOCKED counter per `T-x` task, **RAM-only** (never persisted to a
/// blackboard file). Destroyed on every phase transition / `:reload`.
#[derive(Debug, Default)]
pub struct BlockedCounter {
    counts: HashMap<String, u32>,
}

impl BlockedCounter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a BLOCKED return from `%dev%` on `task_id` and returns the new
    /// counter.
    pub fn record_blocked(&mut self, task_id: &str) -> u32 {
        let c = self.counts.entry(task_id.to_string()).or_insert(0);
        *c += 1;
        *c
    }

    /// Current counter for `task_id` (0 if never blocked).
    pub fn count(&self, task_id: &str) -> u32 {
        *self.counts.get(task_id).unwrap_or(&0)
    }

    /// Resets the counter of `task_id` (task DONE).
    pub fn reset(&mut self, task_id: &str) {
        self.counts.remove(task_id);
    }

    /// Full purge (phase transition / `:reload`).
    pub fn clear(&mut self) {
        self.counts.clear();
    }
}

/// Updates state keys of a Blackboard file in `state.yaml` (harness only).
/// API intentionally kept for tests.
#[allow(dead_code)]
pub fn set_state(dir: &Path, file: &str, updates: &[(&str, &str)]) -> Result<()> {
    update_state_typed(dir, file, updates)
}

/// Current phase of the current project.
/// API intentionally kept for tests (the REPL goes through `current_phase`).
#[allow(dead_code)]
pub fn project_phase() -> Result<Phase> {
    current_phase(&project_harness_dir()?)
}

/// Raw state (key/value pairs) of a Blackboard file, read from `state.yaml`
/// (current project). API intentionally kept for tests.
#[allow(dead_code)]
pub fn project_state(file: &str) -> Result<Vec<(String, String)>> {
    read_state_file(&project_harness_dir()?, file)
}

#[cfg(test)]
mod tests {
    use super::{
        BlockedCounter, Escalation, Path, Phase, all_tasks_done, check_auto_transitions,
        escalation_action, next_pending_task, parse_plan_tasks, start_phase_pilot,
        update_state_typed,
    };
    use crate::harness::state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-phases-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bb(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: DRAFT\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(
            dir,
            "audit.md",
            "verdict: PENDING\ngate: PENDING",
            "# Audit\n",
        )
        .unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: DRAFT", "tasks: []\n").unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        // No Phase 4 files (fix.md) at init.
    }

    /// Simulates the complete Phase 3 chain: `architecture: APPROVED`
    /// (finish_architecture) + one task in `backlog.yaml` (add_task).
    fn complete_phase3_chain(dir: &Path) {
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
    }

    #[test]
    fn auto_transitions_work_with_only_specs_yaml() {
        // check_auto_transitions works on a fresh blackboard (only specs.yaml
        // exists).
        let dir = temp_dir("fresh");
        write_blackboard_file(
            &dir,
            "specs.yaml",
            "status: DRAFT\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase1Spec]);
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Phase start ---

    #[test]
    fn start_phase_pilot_returns_pilot_and_kickoff() {
        let s = start_phase_pilot("specs").unwrap();
        assert_eq!(s.phase, Phase::Phase1Spec);
        assert_eq!(s.pilot, "%specifier%");
        assert!(s.kickoff.contains("specs.yaml"));
        let e = start_phase_pilot("exec").unwrap();
        assert_eq!(e.pilot, "%lead%");
        assert!(e.kickoff.contains("backlog.yaml"));
        assert!(start_phase_pilot("nope").is_err());
    }

    // --- Automatic transitions ---

    #[test]
    fn auto_transition_audit_go_gate_approved_goes_phase3() {
        let dir = temp_dir("audit-go");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase3Plan]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_audit_blocked_gate_pending_stays_phase2() {
        // Audit BLOCKED + gate PENDING -> explicitly stay in Phase 2 (audit),
        // no transition.
        let dir = temp_dir("audit-blocked-pending");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "BLOCKED"), ("gate", "PENDING")],
        )
        .unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase2Audit]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_audit_blocked_gate_approved_goes_phase3() {
        // The gate alone validates the move, even with a BLOCKED verdict.
        let dir = temp_dir("audit-blocked-approved");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "BLOCKED"), ("gate", "APPROVED")],
        )
        .unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        // gate APPROVED + plan DRAFT -> Phase 3.
        assert_eq!(phases, vec![Phase::Phase3Plan]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_plan_approved_without_phase4_goes_phase4() {
        // plan APPROVED but no Phase 4 files (fix.md) -> automatic transition to
        // Phase 4 (the loop starts automatically, no manual `:exec` needed).
        let dir = temp_dir("plan-approved");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        complete_phase3_chain(&dir);
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_all_tasks_done_goes_phase5_only_after_phase4() {
        // All tasks checked -> Phase 5 ONLY if fix.md exists (Phase 4 already
        // started via `:exec`).
        let dir = temp_dir("all-done");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        complete_phase3_chain(&dir);
        // Without Phase 4 files: automatic transition to Phase 4 (it has never
        // been started).
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        // With fix.md (created on entering `:exec`): transition to Phase 5
        // (all backlog tasks become done).
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase5Review]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_all_tasks_done_review_pending_goes_phase5() {
        // review PENDING + plan APPROVED + Phase 4 started + tasks checked -> Phase 5.
        let dir = temp_dir("review-pending");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        complete_phase3_chain(&dir);
        // All backlog tasks become done.
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        write_blackboard_file(&dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase5Review]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_all_tasks_done_review_changes_requested_goes_phase1() {
        // review CHANGES_REQUESTED + plan APPROVED + Phase 4 started + tasks
        // checked -> back to Phase 1 (specifier), do NOT restart the reviewer
        // (infinite loop).
        let dir = temp_dir("changes-requested");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        complete_phase3_chain(&dir);
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        write_blackboard_file(
            &dir,
            "review.md",
            "verdict: CHANGES_REQUESTED",
            "# Review\n",
        )
        .unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase1Spec]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn changes_requested_end_of_review_returns_to_phase1_spec() {
        // Full path from a CHANGES_REQUESTED end of review -> actual return to
        // Phase 1 (specifier), without a Phase5Review -> Phase5Review loop.
        // Start from a blackboard at the end of Phase 5 (all tasks done, fix.md
        // present, review CHANGES_REQUESTED): the current phase must be
        // Phase1Spec, the automatic transition must push Phase1Spec (never
        // Phase5Review), and applying BackToSpecs must leave the blackboard
        // consistent with Phase 1.
        let dir = temp_dir("back-to-specs");
        init_bb(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        complete_phase3_chain(&dir);
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        write_blackboard_file(
            &dir,
            "review.md",
            "verdict: CHANGES_REQUESTED",
            "# Review\n",
        )
        .unwrap();
        // 1) Derived current phase: back to Phase 1 (specifier), not Phase 5.
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        // 2) Automatic transition at end of review: Phase1Spec, never Phase5Review.
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase1Spec]);
        assert!(!phases.contains(&Phase::Phase5Review));
        // 3) Actually apply the return (BackToSpecs, like `:next`): specs goes
        //    back to DRAFT -> the current phase is still Phase 1.
        let outcome = crate::harness::close::apply_close_action(
            &dir,
            crate::harness::close::CloseAction::BackToSpecs,
        )
        .unwrap();
        assert_eq!(
            outcome,
            crate::harness::close::CloseOutcome::BackToPhase1
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        // 4) Idempotence: a second evaluation does not restart Phase 5.
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase1Spec]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_review_approved_is_end_of_pipeline() {
        let dir = temp_dir("review-approved");
        init_bb(&dir);
        update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::EndOfPipeline]);
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Phase 4 loop ---

    #[test]
    fn parse_plan_tasks_reads_ids_titles_done() {
        let body = "# Plan\n\n- [ ] T-1 : Add the flag\n- [x] T-2 : Fix the bug\n- [ ] T-3: Other\n";
        let tasks = parse_plan_tasks(body);
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].id, "T-1");
        assert_eq!(tasks[0].title, "Add the flag");
        assert!(!tasks[0].done);
        assert!(tasks[1].done);
        assert_eq!(tasks[2].id, "T-3");
    }

    #[test]
    fn next_pending_and_all_done() {
        let body = "- [x] T-1: a\n- [ ] T-2: b\n";
        let next = next_pending_task(body).unwrap();
        assert_eq!(next.id, "T-2");
        assert!(!all_tasks_done(body));
        assert!(all_tasks_done("- [x] T-1: a\n- [x] T-2: b\n"));
        assert!(!all_tasks_done("- [ ] T-1: a\n"));
        assert!(!all_tasks_done("no task"));
    }

    // --- Task regex ---

    #[test]
    fn regex_tasks_accept_heading_bold_and_list_formats() {
        let body = "# Plan\n\n- [ ] T-1: list\n### [x] T-2: heading\n- [ ] **T-3**: bold\n- [X] T-4: uppercase\ntext without a task\n";
        let tasks = parse_plan_tasks(body);
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].id, "T-1");
        assert!(!tasks[0].done);
        assert_eq!(tasks[1].id, "T-2");
        assert!(tasks[1].done);
        assert_eq!(tasks[2].id, "T-3");
        assert!(!tasks[2].done);
        assert_eq!(tasks[3].id, "T-4");
        assert!(tasks[3].done);
    }

    // --- Tasks without a `[ ]` checkbox ---

    #[test]
    fn parse_plan_tasks_without_checkbox() {
        let body = "# Plan\n\n- **T-1**: bold title\n### T-2: heading\n- T-3: plain list\n**T-4**: bold only\n";
        let tasks = parse_plan_tasks(body);
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].id, "T-1");
        assert_eq!(tasks[0].title, "bold title");
        assert!(!tasks[0].done);
        assert_eq!(tasks[1].id, "T-2");
        assert_eq!(tasks[1].title, "heading");
        assert!(!tasks[1].done);
        assert_eq!(tasks[2].id, "T-3");
        assert!(!tasks[2].done);
        assert_eq!(tasks[3].id, "T-4");
        assert!(!tasks[3].done);
        // Without a checkbox, no task is checked.
        assert!(!all_tasks_done(body));
        assert_eq!(next_pending_task(body).unwrap().id, "T-1");
    }

    #[test]
    fn escalation_action_bounded() {
        assert_eq!(escalation_action(1), Escalation::ConsultExplorer);
        assert_eq!(escalation_action(2), Escalation::ConsultArchitect);
        assert_eq!(escalation_action(3), Escalation::Interrupt);
        assert_eq!(escalation_action(99), Escalation::Interrupt);
    }

    #[test]
    fn blocked_counter_is_ram_only_and_resettable() {
        let mut c = BlockedCounter::new();
        assert_eq!(c.count("T-1"), 0);
        assert_eq!(c.record_blocked("T-1"), 1);
        assert_eq!(c.record_blocked("T-1"), 2);
        assert_eq!(c.record_blocked("T-1"), 3);
        assert_eq!(c.count("T-1"), 3);
        c.reset("T-1");
        assert_eq!(c.count("T-1"), 0);
        c.record_blocked("T-2");
        c.clear();
        assert_eq!(c.count("T-2"), 0);
    }
}

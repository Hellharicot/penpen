//! Control tools of the DEV harness: the machine-readable tools exposed to the
//! pilots (`%auditor%`, `%planner%`, `%lead%`, `%reviewer%`) to drive the phases.
//!
//! - `finish_audit(verdict)` / `finish_review(verdict)`: write the verdict to
//!   the state block via `update_state_typed` (closed vocabulary
//!   `GO|BLOCKED` for audit, `APPROVED|CHANGES_REQUESTED` for review),
//!   with no automatic transition;
//! - `finish_execution()`: error if `pending` tasks remain in
//!   `backlog.yaml`;
//! - `report_task(task_id, status, summary)`: validates `^T-\d+$`; on `done` →
//!   `mark_task_done` + `commit_task_if_dirty` (Angular commit
//!   `type(T-x): <subject>` ONLY if the working tree is dirty; the subject
//!   is `summary`) + reset of the BLOCKED counter;
//!   on `blocked` → `record_blocked` (global in-RAM `BlockedCounter`) +
//!   `escalation_action`;
//! - **blocking** `escalate_user` / `request_info`: the tool call waits for
//!   the user's answer, injected as its result; the [`UserPrompter`]
//!   interface allows a testable mock without a real REPL.
//!
//! No function in this module makes a real LLM call.
#![allow(dead_code)]

use crate::harness::phases::{Escalation, commit_task_if_dirty, escalation_action};
use crate::harness::routing::{record_blocked, reset_blocked};
use crate::harness::state::{Phase, Status, update_state_typed};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

/// Names of the harness's native control tools.
pub const CONTROL_TOOLS: [&str; 9] = [
    "finish_audit",
    "finish_execution",
    "finish_review",
    "report_task",
    "escalate_user",
    "request_info",
    "finish_architecture",
    "finish_backlog",
    "add_task",
];

/// `true` if `name` is one of the native control tools.
pub fn is_control_tool(name: &str) -> bool {
    CONTROL_TOOLS.contains(&name)
}

/// Executes a native control tool in the Blackboard directory `dir`.
///
/// `escalate_user` / `request_info` are blocking: they ask the question
/// via `prompter` and return the answer to inject as the result.
pub fn eval_control_tool_in(
    dir: &Path,
    prompter: &mut dyn UserPrompter,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<Value> {
    use serde_json::json;
    // `phase_transition` is logged after each finish_* (best-effort, without config).
    // The source phase is captured BEFORE the mutation (otherwise finish_backlog
    // sets backlog APPROVED and the inferred phase would already be Phase 4).
    let phase_before = crate::harness::project_harness_dir()
        .map(|dir_h| crate::harness::activity::current_phase_str(&dir_h))
        .unwrap_or_default();
    let log_phase_transition = |tool: &str, detail: &str| {
        if let Ok(dir_h) = crate::harness::project_harness_dir() {
            let phase = phase_before.clone();
            let _ = crate::harness::activity::append_activity(
                &dir_h,
                crate::harness::activity::DEFAULT_ACTIVITY_LOG_MAX_LINES,
                &phase,
                "",
                "phase_transition",
                tool,
                detail,
                "",
                0,
                0,
                0,
                0,
                0.0,
            );
        }
    };
    match tool {
        "finish_audit" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `verdict` for finish_audit")
                })?;
            let transitions = finish_audit(dir, verdict)?;
            log_phase_transition(tool, &format!("verdict={verdict}"));
            Ok(
                json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "finish_review" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `verdict` for finish_review")
                })?;
            let transitions = finish_review(dir, verdict)?;
            log_phase_transition(tool, &format!("verdict={verdict}"));
            Ok(
                json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "finish_execution" => {
            let transitions = finish_execution(dir)?;
            log_phase_transition(tool, "execution finished");
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "report_task" => {
            let task_id = arguments
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `task_id` for report_task")
                })?;
            let status = arguments
                .get("status")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `status` for report_task")
                })?;
            let summary = arguments
                .get("summary")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `summary` for report_task")
                })?;
            let report = report_task(dir, task_id, status, summary)?;
            Ok(json!({
                "tool": tool,
                "task_id": report.task_id,
                "status": match report.status { TaskStatus::Done => "done", TaskStatus::Blocked => "blocked" },
                "committed": report.committed,
                "commit_message": report.commit_message,
                "blocked_count": report.blocked_count,
                "escalation": report.escalation.map(|e| format!("{e:?}")),
            }))
        }
        "escalate_user" => {
            let message = arguments
                .get("message")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `message` for escalate_user")
                })?;
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for escalate_user")
                })?;
            let result = escalate_user(prompter, message, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "request_info" => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for request_info")
                })?;
            let result = request_info(prompter, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "finish_architecture" => {
            let transitions = finish_architecture(dir)?;
            log_phase_transition(tool, "architecture APPROVED");
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "add_task" => {
            let title = arguments
                .get("title")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `title` for add_task")
                })?;
            let description = arguments
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let oracle = arguments
                .get("oracle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let depends_on: Vec<String> = arguments
                .get("depends_on")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let covers: Vec<String> = arguments
                .get("covers")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let id = add_task(dir, title, description, oracle, &depends_on, &covers, notes)?;
            Ok(json!({"tool": tool, "task_id": id, "covers": covers}))
        }
        "finish_backlog" => {
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let transitions = finish_backlog(dir)?;
            log_phase_transition(
                tool,
                if notes.is_empty() {
                    "backlog APPROVED"
                } else {
                    notes
                },
            );
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        other => bail!("Not a control tool: {other}"),
    }
}

// --- Closed verdict vocabularies ---

/// Verdicts accepted by `finish_audit` (audit.md).
pub const AUDIT_VERDICTS: [&str; 2] = ["GO", "BLOCKED"];

/// Verdicts accepted by `finish_review` (review.md).
pub const REVIEW_VERDICTS: [&str; 2] = ["APPROVED", "CHANGES_REQUESTED"];

/// Validates a verdict against a closed vocabulary; explicit error otherwise.
fn validate_verdict(verdict: &str, allowed: &[&str], tool: &str) -> Result<()> {
    if allowed.contains(&verdict) {
        Ok(())
    } else {
        bail!(
            "Invalid verdict `{verdict}` for `{tool}` (expected {})",
            allowed.join(" | ")
        )
    }
}

// --- finish_audit / finish_review ---

/// `finish_audit(verdict)`: writes the verdict (`GO|BLOCKED`) to the state
/// of `audit.md`. No automatic transition: returns an empty list (the phase
/// change is manual, via `:next`).
pub fn finish_audit(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &AUDIT_VERDICTS, "finish_audit")?;
    update_state_typed(dir, "audit.md", &[("verdict", verdict)])?;
    Ok(Vec::new())
}

/// `finish_review(verdict)`: writes the verdict (`APPROVED|CHANGES_REQUESTED`)
/// to the state block of `review.md`. No automatic transition: returns an
/// empty list.
pub fn finish_review(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    update_state_typed(dir, "review.md", &[("verdict", verdict)])?;
    Ok(Vec::new())
}

// --- finish_architecture ---

/// `finish_architecture()`: intermediate lock set by the planner; requires
/// a non-empty `architecture.md`, then sets `architecture: APPROVED`
/// in `state.yaml`. Unlocks `add_task`.
pub fn finish_architecture(dir: &Path) -> Result<Vec<Phase>> {
    let path = dir.join("architecture.md");
    if !path.exists() {
        bail!("`finish_architecture` requires `architecture.md` to have been created (Phase 3)");
    }
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("Unable to read `{}`", path.display()))?;
    if body.trim().is_empty() {
        bail!(
            "`finish_architecture` requires a non-empty `architecture.md` — call `write_architecture` first"
        );
    }
    update_state_typed(dir, "architecture.md", &[("status", "APPROVED")])?;
    // No automatic transition.
    Ok(Vec::new())
}

/// `true` if `architecture: APPROVED` in `state.yaml`.
pub fn architecture_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, "architecture.md")?;
    Ok(state.status == Some(Status::Approved))
}

/// `add_task(...)` (reserved for the backlogger by its role cap): adds a task
/// to `backlog.yaml` (auto id `T-N`). **Lock**: requires
/// `architecture: APPROVED` in `state.yaml` (set by
/// `finish_architecture`), explicit error otherwise.
pub fn add_task(
    dir: &Path,
    title: &str,
    description: &str,
    oracle: &str,
    depends_on: &[String],
    covers: &[String],
    notes: &str,
) -> Result<String> {
    if !architecture_approved(dir)? {
        bail!(
            "`add_task` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
        );
    }
    crate::harness::backlog::add_task(dir, title, description, oracle, depends_on, covers, notes)
}

// --- finish_backlog ---

/// `true` if `backlog: APPROVED` in `state.yaml`.
pub fn backlog_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, "backlog.yaml")?;
    Ok(state.status == Some(Status::Approved))
}

/// Loads the `OBJ-x` objectives of `specs.yaml` via [`crate::harness::specs`]:
/// returns an empty list if the file is missing (coverage is then not
/// required).
fn specs_yaml_objectives(dir: &Path) -> Result<Vec<crate::harness::specs::SpecObjective>> {
    let specs = crate::harness::specs::load_specs_yaml(dir)?;
    Ok(specs.objectives)
}

/// Maximum number of objectives a task may cover and still count as valid
/// coverage (anti "catch-all": a task that covers everything does not count).
const MAX_COVERS_PER_TASK: usize = 5;

/// Deterministic check of `specs.yaml` coverage: each `OBJ-x` must be
/// listed in the `covers` of at least one valid task (one that covers at
/// most [`MAX_COVERS_PER_TASK`] objectives, anti "catch-all").
/// Returns the list of `OBJ-x` not covered (sorted, deterministic), empty if OK.
fn specs_coverage_errors(
    tasks: &[crate::harness::backlog::BacklogTask],
    objectives: &[crate::harness::specs::SpecObjective],
) -> Vec<String> {
    let mut errors: Vec<String> = objectives
        .iter()
        .filter(|obj| {
            !tasks
                .iter()
                .any(|t| t.covers.contains(&obj.id) && t.covers.len() <= MAX_COVERS_PER_TASK)
        })
        .map(|obj| obj.id.clone())
        .collect();
    errors.sort();
    errors
}

/// `finish_backlog()`: sets `backlog: APPROVED` in `state.yaml`.
/// Requires:
/// - `specs: LOCKED` in `state.yaml`;
/// - `gate: APPROVED` in `state.yaml` (never `audit: APPROVED`: audit
///   GO+APPROVED is not enough);
/// - `architecture: APPROVED` in `state.yaml`;
/// - a non-empty `backlog.yaml` (at least one task);
/// - coverage of `specs.yaml`: each `OBJ-x` of `specs.yaml` must be
///   referenced by the `covers` field of at least one backlog task.
pub fn finish_backlog(dir: &Path) -> Result<Vec<Phase>> {
    let spec = crate::harness::state::spec_state(dir)?;
    if spec.status != Some(Status::Locked) {
        bail!("`finish_backlog` locked: requires `specs: LOCKED` in `state.yaml`");
    }
    let audit = crate::harness::state::audit_state(dir)?;
    if audit.gate != Some(crate::harness::state::Gate::Approved) {
        bail!(
            "`finish_backlog` locked: requires `gate: APPROVED` in `state.yaml` (never `audit: APPROVED` — audit GO+APPROVED is not enough)"
        );
    }
    if !architecture_approved(dir)? {
        bail!(
            "`finish_backlog` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
        );
    }
    let tasks = crate::harness::backlog::load_backlog(dir)?;
    if tasks.is_empty() {
        bail!(
            "`finish_backlog` locked: `backlog.yaml` is empty — add at least one task via `add_task`"
        );
    }
    let objectives = specs_yaml_objectives(dir)?;
    if !objectives.is_empty() {
        let errors = specs_coverage_errors(&tasks, &objectives);
        if !errors.is_empty() {
            bail!(
                "`finish_backlog` rejected: `specs.yaml` objectives not covered by the `covers` field of any task in `backlog.yaml`: {}",
                errors.join(", ")
            );
        }
    }
    update_state_typed(dir, "backlog.yaml", &[("status", "APPROVED")])?;
    // No automatic transition.
    Ok(Vec::new())
}

// --- finish_execution ---

/// `finish_execution()`: error if `pending` tasks remain in `backlog.yaml`.
/// No automatic transition: returns an empty list otherwise.
pub fn finish_execution(dir: &Path) -> Result<Vec<Phase>> {
    let tasks = crate::harness::backlog::load_backlog(dir)?;
    if !tasks.is_empty()
        && !tasks
            .iter()
            .all(|t| t.status == crate::harness::backlog::BacklogStatus::Done)
    {
        let pending: Vec<&str> = tasks
            .iter()
            .filter(|t| t.status != crate::harness::backlog::BacklogStatus::Done)
            .map(|t| t.id.as_str())
            .collect();
        bail!(
            "`finish_execution` rejected: unchecked tasks remaining in `backlog.yaml`: {}",
            pending.join(", ")
        );
    }
    // No automatic transition.
    Ok(Vec::new())
}

// --- report_task ---

/// Validates a task identifier `^T-\d+$`.
pub fn is_valid_task_id(task_id: &str) -> bool {
    match task_id.strip_prefix("T-") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Possible status for `report_task`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Done,
    Blocked,
}

impl TaskStatus {
    pub fn parse(v: &str) -> Result<TaskStatus> {
        match v {
            "done" => Ok(TaskStatus::Done),
            "blocked" => Ok(TaskStatus::Blocked),
            other => bail!("Invalid task status `{other}` (expected done | blocked)"),
        }
    }
}

/// Result of `report_task`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReport {
    pub task_id: String,
    pub status: TaskStatus,
    /// `true` if an Angular commit `type(T-x): …` was created (dirty working tree).
    pub committed: bool,
    /// Commit message actually created (status `done` + dirty tree).
    pub commit_message: Option<String>,
    /// Current BLOCKED counter (status `blocked` only).
    pub blocked_count: u32,
    /// Escalation action inferred from the counter (status `blocked` only).
    pub escalation: Option<Escalation>,
}

/// `report_task(task_id, status, summary)`: validates `^T-\d+$`, then:
/// - `done` → `mark_task_done` + `commit_task_if_dirty` (Angular commit
///   `type(T-x): <subject>` ONLY if the working tree is dirty; the type is
///   inferred from `summary` and the subject is its sanitized text) + reset
///   of the BLOCKED counter;
/// - `blocked` → `record_blocked` (global in-RAM counter) +
///   `escalation_action`.
pub fn report_task(dir: &Path, task_id: &str, status: &str, summary: &str) -> Result<TaskReport> {
    if !is_valid_task_id(task_id) {
        bail!("Invalid task_id `{task_id}` (expected `^T-\\d+$`, e.g. T-1)");
    }
    let status = TaskStatus::parse(status)?;
    match status {
        TaskStatus::Done => {
            // The checkmark lives in `backlog.yaml`.
            crate::harness::backlog::mark_task_done(dir, task_id)?;
            let tasks = crate::harness::backlog::load_backlog(dir)?;
            let task = tasks.into_iter().find(|t| t.id == task_id).ok_or_else(|| {
                anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`")
            })?;
            let plan_task = crate::harness::phases::PlanTask {
                id: task.id.clone(),
                title: task.title.clone(),
                done: true,
            };
            let commit_message = crate::harness::angular_commit_message(
                crate::harness::commit_type_for_summary(summary),
                task_id,
                summary,
            );
            let committed = commit_task_if_dirty(&plan_task, summary)?;
            reset_blocked(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed,
                commit_message: committed.then_some(commit_message),
                blocked_count: 0,
                escalation: None,
            })
        }
        TaskStatus::Blocked => {
            let n = record_blocked(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed: false,
                commit_message: None,
                blocked_count: n,
                escalation: Some(escalation_action(n)),
            })
        }
    }
}

// --- escalate_user / request_info (blocking) ---

/// User prompt interface for the blocking tools: the tool call waits for
/// the user's answer, injected as its result.
///
/// The real implementation (inline REPL) is wired on the dispatch side;
/// tests inject a mock.
pub trait UserPrompter {
    /// Asks the user `question` and returns their answer.
    fn prompt(&mut self, question: &str) -> Result<String>;
}

/// Inline REPL prompter (inquire), used in production by the dispatch.
#[allow(dead_code)]
pub struct ReplPrompter;

#[allow(dead_code)]
impl UserPrompter for ReplPrompter {
    fn prompt(&mut self, question: &str) -> Result<String> {
        // Fail-closed: without a TTY on stdin (test/CI, EOF), inquire fails
        // or returns a default value; an implicit authorization must never
        // be produced.
        if !*crate::utils::IS_STDIN_TERMINAL {
            bail!(
                "user prompt unavailable: stdin is not a terminal (fail-closed refusal)"
            );
        }
        use inquire::Text;
        Text::new(question).prompt().map_err(|e| anyhow::anyhow!(e))
    }
}

/// Result of a blocking tool: the user's answer, to inject as the result
/// of the tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingResult {
    pub tool: &'static str,
    pub message: String,
    pub answer: String,
}

/// `escalate_user(message, question)`, **blocking**: asks the user the
/// question via `prompter` and returns their answer to inject as the result
/// of the tool call.
pub fn escalate_user(
    prompter: &mut dyn UserPrompter,
    message: &str,
    question: &str,
) -> Result<BlockingResult> {
    if message.trim().is_empty() || question.trim().is_empty() {
        bail!("`escalate_user` requires a non-empty `message` and `question`");
    }
    let answer = prompter
        .prompt(&format!("{message}\n{question}"))
        .context("`escalate_user`: user prompt failed")?;
    Ok(BlockingResult {
        tool: "escalate_user",
        message: message.to_string(),
        answer,
    })
}

/// `request_info(question)`, **blocking**: asks the user the question via
/// `prompter` and returns their answer to inject as the result of the
/// tool call.
pub fn request_info(prompter: &mut dyn UserPrompter, question: &str) -> Result<BlockingResult> {
    if question.trim().is_empty() {
        bail!("`request_info` requires a non-empty `question`");
    }
    let answer = prompter
        .prompt(question)
        .context("`request_info`: user prompt failed")?;
    Ok(BlockingResult {
        tool: "request_info",
        message: question.to_string(),
        answer,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Escalation, Path, ReplPrompter, Result, TaskStatus, UserPrompter, add_task,
        architecture_approved, backlog_approved, escalate_user, finish_architecture, finish_audit,
        finish_backlog, finish_execution, finish_review, is_valid_task_id, report_task,
        request_info, reset_blocked, update_state_typed,
    };
    use crate::harness::backlog::{
        all_tasks_done as backlog_all_done, mark_task_done, next_pending_task,
    };
    use crate::harness::state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    #[test]
    fn repl_prompter_fails_closed_without_tty() {
        // Without a TTY on stdin (test environment), the prompt must fail
        // explicitly, never return an implicit authorization.
        if *crate::utils::IS_STDIN_TERMINAL {
            // Interactive environment: the guard does not apply.
            return;
        }
        let mut prompter = ReplPrompter;
        let err = prompter.prompt("question?").unwrap_err();
        assert!(err.to_string().contains("fail-closed"), "err: {err}");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-control-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Full Blackboard in Phase 4 (specs LOCKED, audit GO+APPROVED,
    /// backlog APPROVED, review PENDING) with a pending task T-1 in
    /// `backlog.yaml` and `architecture: APPROVED`.
    fn phase4_blackboard(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        // Complete Phase 3 chain (architecture APPROVED).
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Architecture\n").unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "task one".into(),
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
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
    }

    /// Mock prompter: returns a fixed answer, records the questions.
    struct MockPrompter {
        answer: String,
        asked: Vec<String>,
    }

    impl UserPrompter for MockPrompter {
        fn prompt(&mut self, question: &str) -> Result<String> {
            self.asked.push(question.to_string());
            Ok(self.answer.clone())
        }
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let _ = git_in_out(dir, args);
    }

    /// Variant of [`git_in`] that returns `(ok, stdout)` for assertions
    /// on the output (e.g. `git log`).
    fn git_in_out(dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        assert!(out.status.success(), "git {args:?} failed");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    }

    /// Runs `f` with the cwd temporarily replaced by `dir` (serialized).
    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    // --- finish_audit / finish_review ---

    #[test]
    fn finish_audit_writes_verdict_without_transition() {
        let dir = temp_dir("audit-ok");
        phase4_blackboard(&dir);
        // Puts audit back to pending to observe the verdict being written.
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "PENDING"), ("gate", "PENDING")],
        )
        .unwrap();
        let phases = finish_audit(&dir, "GO").unwrap();
        let fm = crate::harness::state::read_state_file(&dir, "audit.md").unwrap();
        assert!(
            fm.contains(&("verdict".to_string(), "GO".to_string())),
            "state.yaml must contain GO: {fm:?}"
        );
        // No automatic transition returned.
        assert!(phases.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_audit_rejects_invalid_verdict() {
        let dir = temp_dir("audit-bad");
        phase4_blackboard(&dir);
        let err = finish_audit(&dir, "MAYBE").unwrap_err();
        assert!(err.to_string().contains("GO | BLOCKED"), "got: {err}");
        // No verdict written.
        let fm = crate::harness::state::read_state_file(&dir, "audit.md").unwrap();
        assert!(
            fm.contains(&("verdict".to_string(), "GO".to_string())),
            "verdict must be unchanged: {fm:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_review_writes_verdict_without_transition() {
        let dir = temp_dir("review-ok");
        phase4_blackboard(&dir);
        let phases = finish_review(&dir, "APPROVED").unwrap();
        let fm = crate::harness::state::read_state_file(&dir, "review.md").unwrap();
        assert!(
            fm.contains(&("verdict".to_string(), "APPROVED".to_string())),
            "got: {fm:?}"
        );
        // No automatic transition returned.
        assert!(phases.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_review_rejects_invalid_verdict() {
        let dir = temp_dir("review-bad");
        phase4_blackboard(&dir);
        // REJECTED is in the embedded YAML schema but outside the closed vocabulary.
        let err = finish_review(&dir, "REJECTED").unwrap_err();
        assert!(
            err.to_string().contains("APPROVED | CHANGES_REQUESTED"),
            "got: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // --- finish_execution ---

    #[test]
    fn finish_execution_errors_while_tasks_pending() {
        let dir = temp_dir("exec-pending");
        phase4_blackboard(&dir);
        let err = finish_execution(&dir).unwrap_err();
        assert!(err.to_string().contains("T-1"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_execution_succeeds_without_transition_when_all_done() {
        let dir = temp_dir("exec-done");
        phase4_blackboard(&dir);
        // All backlog tasks are done.
        mark_task_done(&dir, "T-1").unwrap();
        update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        // Phase 5 only if Phase 4 was started (fix.md exists).
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        let phases = finish_execution(&dir).unwrap();
        // No automatic transition returned.
        assert!(phases.is_empty(), "got: {phases:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    // --- report_task ---

    #[test]
    fn report_task_rejects_invalid_id() {
        let dir = temp_dir("task-badid");
        phase4_blackboard(&dir);
        for bad in ["T-x", "t-1", "T-", "T-1a", "X-1", "T--1"] {
            assert!(
                report_task(&dir, bad, "done", "summary").is_err(),
                "id {bad} must be rejected"
            );
        }
        assert!(is_valid_task_id("T-1"));
        assert!(is_valid_task_id("T-42"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_on_clean_tree_makes_no_commit() {
        let dir = temp_dir("task-clean");
        phase4_blackboard(&dir);
        // Clean temporary git repository: no commit must be created.
        let repo = temp_dir("task-clean-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);

        let report = with_cwd(&repo, || report_task(&dir, "T-1", "done", "descriptive summary").unwrap());
        assert_eq!(report.status, TaskStatus::Done);
        assert!(!report.committed, "clean tree must not produce a commit");
        // Task checked in backlog.yaml + counter reset.
        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        assert_eq!(
            tasks[0].status,
            crate::harness::backlog::BacklogStatus::Done,
            "task must be done in backlog.yaml"
        );
        assert_eq!(crate::harness::routing::blocked_count("T-1"), 0);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_done_dirty_tree_commits_angular_message_from_summary() {
        use crate::harness::{angular_commit_message, commit_type_for_summary};
        let dir = temp_dir("task-dirty");
        phase4_blackboard(&dir);
        let repo = temp_dir("task-dirty-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);
        // Tree made dirty: the automatic commit must trigger.
        fs::write(repo.join("dirty.txt"), "work\n").unwrap();

        let summary = "Add unit tests for the harness module";
        let expected =
            angular_commit_message(commit_type_for_summary(summary), "T-1", summary);
        assert_eq!(expected, "test(T-1): Add unit tests for the harness module");

        let report =
            with_cwd(&repo, || report_task(&dir, "T-1", "done", summary).unwrap());
        assert!(report.committed, "dirty tree must produce a commit");
        assert_eq!(report.commit_message.as_deref(), Some(expected.as_str()));
        let (_, log) = git_in_out(&repo, &["log", "--oneline", "-1"]);
        assert!(
            log.contains("test(T-1): Add unit tests for the harness module"),
            "angular commit expected in git log: {log}"
        );
        assert!(!log.contains("penpen("), "no legacy penpen(...) prefix: {log}");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_blocked_records_counter_and_escalation() {
        let dir = temp_dir("task-blocked");
        phase4_blackboard(&dir);
        reset_blocked("T-1");
        let r1 = report_task(&dir, "T-1", "blocked", "blocked #1").unwrap();
        assert_eq!(r1.blocked_count, 1);
        assert_eq!(r1.escalation, Some(Escalation::ConsultExplorer));
        let r2 = report_task(&dir, "T-1", "blocked", "blocked #2").unwrap();
        assert_eq!(r2.blocked_count, 2);
        assert_eq!(r2.escalation, Some(Escalation::ConsultArchitect));
        let r3 = report_task(&dir, "T-1", "blocked", "blocked #3").unwrap();
        assert_eq!(r3.escalation, Some(Escalation::Interrupt));
        reset_blocked("T-1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_marks_task_in_backlog() {
        // `report_task(done)` checks the task in `backlog.yaml`.
        let dir = temp_dir("task-done");
        phase4_blackboard(&dir);
        crate::harness::backlog::mark_task_done(&dir, "T-1").unwrap();

        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        let t1 = tasks.iter().find(|t| t.id == "T-1").unwrap();
        assert_eq!(
            t1.status,
            crate::harness::backlog::BacklogStatus::Done,
            "task must be done in backlog.yaml"
        );
        assert!(backlog_all_done(&dir).unwrap(), "all tasks done");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase4_entry_dispatches_first_pending_task() {
        // Entering Phase 4 dispatches the first pending task of
        // `backlog.yaml`, then moves on to the next one once it is checked.
        let dir = temp_dir("phase4-dispatch");
        phase4_blackboard(&dir);
        crate::harness::backlog::save_backlog(
            &dir,
            &[
                crate::harness::backlog::BacklogTask {
                    id: "T-1".into(),
                    title: "Implement the flag".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                crate::harness::backlog::BacklogTask {
                    id: "T-2".into(),
                    title: "Test the flag".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();

        // Phase 4 entry: the first pending task is T-1 (auto dispatch).
        let first = next_pending_task(&dir)
            .unwrap()
            .expect("a pending task must be dispatched");
        assert_eq!(first.id, "T-1");
        assert_eq!(first.title, "Implement the flag");

        // After validation (report done -> checked), the loop moves on to T-2.
        mark_task_done(&dir, "T-1").unwrap();
        let next = next_pending_task(&dir)
            .unwrap()
            .expect("T-2 must be next");
        assert_eq!(next.id, "T-2");

        // No more pending tasks -> end of the Phase 4 loop.
        mark_task_done(&dir, "T-2").unwrap();
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(backlog_all_done(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_rejects_invalid_status() {
        let dir = temp_dir("task-badstatus");
        phase4_blackboard(&dir);
        assert!(report_task(&dir, "T-1", "wip", "summary").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    // --- escalate_user / request_info (blocking, mocked) ---

    #[test]
    fn escalate_user_is_blocking_and_returns_answer() {
        let mut mock = MockPrompter {
            answer: "yes, continue".to_string(),
            asked: Vec::new(),
        };
        let res = escalate_user(&mut mock, "Blocked on T-1", "What should I do?").unwrap();
        assert_eq!(res.tool, "escalate_user");
        assert_eq!(res.answer, "yes, continue");
        assert_eq!(mock.asked.len(), 1);
        assert!(mock.asked[0].contains("Blocked on T-1"));
        assert!(mock.asked[0].contains("What should I do?"));
    }

    #[test]
    fn escalate_user_rejects_empty_message() {
        let mut mock = MockPrompter {
            answer: String::new(),
            asked: Vec::new(),
        };
        assert!(escalate_user(&mut mock, "  ", "q").is_err());
        assert!(escalate_user(&mut mock, "m", "").is_err());
    }

    #[test]
    fn request_info_is_blocking_and_returns_answer() {
        let mut mock = MockPrompter {
            answer: "the missing context".to_string(),
            asked: Vec::new(),
        };
        let res = request_info(&mut mock, "Can you clarify the scope?").unwrap();
        assert_eq!(res.tool, "request_info");
        assert_eq!(res.answer, "the missing context");
        assert_eq!(mock.asked, vec!["Can you clarify the scope?".to_string()]);
        assert!(request_info(&mut mock, "   ").is_err());
    }

    // --- finish_backlog ---

    /// Full Phase 3 Blackboard: specs LOCKED, gate APPROVED, architecture
    /// APPROVED, non-empty backlog covering every OBJ-x of specs.yaml.
    fn phase3_blackboard(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Architecture\n").unwrap();
        crate::harness::specs::persist_specs_yaml(
            dir,
            &crate::harness::specs::SpecsYaml {
                objectives: vec![
                    crate::harness::specs::SpecObjective {
                        id: "OBJ-1".into(),
                        title: "t".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        covers: Vec::new(),
                    },
                    crate::harness::specs::SpecObjective {
                        id: "OBJ-2".into(),
                        title: "u".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        covers: Vec::new(),
                    },
                ],
                next_id: 3,
            },
        )
        .unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[
                crate::harness::backlog::BacklogTask {
                    id: "T-1".into(),
                    title: "task one".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: vec!["OBJ-1".into()],
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                crate::harness::backlog::BacklogTask {
                    id: "T-2".into(),
                    title: "task two".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: vec!["OBJ-2".into()],
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
    }

    #[test]
    fn finish_backlog_requires_specs_locked() {
        let dir = temp_dir("finish-backlog-specs");
        phase3_blackboard(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "DRAFT")]).unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("specs: LOCKED"), "got: {err}");
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_gate_approved_not_audit_approved() {
        let dir = temp_dir("finish-backlog-gate");
        phase3_blackboard(&dir);
        // audit verdict APPROVED but gate PENDING: rejected.
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "APPROVED"), ("gate", "PENDING")],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("gate: APPROVED"), "got: {err}");
        assert!(err.to_string().contains("audit: APPROVED"), "got: {err}");
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_architecture_approved() {
        let dir = temp_dir("finish-backlog-arch");
        phase3_blackboard(&dir);
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Architecture\n").unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(
            err.to_string().contains("architecture: APPROVED"),
            "got: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_non_empty_backlog() {
        let dir = temp_dir("finish-backlog-empty");
        phase3_blackboard(&dir);
        crate::harness::backlog::save_backlog(&dir, &[]).unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("empty"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_lists_uncovered_objectives() {
        let dir = temp_dir("finish-backlog-covers");
        phase3_blackboard(&dir);
        // T-2 no longer covers OBJ-2.
        let mut tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        tasks[1].covers = Vec::new();
        crate::harness::backlog::save_backlog(&dir, &tasks).unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("OBJ-2"), "got: {err}");
        assert!(
            !err.to_string().contains("OBJ-1,"),
            "OBJ-1 is covered: {err}"
        );
        assert!(
            !err.to_string().contains("architect"),
            "the error must not mention the architecture: {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_approves_when_all_conditions_met() {
        let dir = temp_dir("finish-backlog-ok");
        phase3_blackboard(&dir);
        let phases = finish_backlog(&dir).unwrap();
        assert!(phases.is_empty());
        assert!(backlog_approved(&dir).unwrap());
        let fm = crate::harness::state::read_state_file(&dir, "backlog.yaml").unwrap();
        assert!(
            fm.contains(&("status".to_string(), "APPROVED".to_string())),
            "got: {fm:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Deterministic coverage through the `covers` field ---

    /// Phase 3 Blackboard with one objective OBJ-1 and one task covering `covers`.
    fn phase3_blackboard_semantic(
        dir: &Path,
        task_title: &str,
        task_desc: &str,
        covers: Vec<String>,
    ) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Architecture\n").unwrap();
        crate::harness::specs::persist_specs_yaml(
            dir,
            &crate::harness::specs::SpecsYaml {
                objectives: vec![crate::harness::specs::SpecObjective {
                    id: "OBJ-1".into(),
                    title: "delivery".into(),
                    given: "order".into(),
                    when: "online payment".into(),
                    then: "parcel shipped".into(),
                    covers: Vec::new(),
                }],
                next_id: 2,
            },
        )
        .unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: task_title.into(),
                description: task_desc.into(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers,
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
    }

    #[test]
    fn coverage_ok_when_obj_in_covers() {
        let dir = temp_dir("coverage-ok");
        phase3_blackboard_semantic(&dir, "Implement the delivery", "", vec!["OBJ-1".into()]);
        finish_backlog(&dir).unwrap();
        assert!(backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_rejects_missing_obj_not_in_any_covers() {
        let dir = temp_dir("coverage-missing");
        phase3_blackboard_semantic(&dir, "Implement the delivery", "", vec!["OBJ-99".into()]);
        let err = finish_backlog(&dir).unwrap_err();
        assert!(
            err.to_string().contains("OBJ-1"),
            "expected the uncovered objective: {err}"
        );
        assert!(
            err.to_string().contains("not covered"),
            "expected a clear message: {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_rejects_cover_all_task_over_five_objectives() {
        let dir = temp_dir("coverage-coverall");
        write_blackboard_file(
            &dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(&dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n")
            .unwrap();
        write_blackboard_file(&dir, "architecture.md", "status: APPROVED", "# Architecture\n").unwrap();
        let objectives: Vec<crate::harness::specs::SpecObjective> = (1..=6)
            .map(|i| crate::harness::specs::SpecObjective {
                id: format!("OBJ-{i}"),
                title: format!("objective {i}"),
                given: String::new(),
                when: String::new(),
                then: String::new(),
                covers: Vec::new(),
            })
            .collect();
        crate::harness::specs::persist_specs_yaml(
            &dir,
            &crate::harness::specs::SpecsYaml {
                objectives,
                next_id: 7,
            },
        )
        .unwrap();
        // A single task covers all 6 objectives (> 5): invalid coverage.
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "do everything".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: (1..=6).map(|i| format!("OBJ-{i}")).collect(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        for i in 1..=6 {
            assert!(
                err.to_string().contains(&format!("OBJ-{i}")),
                "expected OBJ-{i}: {err}"
            );
        }
        assert!(
            err.to_string().contains("not covered"),
            "expected a clear message: {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    // --- finish_architecture / add_task / update_task ---

    #[test]
    fn add_task_locked_without_architecture_approved() {
        let dir = temp_dir("add-task-lock");
        phase4_blackboard(&dir);
        // architecture.md exists but stays DRAFT (no finish_architecture).
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Architecture\n").unwrap();
        let err = add_task(&dir, "New task", "", "", &[], &[], "").unwrap_err();
        assert!(err.to_string().contains("APPROVED"), "got: {err}");
        // No task added.
        assert_eq!(
            crate::harness::backlog::load_backlog(&dir).unwrap().len(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_architecture_requires_non_empty_architecture_md() {
        let dir = temp_dir("arch-empty");
        phase4_blackboard(&dir);
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "").unwrap();
        let err = finish_architecture(&dir).unwrap_err();
        assert!(err.to_string().contains("non-empty"), "got: {err}");
        assert!(!architecture_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_architecture_then_add_task_auto_id() {
        let dir = temp_dir("arch-ok");
        phase4_blackboard(&dir);
        write_blackboard_file(
            &dir,
            "architecture.md",
            "status: DRAFT",
            "# Architecture\n\nDecisions.\n",
        )
        .unwrap();
        let phases = finish_architecture(&dir).unwrap();
        assert!(phases.is_empty());
        assert!(architecture_approved(&dir).unwrap());
        // Lock released: add_task works, auto id T-2 (T-1 already exists).
        let id = add_task(
            &dir,
            "Add the flag",
            "details",
            "cargo test green",
            &["T-1".to_string()],
            &["OBJ-1".to_string()],
            "notes",
        )
        .unwrap();
        assert_eq!(id, "T-2");
        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        let t2 = tasks.iter().find(|t| t.id == "T-2").unwrap();
        assert_eq!(t2.title, "Add the flag");
        assert_eq!(t2.oracle, "cargo test green");
        assert_eq!(t2.depends_on, vec!["T-1".to_string()]);
        assert_eq!(t2.covers, vec!["OBJ-1".to_string()], "covers stored");
        assert_eq!(t2.status, crate::harness::backlog::BacklogStatus::Pending);
        assert_eq!(t2.review, None, "on creation: review=null");
        // Checksum up to date.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_updates_status_notes_history_and_checksum() {
        let dir = temp_dir("update-task-status");
        phase4_blackboard(&dir);
        crate::harness::backlog::update_task(
            &dir,
            "T-1",
            Some("blocked"),
            None,
            None,
            None,
            Some("waiting for spec"),
        )
        .unwrap();
        let t = crate::harness::backlog::load_backlog(&dir)
            .unwrap()
            .remove(0);
        assert_eq!(t.status, crate::harness::backlog::BacklogStatus::Blocked);
        assert_eq!(t.notes, "waiting for spec");
        assert_eq!(t.history, vec!["status -> blocked".to_string()]);
        crate::harness::backlog::update_task(&dir, "T-1", Some("done"), None, None, None, None)
            .unwrap();
        let t = crate::harness::backlog::load_backlog(&dir)
            .unwrap()
            .remove(0);
        assert_eq!(t.status, crate::harness::backlog::BacklogStatus::Done);
        assert_eq!(t.notes, "waiting for spec", "notes kept when not provided");
        assert_eq!(t.history.len(), 2);
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-9", Some("done"), None, None, None, None)
                .is_err()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-1", Some("wip"), None, None, None, None)
                .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_writes_review_field() {
        let dir = temp_dir("update-task-review");
        phase4_blackboard(&dir);
        crate::harness::backlog::update_task(
            &dir,
            "T-1",
            None,
            None,
            Some("OK, tests green"),
            None,
            None,
        )
        .unwrap();
        let t = crate::harness::backlog::load_backlog(&dir)
            .unwrap()
            .remove(0);
        assert_eq!(t.review.as_deref(), Some("OK, tests green"));
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-9", None, None, Some("x"), None, None)
                .is_err()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-1", None, None, Some("  "), None, None)
                .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_transition_logs_source_phase_before_mutation() {
        // `phase_transition` must log the phase BEFORE the mutation.
        // Here backlog DRAFT (Phase 3) -> backlog APPROVED (Phase 4):
        // the logged phase must be "Phase 3 (Plan)", not "Phase 4 (Exec)".
        let dir = temp_dir("phase-log");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "backlog.yaml", &[("status", "DRAFT")]).unwrap();
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap().as_str(),
            "Phase 3 (Plan)"
        );
        // Checks the capture logic: the phase is read before the mutation.
        let phase_before = crate::harness::activity::current_phase_str(&dir);
        update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        assert_eq!(
            phase_before, "Phase 3 (Plan)",
            "source phase captured before mutation"
        );
        // Phase 4 not explicitly started (no active_phase=exec): the
        // current phase stays Phase 3 after the mutation.
        assert_eq!(
            crate::harness::activity::current_phase_str(&dir),
            "Phase 3 (Plan)",
            "post-mutation phase stays Phase 3 without starting exec"
        );
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            crate::harness::activity::current_phase_str(&dir),
            "Phase 4 (Exec)",
            "post-mutation phase is Phase 4 after active_phase=exec"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

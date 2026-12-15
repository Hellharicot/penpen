//! The tools pilots use to drive the phases, and those that ask the user a question.
//! None of them moves to the next phase: that is done with `:next`.
use crate::harness::CommitType;
use crate::harness::attempts::{forget_task, record_failure, report_scope_gap};
use crate::harness::git_commit_task;
use crate::harness::state::{Phase, Status, update_state_typed};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

pub const CONTROL_TOOLS: [&str; 11] = [
    "route_task",
    "finish_specs",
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

pub fn is_control_tool(name: &str) -> bool {
    CONTROL_TOOLS.contains(&name)
}

/// `escalate_user` and `request_info` block until `prompter` returns the user's answer.
pub fn eval_control_tool_in(
    dir: &Path,
    prompter: &mut dyn UserPrompter,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<Value> {
    use serde_json::json;
    // Read before the tool runs: `finish_backlog` would already make it Phase 4.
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
        "finish_specs" => {
            finish_specs(dir)?;
            log_phase_transition(tool, "specs finished");
            Ok(json!({
                "tool": tool,
                "next": "End your turn with a short summary: the user is then asked to go on.",
            }))
        }
        "finish_execution" => {
            let summary = arguments["summary"].as_str().unwrap_or_default();
            let transitions = finish_execution(dir, summary)?;
            log_phase_transition(tool, "execution finished");
            Ok(json!({
                "tool": tool,
                "file": EXECUTION_FILE,
                "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
                "next": "End your turn with one sentence: the user is then asked to start the review.",
            }))
        }
        "route_task" => {
            let next = arguments["next"].as_str().unwrap_or_default();
            let instructions = arguments["instructions"].as_str().unwrap_or_default();
            let route = crate::harness::lead::choose(dir, next, instructions)?;
            Ok(json!({
                "tool": tool,
                "next": route.next.as_str(),
                "then": "End your turn now, in one sentence: the harness goes on with your choice.",
            }))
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
            let commit_type = arguments["type"].as_str().unwrap_or_default();
            let title = arguments["title"].as_str().unwrap_or_default();
            let missing_scope = arguments["missing_scope"].as_str().unwrap_or_default();
            let mut summary = summary.to_string();
            let misses_scope = status == "blocked" && !missing_scope.trim().is_empty();
            if misses_scope {
                summary = format!(
                    "Missing in the outline: {}\n\n{summary}",
                    missing_scope.trim()
                );
            }
            if misses_scope
                && is_valid_task_id(task_id)
                && report_scope_gap(task_id, &format!("The developer stopped. {summary}"))
            {
                let event =
                    format!("%dev% stopped, and %outliner% completes the outline. {summary}");
                crate::harness::lead::tell(dir, task_id, &event);
                return Ok(json!({
                    "tool": tool,
                    "task_id": task_id,
                    "status": "blocked",
                    "next": "End your turn: the outline is completed, then you go on with it.",
                }));
            }
            let report = report_task(dir, task_id, status, commit_type, title, &summary)?;
            Ok(json!({
                "tool": tool,
                "task_id": report.task_id,
                "status": match report.status { TaskStatus::Done => "done", TaskStatus::Blocked => "blocked" },
                "committed": report.committed,
                "commit_message": report.commit_message,
                "failures": report.failures,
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

pub const AUDIT_VERDICTS: [&str; 2] = ["GO", "BLOCKED"];

pub const REVIEW_VERDICTS: [&str; 2] = ["APPROVED", "CHANGES_REQUESTED"];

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

/// Locks nothing: the user does.
pub fn finish_specs(dir: &Path) -> Result<()> {
    if specs_yaml_objectives(dir)?.is_empty() {
        bail!("`finish_specs` rejected: `specs.yaml` has no objective yet");
    }
    crate::harness::routing::set_specs_finished(true);
    crate::harness::routing::set_next_prompted(false);
    Ok(())
}

pub fn finish_audit(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &AUDIT_VERDICTS, "finish_audit")?;
    update_state_typed(dir, "audit.md", &[("verdict", verdict)])?;
    // A new verdict is a new question for the user.
    crate::harness::routing::set_next_prompted(false);
    Ok(Vec::new())
}

pub fn finish_review(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    update_state_typed(dir, "review.md", &[("verdict", verdict)])?;
    crate::harness::routing::set_next_prompted(false);
    Ok(Vec::new())
}

/// Set by the planner, it unlocks `add_task`. Requires a non-empty `architecture.md`.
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
    Ok(Vec::new())
}

pub fn architecture_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, "architecture.md")?;
    Ok(state.status == Some(Status::Approved))
}

/// Requires `architecture: APPROVED`.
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

#[cfg(test)]
pub fn backlog_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, "backlog.yaml")?;
    Ok(state.status == Some(Status::Approved))
}

fn specs_yaml_objectives(dir: &Path) -> Result<Vec<crate::harness::specs::SpecObjective>> {
    let specs = crate::harness::specs::load_specs_yaml(dir)?;
    Ok(specs.objectives)
}

/// A task covering more objectives is a catch-all, and does not count as coverage.
const MAX_COVERS_PER_TASK: usize = 5;

/// The objectives that no valid task covers, sorted.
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

/// Requires `specs: LOCKED`, `gate: APPROVED` (the audit verdict is not enough),
/// `architecture: APPROVED`, and tasks covering every objective of `specs.yaml`.
pub fn finish_backlog(dir: &Path) -> Result<Vec<Phase>> {
    let spec = crate::harness::state::spec_state(dir)?;
    if spec.status != Some(Status::Locked) {
        bail!("`finish_backlog` locked: requires `specs: LOCKED` in `state.yaml`");
    }
    let audit = crate::harness::state::audit_state(dir)?;
    if !audit.gate.is_some_and(|v| v.is_passed()) {
        bail!(
            "`finish_backlog` locked: requires `gate: APPROVED` or `SKIPPED` in `state.yaml` (never `audit: APPROVED` — audit GO+APPROVED is not enough)"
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
    crate::harness::routing::set_next_prompted(false);
    Ok(Vec::new())
}

/// Written by the lead at the end of the execution, for the review.
pub const EXECUTION_FILE: &str = "execution.md";

pub fn finish_execution(dir: &Path, summary: &str) -> Result<Vec<Phase>> {
    if summary.trim().is_empty() {
        bail!("`summary` is empty: write the summary of the execution, for the reviewer");
    }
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
    crate::harness::state::write_body(dir, EXECUTION_FILE, summary)?;
    update_state_typed(dir, EXECUTION_FILE, &[("status", "APPROVED")])?;
    Ok(Vec::new())
}

/// Set by the lead with its summary, it lets the review start.
pub fn execution_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, EXECUTION_FILE)?;
    Ok(state.status == Some(crate::harness::state::Status::Approved))
}

pub fn is_valid_task_id(task_id: &str) -> bool {
    match task_id.strip_prefix("T-") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReport {
    pub task_id: String,
    pub status: TaskStatus,
    pub committed: bool,
    pub commit_message: Option<String>,
    pub failures: usize,
}

/// `done` commits the working tree if it is dirty. `blocked` leaves the task pending, and
/// keeps the reason for the next attempt.
pub fn report_task(
    dir: &Path,
    task_id: &str,
    status: &str,
    commit_type: &str,
    title: &str,
    summary: &str,
) -> Result<TaskReport> {
    if !is_valid_task_id(task_id) {
        bail!("Invalid task_id `{task_id}` (expected `^T-\\d+$`, e.g. T-1)");
    }
    let status = TaskStatus::parse(status)?;
    match status {
        TaskStatus::Done => {
            let commit_type = CommitType::parse(commit_type)?;
            crate::harness::backlog::mark_task_done(dir, task_id)?;
            let tasks = crate::harness::backlog::load_backlog(dir)?;
            let task = tasks
                .into_iter()
                .find(|t| t.id == task_id)
                .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`"))?;
            let title = match title.trim() {
                "" => &task.title,
                title => title,
            };
            let commit_message =
                crate::harness::angular_commit_message(commit_type, task_id, title);
            let committed = git_commit_task(task_id, commit_type, title, summary)?;
            forget_task(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed,
                commit_message: committed.then_some(commit_message),
                failures: 0,
            })
        }
        TaskStatus::Blocked => {
            let failures = record_failure(task_id, summary);
            let event = format!("%dev% reported {task_id} as blocked:\n\n{summary}");
            crate::harness::lead::tell(dir, task_id, &event);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed: false,
                commit_message: None,
                failures,
            })
        }
    }
}

/// Where the blocking tools ask their question; tests answer with a mock.
pub trait UserPrompter {
    fn prompt(&mut self, question: &str) -> Result<String>;
}

pub struct ReplPrompter;

impl UserPrompter for ReplPrompter {
    fn prompt(&mut self, question: &str) -> Result<String> {
        // Without a TTY, inquire fails or returns a default value, which must never
        // pass for the user's consent.
        if !*crate::utils::IS_STDIN_TERMINAL {
            crate::harness::approval::tell_refused("the question was not answered");
            bail!("user prompt unavailable: stdin is not a terminal (fail-closed refusal)");
        }
        use inquire::Text;
        Text::new(question).prompt().map_err(|e| anyhow::anyhow!(e))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingResult {
    pub tool: &'static str,
    pub message: String,
    pub answer: String,
}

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
        Path, ReplPrompter, TaskStatus, UserPrompter, backlog_approved, finish_backlog,
        finish_execution, report_task, update_state_typed,
    };

    use crate::harness::state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    #[test]
    fn repl_prompter_fails_closed_without_tty() {
        if *crate::utils::IS_STDIN_TERMINAL {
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
        write_blackboard_file(
            dir,
            "architecture.md",
            "status: APPROVED",
            "# Architecture\n",
        )
        .unwrap();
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
                outline: None,
            }],
        )
        .unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let _ = git_in_out(dir, args);
    }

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

    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    #[test]
    fn finish_execution_errors_while_tasks_pending() {
        let dir = temp_dir("exec-pending");
        phase4_blackboard(&dir);
        let err = finish_execution(&dir, "summary").unwrap_err();
        assert!(err.to_string().contains("T-1"), "got: {err}");
        assert!(!dir.join(super::EXECUTION_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_on_clean_tree_makes_no_commit() {
        let dir = temp_dir("task-clean");
        phase4_blackboard(&dir);
        let repo = temp_dir("task-clean-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);

        let report = with_cwd(&repo, || {
            report_task(&dir, "T-1", "done", "feat", "", "descriptive summary").unwrap()
        });
        assert_eq!(report.status, TaskStatus::Done);
        assert!(!report.committed, "clean tree must not produce a commit");
        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        assert_eq!(
            tasks[0].status,
            crate::harness::backlog::BacklogStatus::Done,
            "task must be done in backlog.yaml"
        );
        assert_eq!(crate::harness::attempts::failure_count("T-1"), 0);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_done_dirty_tree_commits_angular_message_from_summary() {
        let dir = temp_dir("task-dirty");
        phase4_blackboard(&dir);
        let repo = temp_dir("task-dirty-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);
        fs::write(repo.join("dirty.txt"), "work\n").unwrap();

        let summary = "Add unit tests for the harness module";
        let expected = format!("test(T-1): {summary}");
        assert_eq!(expected, "test(T-1): Add unit tests for the harness module");

        let report = with_cwd(&repo, || {
            report_task(&dir, "T-1", "done", "test", summary, "More about it").unwrap()
        });
        assert!(report.committed, "dirty tree must produce a commit");
        assert_eq!(report.commit_message.as_deref(), Some(expected.as_str()));
        let (_, log) = git_in_out(&repo, &["log", "--oneline", "-1"]);
        assert!(
            log.contains("test(T-1): Add unit tests for the harness module"),
            "angular commit expected in git log: {log}"
        );
        assert!(
            !log.contains("penpen("),
            "no legacy penpen(...) prefix: {log}"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    fn phase3_blackboard(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(
            dir,
            "architecture.md",
            "status: APPROVED",
            "# Architecture\n",
        )
        .unwrap();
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
                        examples: Vec::new(),
                        covers: Vec::new(),
                    },
                    crate::harness::specs::SpecObjective {
                        id: "OBJ-2".into(),
                        title: "u".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        examples: Vec::new(),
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
                    outline: None,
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
                    outline: None,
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
        write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Architecture\n",
        )
        .unwrap();
        let objectives: Vec<crate::harness::specs::SpecObjective> = (1..=6)
            .map(|i| crate::harness::specs::SpecObjective {
                id: format!("OBJ-{i}"),
                title: format!("objective {i}"),
                given: String::new(),
                when: String::new(),
                then: String::new(),
                examples: Vec::new(),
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
                outline: None,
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
}

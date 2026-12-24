use anyhow::{Result, bail};
use serde_json::Value;

pub(super) const CONTROL_TOOLS: [&str; 12] = [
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
    "release_deliverable",
    "add_task",
];

pub fn is_control_tool(name: &str) -> bool {
    CONTROL_TOOLS.contains(&name)
}

pub(super) const AUDIT_VERDICTS: [&str; 2] = ["GO", "BLOCKED"];

pub(super) const REVIEW_VERDICTS: [&str; 2] = ["APPROVED", "CHANGES_REQUESTED"];

pub(super) fn validate_verdict(verdict: &str, allowed: &[&str], tool: &str) -> Result<()> {
    if allowed.contains(&verdict) {
        Ok(())
    } else {
        bail!(
            "Invalid verdict `{verdict}` for `{tool}` (expected {})",
            allowed.join(" | ")
        )
    }
}

pub(super) fn log_phase_transition(phase: &str, tool: &str, detail: &str) {
    if let Ok(dir_h) = crate::infra::harness::workspace::project::project_harness_dir() {
        let _ = crate::infra::harness::logs::activity::append_activity(
            &dir_h,
            crate::infra::harness::logs::activity::DEFAULT_ACTIVITY_LOG_MAX_LINES,
            phase,
            0,
            &crate::infra::harness::logs::activity::HarnessEvent {
                event: "phase_transition",
                tool,
                detail,
                ..Default::default()
            },
        );
    }
}

pub(super) fn req_control_str<'a>(
    arguments: &'a serde_json::Value,
    tool: &str,
    key: &str,
) -> Result<&'a str> {
    arguments
        .get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `{key}` for {tool}"))
}

pub(super) fn list_argument(arguments: &Value, key: &str) -> Vec<String> {
    let items = arguments[key].as_array().into_iter().flatten();
    items.filter_map(|v| v.as_str().map(String::from)).collect()
}

/// What a review found against an objective of the deliverable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Defect {
    pub objective: String,
    pub finding: String,
}

pub(super) fn defects_argument(arguments: &Value) -> Vec<Defect> {
    let items = arguments["defects"].as_array().into_iter().flatten();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().trim().to_string();
    items
        .map(|v| Defect {
            objective: text(v, "objective"),
            finding: text(v, "finding"),
        })
        .collect()
}

pub(super) fn is_valid_task_id(task_id: &str) -> bool {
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
    pub(super) fn parse(v: &str) -> Result<TaskStatus> {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockingResult {
    pub(super) message: String,
    pub(super) answer: String,
}

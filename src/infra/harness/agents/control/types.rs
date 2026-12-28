use anyhow::{Context, Result, bail};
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

/// Parses the `tests` array passed to `report_task` (required when `require_present` is true,
/// i.e. when `status` is `done`).
pub fn parse_reported_tests(
    arguments: &Value,
    require_present: bool,
) -> Result<Vec<crate::infra::harness::board::run::ReportedTest>> {
    use crate::infra::harness::board::run::{ReportedTest, TestChange, TestKind};
    let Some(raw) = arguments.get("tests") else {
        if require_present {
            anyhow::bail!(
                "`tests` is required for `report_task` when `status` is `done` (pass `[]` if no test was added or updated)"
            );
        }
        return Ok(Vec::new());
    };
    if raw.is_null() {
        if require_present {
            anyhow::bail!(
                "`tests` is required for `report_task` when `status` is `done` (pass `[]` if no test was added or updated)"
            );
        }
        return Ok(Vec::new());
    }
    let items = raw
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("`tests` for `report_task` must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("`tests[{idx}]` for `report_task` must be an object"))?;
        let file = obj
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("`tests[{idx}].file` for `report_task` must be a non-empty string")
            })?
            .to_string();
        let kind_raw = obj.get("kind").and_then(Value::as_str).ok_or_else(|| {
            anyhow::anyhow!("`tests[{idx}].kind` for `report_task` must be a string")
        })?;
        let kind = TestKind::parse(kind_raw)?;
        let change = match obj.get("change").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => TestChange::parse(raw)?,
            _ => TestChange::New,
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        out.push(ReportedTest {
            file,
            name,
            kind,
            change,
            flags: Vec::new(),
            note,
        });
    }
    Ok(out)
}

use crate::infra::harness::board::run::{DefectKind, FinalDefect};

/// What a review found: either a broken objective (`DefectKind::Objective`) or a failing
/// repository invariant (`DefectKind::Invariant`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Defect {
    pub objective: String,
    pub finding: String,
    pub kind: DefectKind,
}

impl Defect {
    pub(super) fn into_final_defect(self) -> FinalDefect {
        FinalDefect {
            objective: self.objective,
            finding: self.finding,
            kind: self.kind,
        }
    }

    pub(super) fn from_final_defect(d: FinalDefect) -> Self {
        Self {
            objective: d.objective,
            finding: d.finding,
            kind: d.kind,
        }
    }
}

pub(super) fn defects_argument(arguments: &Value) -> Result<Vec<Defect>> {
    let Some(items) = arguments.get("defects") else {
        return Ok(Vec::new());
    };
    let Some(items) = items.as_array() else {
        bail!("`defects` must be an array");
    };
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().trim().to_string();
    let mut out = Vec::with_capacity(items.len());
    for (idx, v) in items.iter().enumerate() {
        let kind = match v.get("kind") {
            None | Some(Value::Null) => DefectKind::Objective,
            Some(Value::String(raw)) => {
                DefectKind::parse(raw).with_context(|| format!("Invalid `defects[{idx}].kind`"))?
            }
            Some(_) => bail!("`defects[{idx}].kind` must be `objective` or `invariant`"),
        };
        out.push(Defect {
            objective: text(v, "objective"),
            finding: text(v, "finding"),
            kind,
        });
    }
    Ok(out)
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

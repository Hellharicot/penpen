use crate::infra::harness::board::run::{TaskRun, TaskStatus};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::ops::Deref;

pub const BACKLOG_FILE: &str = "backlog.toml";

/// A slice of the feature that can be tested and reviewed on its own: the objectives it
/// covers, the tasks that build them, and the command that accepts it as a whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deliverable {
    pub id: String,
    pub title: String,
    /// The increment it is planned from: its build reads the specs and the architecture
    /// of that one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub increment: String,
    #[serde(default)]
    pub description: String,
    /// `US-x` user story of `stories.toml` that this deliverable implements (`1 US = 1 D`).
    /// Empty for legacy plans, pure removal deliverables, or harness-created review follow-ups.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub story: String,
    /// Harness-created review follow-up deliverable (exempt from `1 US = 1 D` even after defects clear).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub followup: bool,
    /// `OBJ-x` objectives of `specs.toml` that it delivers.
    #[serde(default)]
    pub covers: Vec<String>,
    /// Objectives that its increment removed from the specs, while an earlier deliverable
    /// had delivered them: it takes their behavior out, and never changes that deliverable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removes: Vec<String>,
    /// Deliverables that must be finished before it starts.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Durable exploration file names (from `explorations/pinned/`) attached as context for
    /// this deliverable's execution tasks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explorations: Vec<String>,
    /// Succeeds (exit code 0) only when the whole deliverable works.
    #[serde(default)]
    pub acceptance: String,
    /// The Conventional Commits type of its commit, such as `feat`.
    #[serde(default = "default_commit_type", rename = "type")]
    pub commit_type: String,
    /// The part of the code it changes, for its commit: `feat(cart): …`. Empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// The commit of the work branch when it was planned: what the build changed since may
    /// not be in its plan. Set by PenPen, never by an agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub planned_at: String,
    #[serde(default)]
    pub tasks: Vec<PlannedTask>,
}

pub(super) fn default_commit_type() -> String {
    "feat".to_string()
}

/// Returns true when `name` is a safe plain file stem inside `explorations/pinned/`.
pub(crate) fn is_plain_exploration_name(name: &str) -> bool {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains("..")
    {
        return false;
    }
    let mut components = std::path::Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// Normalizes and validates a single exploration name from tool input.
/// Strips an optional leading `pinned/` and a single trailing `.md`.
pub(crate) fn normalize_exploration_name(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix("pinned/").unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix(".md").unwrap_or(trimmed).trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !is_plain_exploration_name(trimmed) {
        bail!(
            "Invalid exploration name `{raw}`: expected a plain file name without path separators or `..`"
        );
    }
    Ok(Some(trimmed.to_string()))
}

/// Validates and deduplicates exploration names attached to a deliverable.
pub(crate) fn clean_exploration_names(names: Vec<String>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in names {
        let Some(name) = normalize_exploration_name(&raw)? else {
            continue;
        };
        if !out.iter().any(|v| v == &name) {
            out.push(name);
        }
    }
    Ok(out)
}

impl Deliverable {
    pub fn acceptance_command(&self) -> &str {
        self.acceptance.trim().trim_matches('`').trim()
    }
}

/// A task as the plan describes it. A field of the run, such as `status`, is refused: it
/// would be ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub oracle: String,
    /// Tasks of the same deliverable only: a deliverable is built on its own.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// `OBJ-x` objectives of its deliverable that this task covers.
    #[serde(default)]
    pub covers: Vec<String>,
    /// From the backlogger, for whoever implements it.
    #[serde(default)]
    pub notes: String,
    /// True when the task only validates existing behavior via its `oracle` and is not expected
    /// to edit code unless the oracle fails.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub validation_only: bool,
}

impl PlannedTask {
    pub fn success_command(&self) -> &str {
        self.oracle.trim().trim_matches('`').trim()
    }
}

/// A task of the plan with what happened to it, to read. Each part is written on its own:
/// the plan with the functions below, the run with those of [`run`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BacklogTask {
    pub plan: PlannedTask,
    pub run: TaskRun,
    /// The id of its deliverable.
    pub deliverable: String,
}

impl Deref for BacklogTask {
    type Target = PlannedTask;

    fn deref(&self) -> &PlannedTask {
        &self.plan
    }
}

/// A task the harness has not touched yet, outside of any deliverable.
impl From<PlannedTask> for BacklogTask {
    fn from(plan: PlannedTask) -> Self {
        Self {
            plan,
            ..Default::default()
        }
    }
}

impl BacklogTask {
    pub fn status(&self) -> TaskStatus {
        self.run.status
    }
}

#[derive(Debug, Default)]
pub struct DeliverableChange {
    pub title: Option<String>,
    pub description: Option<String>,
    pub story: Option<String>,
    pub covers: Option<Vec<String>>,
    pub depends_on: Option<Vec<String>>,
    pub explorations: Option<Vec<String>>,
    pub acceptance: Option<String>,
    pub commit_type: Option<String>,
    pub scope: Option<String>,
    pub removes: Option<Vec<String>>,
}

#[derive(Debug, Default)]
pub struct TaskChange {
    pub title: Option<String>,
    pub description: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub covers: Option<Vec<String>>,
    pub notes: Option<String>,
    pub oracle: Option<String>,
    pub validation_only: Option<bool>,
}

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{create_dir_all, read_to_string};
use std::path::{Path, PathBuf};

pub const RUN_FILE: &str = "run.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    #[default]
    Pending,
    /// Its success command passed.
    Done,
    /// The user accepted it without its check.
    Accepted,
    /// A newer increment replaced it before it started. Kept visible, never forgotten.
    Superseded,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Accepted => "accepted",
            Self::Superseded => "superseded",
        }
    }

    /// Done, accepted or superseded: nothing more runs for it.
    pub fn is_closed(self) -> bool {
        self != Self::Pending
    }

    pub fn is_superseded(self) -> bool {
        self == Self::Superseded
    }

    /// Only successful work satisfies another task's dependency.
    pub fn is_successful(self) -> bool {
        matches!(self, Self::Done | Self::Accepted)
    }
}

/// Lines of a file, from 1, both included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSpan {
    pub file: String,
    pub start: usize,
    pub end: usize,
    /// What it is for, in a few words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    /// What the task may change or create, from the project root.
    pub files: Vec<String>,
    pub body: String,
    /// The code that the developer starts from. See `agents::handoff`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff: Vec<CodeSpan>,
    /// The code already does what the task asks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_done: bool,
    /// The code it describes.
    #[serde(default)]
    pub commit: String,
    /// Latest verified commit base for scope checks; defaults to `commit` when empty.
    /// Kept separate so `commit` continues to record the exact snapshot traced by `PenTrace`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope_commit: String,
    /// SHA-256 of each target and cited file when outlined (empty string when absent).
    /// Lets outlines survive commits that did not touch those files.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blobs: BTreeMap<String, String>,
}

impl Outline {
    /// Returns the commit base used by scope checks, falling back to `commit`.
    pub fn scope_base(&self) -> &str {
        if self.scope_commit.is_empty() {
            &self.commit
        } else {
            &self.scope_commit
        }
    }
}

/// What the last trace of a task started from. The code may change before it ends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tracing {
    pub commit: String,
    /// See [`Outline::scope_commit`]: what the harness committed while it was traced.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope_commit: String,
    /// A hash of the task as it was planned, which can still change before it starts.
    pub plan: String,
    /// It was traced before its turn, and has not started yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_ahead: bool,
    /// The outline before this trace can be kept, and added to.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub amends: bool,
}

impl Tracing {
    pub fn scope_base(&self) -> &str {
        if self.scope_commit.is_empty() {
            &self.commit
        } else {
            &self.scope_commit
        }
    }
}

/// Axis-C classification of a test added or updated by a task (TDD relation to the change).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestKind {
    /// Fails before the task change (or targets a new API) and passes after.
    SpecOrBugfix,
    /// Compiles and passes already before the change; guards existing behavior during work.
    Characterization,
    /// Permanent structural or architectural invariant of the repository.
    Architecture,
    /// Transient check for a task (rename, migration); run via oracle/temp script, not shipped.
    OneOff,
}

impl TestKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "spec_or_bugfix" => Ok(Self::SpecOrBugfix),
            "characterization" => Ok(Self::Characterization),
            "architecture" => Ok(Self::Architecture),
            "one_off" => Ok(Self::OneOff),
            other => anyhow::bail!(
                "Invalid test kind `{other}` (expected spec_or_bugfix | characterization | architecture | one_off)"
            ),
        }
    }
}

/// How a test function was touched in a deliverable's diff.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestChange {
    #[default]
    New,
    ModifiedAssertion,
    SignatureOnly,
}

impl TestChange {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "new" => Ok(Self::New),
            "modified_assertion" => Ok(Self::ModifiedAssertion),
            "signature_only" => Ok(Self::SignatureOnly),
            other => anyhow::bail!(
                "Invalid test change `{other}` (expected new | modified_assertion | signature_only)"
            ),
        }
    }

    pub fn is_new(&self) -> bool {
        *self == Self::New
    }
}

/// Kind of defect recorded by `finish_review`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefectKind {
    #[default]
    Objective,
    Invariant,
}

impl DefectKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "" | "objective" => Ok(Self::Objective),
            "invariant" => Ok(Self::Invariant),
            other => {
                anyhow::bail!("Invalid defect kind `{other}` (expected objective | invariant)")
            }
        }
    }
}

/// A defect saved between a rejected final review and the user's decision.
/// Accepts legacy 2-element `(objective, finding)` entries when reading older `run.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "FinalDefectWire")]
pub struct FinalDefect {
    pub objective: String,
    pub finding: String,
    #[serde(default)]
    pub kind: DefectKind,
}

impl FinalDefect {
    pub fn objective(objective: impl Into<String>, finding: impl Into<String>) -> Self {
        Self {
            objective: objective.into(),
            finding: finding.into(),
            kind: DefectKind::Objective,
        }
    }

    #[cfg(test)]
    pub fn invariant(objective: impl Into<String>, finding: impl Into<String>) -> Self {
        Self {
            objective: objective.into(),
            finding: finding.into(),
            kind: DefectKind::Invariant,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FinalDefectWire {
    Legacy((String, String)),
    Tagged {
        objective: String,
        finding: String,
        #[serde(default)]
        kind: DefectKind,
    },
}

impl From<FinalDefectWire> for FinalDefect {
    fn from(wire: FinalDefectWire) -> Self {
        match wire {
            FinalDefectWire::Legacy((objective, finding)) => Self::objective(objective, finding),
            FinalDefectWire::Tagged {
                objective,
                finding,
                kind,
            } => Self {
                objective,
                finding,
                kind,
            },
        }
    }
}

/// Factual overlap/scope observations recorded by `PenTag` alongside `TestKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestFlag {
    LayerMirror,
    RedundantVariant,
    PreexistingGuard,
    /// Checks behavior that an objective asks to keep: no trim changes it.
    RequiredGuard,
    DefensiveBoilerplate,
    HeavySetup,
}

impl TestFlag {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "layer_mirror" => Ok(Self::LayerMirror),
            "redundant_variant" => Ok(Self::RedundantVariant),
            "preexisting_guard" => Ok(Self::PreexistingGuard),
            "required_guard" => Ok(Self::RequiredGuard),
            "defensive_boilerplate" => Ok(Self::DefensiveBoilerplate),
            "heavy_setup" => Ok(Self::HeavySetup),
            other => anyhow::bail!(
                "Invalid test flag `{other}` (expected layer_mirror | redundant_variant | preexisting_guard | required_guard | defensive_boilerplate | heavy_setup)"
            ),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LayerMirror => "layer_mirror",
            Self::RedundantVariant => "redundant_variant",
            Self::PreexistingGuard => "preexisting_guard",
            Self::RequiredGuard => "required_guard",
            Self::DefensiveBoilerplate => "defensive_boilerplate",
            Self::HeavySetup => "heavy_setup",
        }
    }
}

/// A test added or updated by a task (or tagged by `PenTag`), recorded on the blackboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedTest {
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub kind: TestKind,
    #[serde(default, skip_serializing_if = "TestChange::is_new")]
    pub change: TestChange,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<TestFlag>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRun {
    #[serde(default)]
    pub status: TaskStatus,
    /// Changes of status and of success command, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<String>,
    /// What the user approved of it: each change, or its commit. Empty for nothing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub human: String,
    /// The user opened the diff before approving it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub viewed: bool,
    /// The user changed its files before approving it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// What the lead wants every later attempt to know.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lead_notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Outline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracing: Option<Tracing>,
    /// Tests declared by PenDev when reporting the task done (Axis-C classification).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<ReportedTest>,
}

impl TaskRun {
    /// Its outline was written before its turn: it must be checked against the code first.
    pub fn is_ahead(&self) -> bool {
        self.tracing.as_ref().is_some_and(|v| v.is_ahead)
    }

    /// From then on, its plan no longer changes.
    pub fn has_started(&self) -> bool {
        self.outline.is_some() && !self.is_ahead()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliverableStatus {
    /// Being drafted or replanned by Plan: invisible to Build until `release_deliverable`.
    Drafting,
    #[default]
    Planned,
    /// Planned, but an objective it covers changed since: the planner plans it again.
    Stale,
    /// A newer increment replaced it before it started. Kept visible, never forgotten.
    Superseded,
    /// Its tasks are being built, or its acceptance command checked.
    Building,
    /// Its acceptance passed, or the user accepted it: waiting for its review or completion.
    Built,
    /// Finished without a per-deliverable review (acceptance passed or accepted by the user).
    Done,
    /// The reviewer judges it.
    Reviewing,
    /// The review approved it, or the user accepted it after the last round.
    Reviewed,
}

impl DeliverableStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drafting => "drafting",
            Self::Planned => "planned",
            Self::Stale => "stale",
            Self::Superseded => "superseded",
            Self::Building => "building",
            Self::Built => "built",
            Self::Done => "done",
            Self::Reviewing => "reviewing",
            Self::Reviewed => "reviewed",
        }
    }

    /// Finished (`done` or `reviewed`): what depends on it can start, and it can be merged.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Reviewed)
    }

    pub fn is_superseded(self) -> bool {
        self == Self::Superseded
    }

    /// Finished or deliberately skipped: nothing more runs for it.
    pub fn is_closed(self) -> bool {
        self.is_finished() || self.is_superseded()
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about a deliverable, saved in run.json"
)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverableRun {
    #[serde(default)]
    pub status: DeliverableStatus,
    /// The user accepted it without its acceptance command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted: bool,
    /// The user accepted it after the last review, which had not approved it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted_after_review: bool,
    /// The commit it started from: its changes are `base..head`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    /// The last commit of its changes, once built.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head: String,
    /// Reviews that asked for changes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rejections: usize,
    /// Merged into the branch of the user, with `merge_after = "deliverable"`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merged: bool,
    /// The files that the build changed after it was planned, as it started: its plan may
    /// not know them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_since_plan: Vec<String>,
    /// What the last review found, until corrective tasks are asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defects: Vec<String>,
    /// Built, but its tests are not tagged and its summary only has the facts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closing: bool,
    /// Neutral test classifications produced by `PenTag` for this deliverable's diff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tagged_tests: Vec<ReportedTest>,
    /// Changes of status and of acceptance command, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<String>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Run {
    /// High-water marks: IDs are never reused, even after supersession.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) deliverable_serial: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) task_serial: u64,
    /// Final reviews that asked for changes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) final_rejections: usize,
    /// The commit that the last final review judged.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) final_reviewed: String,
    /// The commit from which the final review reads the changes. Empty for the whole branch.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) final_review_base: String,
    /// The commit of the work branch up to which all is on the branch of the user.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) integrated: String,
    /// What the last final review found, until a corrective deliverable is made of it or
    /// the user declines one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) final_defects: Vec<FinalDefect>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) deliverables: BTreeMap<String, DeliverableRun>,
    #[serde(default)]
    pub(super) tasks: BTreeMap<String, TaskRun>,
}

pub fn run_path(dir: &Path) -> PathBuf {
    dir.join(RUN_FILE)
}

pub(super) fn id_number(prefix: &str, id: &str) -> u64 {
    id.strip_prefix(prefix)
        .and_then(|rest| rest.parse::<u64>().ok())
        .unwrap_or(0)
}

pub(super) fn load(dir: &Path) -> Result<Run> {
    let path = run_path(dir);
    if !path.exists() {
        return Ok(Run::default());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

pub(super) fn save(dir: &Path, run: &Run) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_json::to_string_pretty(run).context("Unable to serialize `run.json`")?;
    crate::infra::harness::board::lock::write_whole(&run_path(dir), &text)
}

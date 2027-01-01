use super::filled::{filled, filled_value};

use anyhow::{Result, bail};
use indexmap::IndexMap;
use serde::Deserialize;

use std::collections::HashMap;

pub const DEFAULT_ORACLE_TIMEOUT_SECS: u64 = 600;
pub const DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS: u64 = 120;
/// `-1` means unlimited: CTRL+C remains the only stop.
pub const DEFAULT_MAX_ROUNDS_BEFORE_NUDGE: usize = 0;
/// Activity logs are opt-in for debugging.
pub const DEFAULT_ACTIVITY_LOG: bool = false;
pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;
pub const DEFAULT_MAX_COMMAND_LENGTH: usize = 500;
pub const DEFAULT_TEST_RATIO_TARGET: f64 = 1.0;
pub const DEFAULT_TEST_RATIO_MAX: f64 = 1.5;
/// Safe default for Mistral Nano (2.6M TPM): 3 concurrent searches (~96k tokens/round each)
/// leave plenty of headroom for other lanes sharing the FIFO rate-limit gate.
pub const DEFAULT_MAX_PARALLEL_SEARCHES: usize = 3;
/// Each test session has its own copy of the project and its own build of it, on disk.
pub const DEFAULT_MAX_PARALLEL_TESTS: usize = 3;
/// Default for `code.trace_ahead`.
pub const DEFAULT_TRACE_AHEAD: usize = 1;
/// Pure local reads (`run_read`, `read_spec`, `read_trace`, `read_exploration`) cost 0 LLM tokens.
pub const DEFAULT_MAX_PARALLEL_READS: usize = 8;

/// User-configurable test-to-production line ratio targets used by `PenTrim`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestRatioSettings {
    /// Target test-to-production line ratio (e.g. `1.0`). `0.0` omits the target.
    pub ratio_target: f64,
    /// Upper tolerance for the test-to-production line ratio (e.g. `1.5`). `0.0` omits the ceiling.
    pub ratio_max: f64,
}

impl Default for TestRatioSettings {
    fn default() -> Self {
        Self {
            ratio_target: DEFAULT_TEST_RATIO_TARGET,
            ratio_max: DEFAULT_TEST_RATIO_MAX,
        }
    }
}

impl TestRatioSettings {
    pub fn check(&self) -> Result<()> {
        for (name, value) in [
            ("code.tests.ratio_target", self.ratio_target),
            ("code.tests.ratio_max", self.ratio_max),
        ] {
            if !value.is_finite() || value < 0.0 {
                bail!("`{name}` must be a finite number >= 0");
            }
        }
        if self.ratio_target > 0.0 && self.ratio_max > 0.0 && self.ratio_max < self.ratio_target {
            bail!(
                "`code.tests.ratio_max` ({}) must be >= `code.tests.ratio_target` ({})",
                self.ratio_max,
                self.ratio_target
            );
        }
        Ok(())
    }
}

/// A program that understands the code, started when an agent first needs it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageServerConfig {
    pub command: String,
    /// File extension to LSP language id, such as `tsx: typescriptreact`.
    pub languages: IndexMap<String, String>,
    #[serde(default)]
    pub initialization_options: serde_json::Value,
}

/// When the user checks the work of the agents of CODE mode. Each one includes the next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskBefore {
    /// Each change of a file, before it is made.
    Edit,
    /// Each task, before it is committed.
    #[default]
    Commit,
    /// The whole branch, at the end.
    Merge,
}

impl AskBefore {
    pub const NAMES: [(&str, Self); 3] = [
        ("edit", Self::Edit),
        ("commit", Self::Commit),
        ("merge", Self::Merge),
    ];

    pub fn name(self) -> &'static str {
        let found = Self::NAMES.iter().find(|(_, v)| *v == self);
        found.map_or("", |(name, _)| name)
    }
}

/// When the work of CODE mode reaches the branch of the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeAfter {
    /// Each deliverable, once reviewed. Its review also runs the `test_commands`.
    Deliverable,
    /// The whole feature, after the final review.
    #[default]
    Feature,
}

/// What PenPen says, on the commits that reach the branch of the user, of how they were
/// made. What the user did is theirs to share.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommitSignature {
    /// Nothing.
    None,
    /// The version of PenPen, and what the AI review said: about the code only.
    #[default]
    Ai,
    /// The same, and what the user did: decided, approved, viewed, edited.
    Full,
}

/// What the branch of the user gets from the work branch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum History {
    /// One commit for each deliverable, from its tasks.
    #[default]
    Deliverables,
    /// The commit of each task, with a merge commit.
    Tasks,
}

/// How long agents try before the user is asked. Rust enforces them, never a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HarnessLimits {
    /// Failed attempts on a task. The last one goes to the user, whoever the lead chose.
    pub task_failures: usize,
    /// Times the outline of a task can be completed. After that, a gap is a failure.
    pub outline_gaps: usize,
    /// Questions of the fixer the lead answers in one attempt. Then they go to the user.
    pub fixer_questions: usize,
    /// Reviews that reject the same deliverable before the user decides.
    pub review_rounds: usize,
    /// Objectives a single task may cover. More than this must be split into smaller tasks.
    pub max_covers_per_task: usize,
    /// User stories (= deliverables in Plan) before asking the user to regroup or confirm.
    /// `0` disables the limit.
    pub max_stories: usize,
}

impl Default for HarnessLimits {
    fn default() -> Self {
        Self {
            task_failures: 3,
            outline_gaps: 2,
            fixer_questions: 3,
            review_rounds: 2,
            max_covers_per_task: 5,
            max_stories: 0,
        }
    }
}

impl HarnessLimits {
    pub fn check(&self) -> Result<()> {
        for (name, value) in [
            ("task_failures", self.task_failures),
            ("outline_gaps", self.outline_gaps),
            ("fixer_questions", self.fixer_questions),
            ("review_rounds", self.review_rounds),
            ("max_covers_per_task", self.max_covers_per_task),
        ] {
            if value == 0 {
                bail!("`code.limits.{name}` must be 1 or more");
            }
        }
        Ok(())
    }
}

/// One CODE-mode view that can appear in the split layout (`code.split`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodePane {
    Spec,
    Plan,
    Build,
    Review,
}

impl CodePane {
    pub const DEFAULT_SPLIT: [Self; 3] = [Self::Spec, Self::Plan, Self::Build];
}

/// Whether `_auditor` runs on locked specs before `_planner`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditMode {
    /// Never run the audit: skip straight to planning.
    Never,
    /// Offer to audit or skip at the spec-lock gate (default).
    #[default]
    Ask,
    /// Always run the audit when specs are locked.
    Always,
}

/// The internal agents of CODE mode.
pub const HARNESS_AGENT_ROLES: [&str; 13] = [
    "PenBuild",
    "PenCare",
    "PenCheck",
    "PenDev",
    "PenFix",
    "PenPlan",
    "PenScribe",
    "PenSearch",
    "PenSpecs",
    "PenTag",
    "PenTest",
    "PenTrace",
    "PenTrim",
];

/// API parameters of one internal agent. Missing values keep the configured defaults.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentSettings {
    #[serde(deserialize_with = "filled")]
    pub model: Option<String>,
    #[serde(deserialize_with = "filled_value")]
    pub reasoning: Option<serde_json::Value>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub compress_threshold: Option<usize>,
    pub compress_keep_last: Option<usize>,
    pub compress_merge: Option<bool>,
    pub keep_last_turns: Option<usize>,
    pub max_rounds_before_nudge: Option<usize>,
}

/// Limits and pipeline options of the DEV orchestration harness, from `code.toml`. Those that
/// are skipped are in `tools.toml`, as they also apply outside of CODE mode.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent TOML/serde CODE-mode configuration switches"
)]
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HarnessSettings {
    pub ask_before: AskBefore,
    pub merge_after: MergeAfter,
    pub history: History,
    /// API parameters by internal role name, such as `specifier` or `reviewer`.
    pub agents: HashMap<String, AgentSettings>,
    /// Whether `_auditor` runs before `_planner`: `never`, `ask` (default), or `always`.
    pub audit: AuditMode,
    /// Run `PenCare` and `PenTest` review (default: `true`): per deliverable when
    /// `merge_after = "deliverable"`, or once over the whole branch when `merge_after = "feature"`.
    pub review: bool,
    /// Which CODE-mode panes appear side by side in split view (`Alt+S`), in order.
    /// Does not affect the tab bar (which always shows Spec, Plan, Build, and Review when enabled).
    pub split: Vec<CodePane>,
    /// Asks before a deliverable corrects what the final review found.
    pub ask_before_corrections: bool,
    /// The scopes that commits may have, as in `feat(cart): …`. Empty: any, or none.
    pub commit_scopes: Vec<String>,
    pub commit_signature: CommitSignature,
    /// Signs with the penguin. Otherwise with plain trailers.
    pub commit_mascot: bool,
    pub limits: HarnessLimits,
    /// Commands agents may use to read, besides the built-in ones. Each entry is the start
    /// of a command, such as `cargo tree`.
    #[serde(skip)]
    pub read_commands: Vec<String>,
    /// Commands that check the work, such as `cargo test`: `run_oracle` runs them without
    /// asking the user. Purely an allowlist of convenience — any test the tester runs counts
    /// in a review, listed or not. A command whose success is required is stated in the
    /// specs' success criteria.
    #[serde(skip)]
    pub test_commands: Vec<String>,
    /// File extension to the command that says whether such files compile, such as
    /// `rs = "cargo check --tests"`. `PenDev` can run it, and no task is committed while it fails.
    #[serde(skip)]
    pub check_commands: IndexMap<String, String>,
    /// Extra environment variables passed to test commands (`run_oracle`, acceptance checks,
    /// and async oracles). Explicit harness variables (such as `CARGO_TARGET_DIR`) take precedence.
    #[serde(skip)]
    pub command_env: IndexMap<String, String>,
    #[serde(skip)]
    pub oracle_timeout_secs: u64,
    /// Never guessed: a language server may run code of the project, such as `build.rs`.
    #[serde(skip)]
    pub language_servers: Vec<LanguageServerConfig>,
    #[serde(skip)]
    pub language_server_timeout_secs: u64,
    /// Rounds per invocation before sending a wrap-up nudge (`0` disables the nudge).
    pub max_rounds_before_nudge: usize,
    /// Tool-output masking window for CODE agents (`0` disables masking). Overrides `tools.keep_last_turns`.
    pub keep_last_turns: Option<usize>,
    /// Test-to-production line ratio targets shared with `PenTrim`.
    pub tests: TestRatioSettings,
    pub activity_log: bool,
    pub activity_log_max_lines: usize,
    /// Longest command line the harness accepts, in characters.
    #[serde(skip)]
    pub max_command_length: usize,
    /// Lets `run_read` read dotfiles (still never PenPen's own `.env` or `.penpen/`).
    #[serde(skip)]
    pub read_dotfiles: bool,
    /// Maximum concurrent `ask_pensearch` calls inside one tool batch (`1` runs sequentially).
    pub max_parallel_searches: usize,
    /// Maximum concurrent `ask_pentest` calls inside one tool batch (`1` runs sequentially).
    pub max_parallel_tests: usize,
    /// Maximum concurrent pure read-only tool calls inside one tool batch (`1` runs sequentially).
    pub max_parallel_reads: usize,
    /// Runs each committed task's `success_command` asynchronously in a sequential background
    /// worker on an isolated snapshot of that commit so `PenDev` can move on immediately.
    pub async_oracle: bool,
    /// How many of the next tasks `PenTrace` traces, one at a time, while `PenDev` works (`0`
    /// traces each task in its turn).
    pub trace_ahead: usize,
}

impl HarnessSettings {
    /// Only the built-in internal agents can have API parameters.
    pub fn check_agents(&self) -> Result<()> {
        for role in self.agents.keys() {
            if !HARNESS_AGENT_ROLES.contains(&role.as_str()) {
                bail!(
                    "Unknown agent `{role}` in `code.agents`; expected one of: {}",
                    HARNESS_AGENT_ROLES.join(", ")
                );
            }
        }
        Ok(())
    }

    /// Validates and deduplicates `code.split`, preserving the configured order.
    pub fn check_split(&mut self) -> Result<()> {
        if self.split.is_empty() {
            bail!("`code.split` must list at least one pane (spec, plan, build, review)");
        }
        let mut unique = Vec::with_capacity(self.split.len());
        for pane in self.split.drain(..) {
            if !unique.contains(&pane) {
                unique.push(pane);
            }
        }
        self.split = unique;
        Ok(())
    }

    /// Rounds before nudging an internal CODE agent to wrap up (`code.agents.<role>.max_rounds_before_nudge`, else `code.max_rounds_before_nudge`).
    pub fn max_rounds_before_nudge_for(&self, role: &str) -> usize {
        self.agents
            .get(role)
            .and_then(|v| v.max_rounds_before_nudge)
            .unwrap_or(self.max_rounds_before_nudge)
    }

    /// Tool-output masking window for an internal CODE agent (`code.agents.<role>.keep_last_turns`,
    /// else `code.keep_last_turns`, else `fallback` from `tools.keep_last_turns`). `0` disables masking.
    pub fn keep_last_turns_for(&self, role: &str, fallback: usize) -> usize {
        self.agents
            .get(role)
            .and_then(|v| v.keep_last_turns)
            .or(self.keep_last_turns)
            .unwrap_or(fallback)
    }

    /// Whether review is enabled (`code.review`).
    pub fn reviews_enabled(&self) -> bool {
        self.review
    }

    /// With `merge_after = "deliverable"`.
    pub fn merges_each(&self) -> bool {
        self.merge_after == MergeAfter::Deliverable
    }

    /// Whether each deliverable is reviewed before it is merged (`review = true` with
    /// `merge_after = "deliverable"`).
    pub fn reviews_deliverable(&self) -> bool {
        self.review && self.merges_each()
    }

    /// Whether a final global review of the whole branch will run at the end
    /// (`review = true` with `merge_after = "feature"`).
    pub fn reviews_branch(&self) -> bool {
        self.review && !self.merges_each()
    }
}

impl Default for HarnessSettings {
    fn default() -> Self {
        Self {
            ask_before: AskBefore::default(),
            merge_after: MergeAfter::default(),
            history: History::default(),
            agents: HashMap::new(),
            audit: AuditMode::default(),
            review: true,
            split: CodePane::DEFAULT_SPLIT.to_vec(),
            ask_before_corrections: false,
            commit_scopes: vec![],
            commit_signature: CommitSignature::default(),
            commit_mascot: true,
            limits: HarnessLimits::default(),
            read_commands: vec![],
            test_commands: vec![],
            check_commands: IndexMap::new(),
            command_env: IndexMap::new(),
            oracle_timeout_secs: DEFAULT_ORACLE_TIMEOUT_SECS,
            language_servers: vec![],
            language_server_timeout_secs: DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS,
            max_rounds_before_nudge: DEFAULT_MAX_ROUNDS_BEFORE_NUDGE,
            keep_last_turns: None,
            tests: TestRatioSettings::default(),
            activity_log: DEFAULT_ACTIVITY_LOG,
            activity_log_max_lines: DEFAULT_ACTIVITY_LOG_MAX_LINES,
            max_command_length: DEFAULT_MAX_COMMAND_LENGTH,
            read_dotfiles: false,
            max_parallel_searches: DEFAULT_MAX_PARALLEL_SEARCHES,
            max_parallel_tests: DEFAULT_MAX_PARALLEL_TESTS,
            max_parallel_reads: DEFAULT_MAX_PARALLEL_READS,
            async_oracle: false,
            trace_ahead: DEFAULT_TRACE_AHEAD,
        }
    }
}

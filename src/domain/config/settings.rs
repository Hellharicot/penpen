//! The parts of `config.yaml` and `clients.yaml`, one struct per responsibility. Most are
//! read as they are: each field is a setting of the group.
//!
//! Locking rule: holders of a settings guard must not take another lock. Only
//! `Conversation` may read settings while its own lock is held, so the lock
//! graph has no cycle.
use super::mode::WorkingMode;
use super::providers::ProviderEntry;
use crate::base::style::{Color, Palette};

use anyhow::{Result, bail};
use indexmap::IndexMap;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use std::collections::HashMap;
use std::sync::Arc;

pub type Shared<T> = Arc<RwLock<T>>;

pub const DEFAULT_ORACLE_TIMEOUT_SECS: u64 = 600;
pub const DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS: u64 = 120;
pub const DEFAULT_MAX_TOOL_OUTPUT_CHARS: usize = 12_000;
pub const DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST: usize = 6;
pub const DEFAULT_COMPRESS_THRESHOLD: usize = 32_000;
pub const DEFAULT_COMPRESS_KEEP_LAST: usize = 6;
pub const DEFAULT_COMPRESS_MERGE: bool = true;
/// `-1` means unlimited: CTRL+C remains the only stop.
pub const DEFAULT_MAX_ROUNDS_BEFORE_NUDGE: i64 = -1;
pub const DEFAULT_ACTIVITY_LOG: bool = true;
pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;
pub const DEFAULT_MAX_COMMAND_LENGTH: usize = 500;
pub const DEFAULT_SYSTEM_PROMPT_DATE: bool = true;

/// The chat model pinned on first run, when no user config sets one.
pub const DEFAULT_CHAT_MODEL: &str = "mistral:mistral-small-latest";
/// The CODE-mode model pinned on first run, when no user config sets one.
pub const DEFAULT_CODE_MODEL: &str = "mistral:mistral-large-latest";

/// The models to use, as `client:model`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelDefaults {
    /// `mistral:mistral-small-latest` when unset; the first available model only as a last
    /// resort, when even that is empty.
    pub chat: String,
    /// For CODE mode. `mistral:mistral-large-latest` when unset, then the one to chat.
    pub code: Option<String>,
    /// To compress sessions. The one to chat, when unset.
    pub compress: Option<String>,
    /// Ask the clients of `clients.yaml` for their models at launch, and offer to update
    /// `clients.yaml` when some changed. Off by default: PenPen then contacts no provider
    /// unless you ask. See docs/privacy.md.
    pub sync_on_startup: bool,
}

impl Default for ModelDefaults {
    fn default() -> Self {
        Self {
            chat: DEFAULT_CHAT_MODEL.into(),
            code: Some(DEFAULT_CODE_MODEL.into()),
            compress: None,
            sync_on_startup: false,
        }
    }
}

/// What the TUI starts with.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StartSettings {
    pub session: Option<String>,
    pub agent: Option<String>,
}

/// Settings for CHAT mode activity logging.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatSettings {
    pub activity_log: bool,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            activity_log: DEFAULT_ACTIVITY_LOG,
        }
    }
}

/// Where `web_search` searches.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchSettings {
    /// The first one that has a key, when unset.
    #[serde(rename = "use")]
    pub provider: Option<SearchProvider>,
    pub tavily: SearchClient,
    pub linkup: LinkupClient,
    pub staan: StaanClient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchProvider {
    Tavily,
    Linkup,
    Staan,
}

/// `endpoint` is the name of a known one, such as `eu`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchClient {
    pub endpoint: Option<String>,
    pub api_base: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkupClient {
    #[serde(skip)]
    pub client: SearchClient,
    /// When the model does not choose.
    pub depth: LinkupDepth,
    /// Lets the model choose `deep`.
    pub allow_deep: bool,
}

/// From the quickest to the most thorough. `deep` costs ten times the others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkupDepth {
    Flash,
    #[default]
    Fast,
    Standard,
    Deep,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StaanClient {
    #[serde(skip)]
    pub client: SearchClient,
    /// The language and country of the results, such as `fr-fr`, when the model does not
    /// choose one: it is told to, from the language of its query.
    pub market: String,
}

impl Default for StaanClient {
    fn default() -> Self {
        Self {
            client: Default::default(),
            market: "en-us".into(),
        }
    }
}

impl SearchProvider {
    /// Without a choice, the first one that has a key: the most European first.
    pub const ALL: [Self; 3] = [Self::Staan, Self::Linkup, Self::Tavily];
}

impl SearchSettings {
    pub fn client(&self, provider: SearchProvider) -> &SearchClient {
        match provider {
            SearchProvider::Tavily => &self.tavily,
            SearchProvider::Linkup => &self.linkup.client,
            SearchProvider::Staan => &self.staan.client,
        }
    }

    #[cfg(test)]
    pub fn client_mut(&mut self, provider: SearchProvider) -> &mut SearchClient {
        match provider {
            SearchProvider::Tavily => &mut self.tavily,
            SearchProvider::Linkup => &mut self.linkup.client,
            SearchProvider::Staan => &mut self.staan.client,
        }
    }
}

/// LLM providers and how to reach them.
#[derive(Debug, Clone, Default)]
pub struct ProviderSettings {
    pub clients: Vec<ProviderEntry>,
    pub user_agent: Option<String>,
}

/// How output is rendered in the terminal.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent user display preference toggles"
)]
#[derive(Debug, Clone)]
pub struct DisplaySettings {
    pub highlight: bool,
    /// Shows `<think>...</think>` blocks; `false` hides the model's reasoning.
    pub show_thinking: bool,
    /// Expands tool call details in the TUI; `false` folds them by default.
    pub show_tools: bool,
    /// The colors of the roles: those of the terminal, unless `colors` says otherwise.
    pub palette: Palette,
    pub wrap: Option<String>,
    pub wrap_code: bool,
    /// The penguin, which walks while a model works and reacts to what happens.
    pub mascot: bool,
    /// Percentage chance (0..=100) that PenPen speaks a comic-style quip on reactions.
    pub mascot_speech_chance: u8,
}

pub const DEFAULT_MASCOT_SPEECH_CHANCE: u8 = 5;

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            highlight: true,
            show_thinking: true,
            show_tools: true,
            palette: Palette::default(),
            wrap: Some("auto".into()),
            wrap_code: false,
            mascot: true,
            mascot_speech_chance: DEFAULT_MASCOT_SPEECH_CHANCE,
        }
    }
}

/// What the status line above the input can show, in the order the user lists them.
pub const STATUS_FIELDS: [&str; 11] = [
    "penpen",
    "mode",
    "model",
    "reasoning",
    "agent",
    "session",
    "tokens",
    "context",
    "cached",
    "cost",
    "branch",
];

/// A part of the status line: its fields, and the colors of its background and text. A
/// segment without background is plain text, after the others.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusSegment {
    pub fields: Vec<String>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

impl StatusSegment {
    fn new(fields: &[&str], background: Option<&str>, text: Option<&str>) -> Self {
        Self {
            fields: fields.iter().map(|v| v.to_string()).collect(),
            background: background.map(String::from),
            text: text.map(String::from),
        }
    }

    pub fn background(&self) -> Option<Color> {
        self.background
            .as_deref()
            .and_then(|v| Color::parse(v).ok())
    }

    pub fn text(&self) -> Option<Color> {
        self.text.as_deref().and_then(|v| Color::parse(v).ok())
    }
}

/// Session-scoped approval automation mode, initialized from `tui.default_auto_mode`
/// (defaults to `normal`) and cycled with Shift+Tab or set via `:auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoMode {
    /// Ask as configured (`code.ask_before` and tool policies).
    #[default]
    Normal,
    /// Auto-approve test/oracle commands (still asks for edits, writes, commits, branch/merge).
    #[serde(alias = "yes_test", alias = "yes-test", alias = "yestest")]
    Test,
    /// Auto-approve agent edits, commands, commits, and backlog changes — never merges,
    /// sensitive paths, or git commands touching branches.
    #[serde(alias = "yes-man", alias = "yesman")]
    YesMan,
    /// Auto-approve everything on the agent side.
    Yolo,
}

impl AutoMode {
    pub const ALL: [Self; 4] = [Self::Normal, Self::Test, Self::YesMan, Self::Yolo];
    /// Default Shift+Tab cycle: YOLO is intentionally excluded unless configured.
    pub const DEFAULT_CYCLE: [Self; 3] = [Self::Normal, Self::Test, Self::YesMan];

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "normal" | "off" | "none" => Ok(Self::Normal),
            "test" | "yes_test" | "yes-test" | "yestest" => Ok(Self::Test),
            "yes_man" | "yes-man" | "yesman" | "yes" => Ok(Self::YesMan),
            "yolo" => Ok(Self::Yolo),
            other => {
                bail!("Unknown auto mode `{other}`: use `normal`, `test`, `yes_man`, or `yolo`")
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Test => "test",
            Self::YesMan => "yes_man",
            Self::Yolo => "yolo",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Test => "YES TEST",
            Self::YesMan => "YES MAN",
            Self::Yolo => "YOLO",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Normal => "ask as configured",
            Self::Test => "auto-approve test/oracle commands",
            Self::YesMan => {
                "auto-approve agent actions (except merge, branch commands, sensitive paths)"
            }
            Self::Yolo => "auto-approve EVERYTHING on the agent side",
        }
    }

    pub fn short_description(self) -> &'static str {
        match self {
            Self::Normal => "ask as configured",
            Self::Test => "auto-approve tests",
            Self::YesMan => "auto edits/cmds (no merge/branch)",
            Self::Yolo => "auto-approve everything",
        }
    }

    /// Returns the next mode in `cycle`, wrapping around. If `self` is not in `cycle`
    /// (for example `Yolo` set via `:auto yolo` when excluded from Shift+Tab), returns the
    /// first mode in `cycle` (usually `Normal`).
    pub fn next_in(self, cycle: &[Self]) -> Self {
        if cycle.is_empty() {
            return Self::Normal;
        }
        match cycle.iter().position(|&m| m == self) {
            Some(idx) => cycle[(idx + 1) % cycle.len()],
            None => cycle[0],
        }
    }

    pub fn auto_approves_tests(self) -> bool {
        matches!(self, Self::Test | Self::YesMan | Self::Yolo)
    }

    pub fn auto_approves_edits(self) -> bool {
        matches!(self, Self::YesMan | Self::Yolo)
    }

    pub fn auto_approves_writes(self) -> bool {
        matches!(self, Self::YesMan | Self::Yolo)
    }

    pub fn auto_approves_commits(self) -> bool {
        matches!(self, Self::YesMan | Self::Yolo)
    }

    pub fn auto_approves_backlog(self) -> bool {
        matches!(self, Self::YesMan | Self::Yolo)
    }

    pub fn auto_approves_dangerous(self) -> bool {
        matches!(self, Self::Yolo)
    }

    pub fn auto_approves_branch_commands(self) -> bool {
        matches!(self, Self::Yolo)
    }
}

/// Default auto-approval mode when starting a new session, configurable separately for
/// CHAT and CODE modes. Accepts either a single mode (`test`, applied to both) or a map
/// (`{ chat: normal, code: test }`). Installation default is `normal` for both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct DefaultAutoMode {
    pub chat: AutoMode,
    pub code: AutoMode,
}

impl DefaultAutoMode {
    pub fn for_mode(self, mode: WorkingMode) -> AutoMode {
        if mode.is_dev() { self.code } else { self.chat }
    }
}

impl<'de> Deserialize<'de> for DefaultAutoMode {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = DefaultAutoMode;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(
                    f,
                    "an auto mode (`normal`, `test`, `yes_man`, `yolo`) or a map `{{ chat: ..., code: ... }}`"
                )
            }

            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(DefaultAutoMode::default())
            }

            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(DefaultAutoMode::default())
            }

            fn visit_str<E: serde::de::Error>(
                self,
                value: &str,
            ) -> std::result::Result<Self::Value, E> {
                let mode = AutoMode::parse(value).map_err(E::custom)?;
                Ok(DefaultAutoMode {
                    chat: mode,
                    code: mode,
                })
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut chat = None;
                let mut code = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "chat" => {
                            if chat.is_some() {
                                return Err(serde::de::Error::duplicate_field("chat"));
                            }
                            chat = Some(map.next_value::<Option<AutoMode>>()?.unwrap_or_default());
                        }
                        "code" => {
                            if code.is_some() {
                                return Err(serde::de::Error::duplicate_field("code"));
                            }
                            code = Some(map.next_value::<Option<AutoMode>>()?.unwrap_or_default());
                        }
                        other => {
                            return Err(serde::de::Error::unknown_field(other, &["chat", "code"]));
                        }
                    }
                }
                Ok(DefaultAutoMode {
                    chat: chat.unwrap_or_default(),
                    code: code.unwrap_or_default(),
                })
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

/// The line editor and the status line above it.
#[derive(Debug, Clone)]
pub struct TuiSettings {
    pub keybindings: String,
    pub editor: Option<String>,
    pub status: Vec<StatusSegment>,
    /// `blocks`, on colored backgrounds and linked to the input, or `plain`.
    pub status_style: String,
    /// Separator placed between status bar elements (default `"·"`).
    pub status_separator: String,
    /// Auto-approval modes cycled with Shift+Tab (defaults to `[normal, test, yes_man]`).
    pub auto_modes: Vec<AutoMode>,
    /// Effective default auto-approval mode for new sessions (CHAT and CODE).
    pub default_auto_mode: DefaultAutoMode,
    /// Value last loaded from `config.yaml`, used to preserve interactive `:auto default`
    /// overrides across unrelated `config.yaml` reloads.
    pub config_default_auto_mode: DefaultAutoMode,
}

impl Default for TuiSettings {
    fn default() -> Self {
        Self {
            keybindings: "emacs".into(),
            editor: None,
            status: vec![
                StatusSegment::new(&["mode"], None, None),
                StatusSegment::new(&["model", "reasoning", "agent", "session"], None, None),
                StatusSegment::new(&["tokens", "cost"], None, None),
            ],
            status_style: "blocks".into(),
            status_separator: "·".into(),
            auto_modes: AutoMode::DEFAULT_CYCLE.to_vec(),
            default_auto_mode: DefaultAutoMode::default(),
            config_default_auto_mode: DefaultAutoMode::default(),
        }
    }
}

impl TuiSettings {
    pub fn check_status(segments: &[StatusSegment], style: &str) -> Result<()> {
        if !["blocks", "plain"].contains(&style) {
            bail!("`tui.status_style` is `{style}`: use `blocks` or `plain`");
        }
        for segment in segments {
            for field in &segment.fields {
                if !STATUS_FIELDS.contains(&field.as_str()) {
                    bail!(
                        "`tui.status` has `{field}`, which is not a field: use {}",
                        STATUS_FIELDS.join(", ")
                    );
                }
            }
            for color in [&segment.background, &segment.text].into_iter().flatten() {
                Color::parse(color).map_err(|e| anyhow::anyhow!("`tui.status`: {e}"))?;
            }
        }
        Ok(())
    }

    pub fn check_auto_modes(modes: &[AutoMode]) -> Result<()> {
        if modes.is_empty() {
            bail!(
                "`tui.auto_modes` cannot be empty: list one or more of normal, test, yes_man, yolo"
            );
        }
        Ok(())
    }
}

/// Persistence and compression of chat history.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionSettings {
    /// Asks when unset.
    pub save_session: Option<bool>,
    pub compress_threshold: usize,
    pub compress_keep_last: usize,
    pub compress_merge: bool,
    /// Roles whose prompts replace the built-in ones.
    pub summarize_agent: Option<String>,
    pub merge_agent: Option<String>,
    /// From `models`.
    #[serde(skip)]
    pub compress_model: Option<String>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            save_session: None,
            compress_threshold: DEFAULT_COMPRESS_THRESHOLD,
            compress_keep_last: DEFAULT_COMPRESS_KEEP_LAST,
            compress_merge: DEFAULT_COMPRESS_MERGE,
            summarize_agent: None,
            merge_agent: None,
            compress_model: None,
        }
    }
}

/// How files are read, for `--file`, `:file` and `web_fetch`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileSettings {
    /// The command that reads the files of an extension.
    pub loaders: HashMap<String, String>,
}

/// Whether tools may run, and the limits applied to them.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolSettings {
    #[serde(rename = "enabled")]
    pub function_calling: bool,
    /// Those to use outside of agents.
    #[serde(rename = "use")]
    pub use_tools: Option<String>,
    #[serde(rename = "max_output_chars")]
    pub max_tool_output_chars: usize,
    /// Outputs older than this many turns are no longer sent.
    #[serde(rename = "keep_last_turns")]
    pub tool_output_mask_keep_last: usize,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            function_calling: true,
            use_tools: None,
            max_tool_output_chars: DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            tool_output_mask_keep_last: DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST,
        }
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

/// Effective compression settings for a session or agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressionSettings {
    pub threshold: usize,
    pub keep_last: usize,
    pub merge: bool,
}

impl Settings {
    /// Compression settings for an internal CODE agent, overriding `history.*` where set.
    pub fn compression_for_code_agent(&self, role: &str) -> CompressionSettings {
        let role = role.strip_prefix('_').unwrap_or(role);
        let sessions = self.sessions.read();
        let harness = self.harness.read();
        let agent = harness.agents.get(role);
        CompressionSettings {
            threshold: agent
                .and_then(|v| v.compress_threshold)
                .unwrap_or(sessions.compress_threshold),
            keep_last: agent
                .and_then(|v| v.compress_keep_last)
                .unwrap_or(sessions.compress_keep_last),
            merge: agent
                .and_then(|v| v.compress_merge)
                .unwrap_or(sessions.compress_merge),
        }
    }

    /// For the code that knows nothing else of CODE mode.
    pub fn ask_before(&self) -> AskBefore {
        self.harness.read().ask_before
    }

    /// For the code that knows nothing else of CODE mode.
    pub fn harness_limits(&self) -> HarnessLimits {
        self.harness.read().limits
    }

    /// Active session-scoped auto-approval mode.
    pub fn auto_mode(&self) -> AutoMode {
        self.run.read().auto_mode
    }

    /// Updates the active session-scoped auto-approval mode.
    pub fn set_auto_mode(&self, mode: AutoMode) {
        self.run.write().auto_mode = mode;
    }

    /// Default auto-approval mode for new sessions in `mode` (CHAT or CODE).
    pub fn default_auto_mode(&self, mode: WorkingMode) -> AutoMode {
        self.tui.read().default_auto_mode.for_mode(mode)
    }

    /// Resets the active session auto-approval mode to the configured default for `mode`.
    pub fn apply_default_auto_mode(&self, mode: WorkingMode) -> AutoMode {
        let default = self.default_auto_mode(mode);
        self.set_auto_mode(default);
        default
    }

    /// Advances to the next mode in `tui.auto_modes`.
    pub fn cycle_auto_mode(&self) -> AutoMode {
        let cycle = self.tui.read().auto_modes.clone();
        let mut run = self.run.write();
        run.auto_mode = run.auto_mode.next_in(&cycle);
        run.auto_mode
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
}

impl Default for HarnessLimits {
    fn default() -> Self {
        Self {
            task_failures: 3,
            outline_gaps: 2,
            fixer_questions: 3,
            review_rounds: 2,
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
    Exec,
    Review,
}

impl CodePane {
    pub const DEFAULT_SPLIT: [Self; 3] = [Self::Spec, Self::Plan, Self::Exec];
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

/// The internal agents of CODE mode, without the underscore used in their display names.
pub const HARNESS_AGENT_ROLES: [&str; 11] = [
    "auditor",
    "backlogger",
    "dev",
    "explorer",
    "fixer",
    "lead",
    "outliner",
    "planner",
    "reviewer",
    "specifier",
    "tester",
];

/// API parameters of one internal agent. Missing and `null` values keep the configured defaults.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentSettings {
    pub model: Option<String>,
    pub reasoning: Option<serde_json::Value>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub compress_threshold: Option<usize>,
    pub compress_keep_last: Option<usize>,
    pub compress_merge: Option<bool>,
    pub max_rounds_before_nudge: Option<i64>,
}

/// Limits and pipeline options of the DEV orchestration harness.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent YAML/serde CODE-mode configuration switches"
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
    /// Review each deliverable after its acceptance passes (default: `true`).
    /// Skipped when there is only one deliverable and `review_global` will run instead.
    pub review_deliverables: bool,
    /// Run a global review of the whole branch once all deliverables finish (default: `true`).
    /// Ignored with a warning when `merge_after: deliverable`.
    pub review_global: bool,
    /// Which CODE-mode panes appear side by side in split view (`Alt+S`), in order.
    /// Does not affect the tab bar (which always shows Spec, Plan, Exec, and Review when enabled).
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
    pub read_commands: Vec<String>,
    /// Commands that check the work, such as `cargo test`: `run_oracle` runs them without
    /// asking the user. Purely an allowlist of convenience — any test the tester runs counts
    /// in a review, listed or not. A command whose success is required is stated in the
    /// specs' success criteria.
    pub test_commands: Vec<String>,
    pub oracle_timeout_secs: u64,
    /// Never guessed: a language server may run code of the project, such as `build.rs`.
    pub language_servers: Vec<LanguageServerConfig>,
    pub language_server_timeout_secs: u64,
    /// Rounds per invocation before sending a wrap-up nudge (`-1` disables the nudge).
    pub max_rounds_before_nudge: i64,
    pub activity_log: bool,
    pub activity_log_max_lines: usize,
    /// Longest command line the harness accepts, in characters.
    pub max_command_length: usize,
    /// Lets `run_read` read dotfiles (still never PenPen's own `.env` or `.penpen/`).
    pub read_dotfiles: bool,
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
            bail!("`code.split` must list at least one pane (spec, plan, exec, review)");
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
    pub fn max_rounds_before_nudge_for(&self, role: &str) -> i64 {
        let role = role.strip_prefix('_').unwrap_or(role);
        self.agents
            .get(role)
            .and_then(|v| v.max_rounds_before_nudge)
            .unwrap_or(self.max_rounds_before_nudge)
    }

    /// Whether at least one review layer is active (`review_deliverables` or effective `review_global`).
    pub fn reviews_enabled(&self) -> bool {
        self.review_deliverables || self.effective_review_global()
    }

    /// With `merge_after: deliverable`.
    pub fn merges_each(&self) -> bool {
        self.merge_after == MergeAfter::Deliverable
    }

    /// Whether a global review of the whole branch will run at the end.
    /// Always `false` with `merge_after: deliverable` (deliverables are merged one by one).
    pub fn effective_review_global(&self) -> bool {
        self.review_global && self.merge_after != MergeAfter::Deliverable
    }

    /// Warning when `merge_after: deliverable` and `review_global: true` are both set.
    pub fn merge_review_warning(&self) -> Option<&'static str> {
        (self.merge_after == MergeAfter::Deliverable && self.review_global).then_some(
            "`code.review_global: true` has no effect with `code.merge_after: deliverable` —              each deliverable is merged as it finishes, so no global review runs.",
        )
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
            review_deliverables: true,
            review_global: true,
            split: CodePane::DEFAULT_SPLIT.to_vec(),
            ask_before_corrections: false,
            commit_scopes: vec![],
            commit_signature: CommitSignature::default(),
            commit_mascot: true,
            limits: HarnessLimits::default(),
            read_commands: vec![],
            test_commands: vec![],
            oracle_timeout_secs: DEFAULT_ORACLE_TIMEOUT_SECS,
            language_servers: vec![],
            language_server_timeout_secs: DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS,
            max_rounds_before_nudge: DEFAULT_MAX_ROUNDS_BEFORE_NUDGE,
            activity_log: DEFAULT_ACTIVITY_LOG,
            activity_log_max_lines: DEFAULT_ACTIVITY_LOG_MAX_LINES,
            max_command_length: DEFAULT_MAX_COMMAND_LENGTH,
            read_dotfiles: false,
        }
    }
}

/// Flags that affect every request of the current process.
#[cfg_attr(
    test,
    expect(
        clippy::struct_excessive_bools,
        reason = "independent CLI/runtime request switches (echo is test-only)"
    )
)]
#[derive(Debug, Clone)]
pub struct RunFlags {
    pub stream: bool,
    /// Injects the current date into the system prompt of every request.
    pub system_prompt_date: bool,
    /// Session-scoped auto-approval mode (never loaded from or written to disk).
    pub auto_mode: AutoMode,
    /// From `models.sync_on_startup`. Only read at launch: ask the clients of `clients.yaml`
    /// for their models, and offer to update `clients.yaml` when some changed.
    pub sync_on_startup: bool,
    /// Answers with the messages instead of calling a provider.
    #[cfg(test)]
    pub echo: bool,
}

impl Default for RunFlags {
    fn default() -> Self {
        Self {
            #[cfg(test)]
            echo: false,
            stream: true,
            system_prompt_date: DEFAULT_SYSTEM_PROMPT_DATE,
            auto_mode: AutoMode::Normal,
            sync_on_startup: false,
        }
    }
}

/// One independently shared handle per settings part.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub providers: Shared<ProviderSettings>,
    pub display: Shared<DisplaySettings>,
    pub tui: Shared<TuiSettings>,
    pub sessions: Shared<SessionSettings>,
    pub files: Shared<FileSettings>,
    pub tools: Shared<ToolSettings>,
    pub harness: Shared<HarnessSettings>,
    pub run: Shared<RunFlags>,
    pub start: Shared<StartSettings>,
    pub chat: Shared<ChatSettings>,
    pub search: Shared<SearchSettings>,
}

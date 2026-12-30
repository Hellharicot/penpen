use super::filled::filled;
use crate::base::style::{Color, Palette};
use crate::domain::config::mode::WorkingMode;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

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
    #[serde(default, deserialize_with = "filled")]
    pub background: Option<String>,
    #[serde(default, deserialize_with = "filled")]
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
        deserializer.deserialize_any(DefaultAutoModeVisitor)
    }
}

struct DefaultAutoModeVisitor;

impl<'de> serde::de::Visitor<'de> for DefaultAutoModeVisitor {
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

    fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<Self::Value, E> {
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
            let (slot, name) = match key.as_str() {
                "chat" => (&mut chat, "chat"),
                "code" => (&mut code, "code"),
                other => {
                    return Err(serde::de::Error::unknown_field(other, &["chat", "code"]));
                }
            };
            if slot.is_some() {
                return Err(serde::de::Error::duplicate_field(name));
            }
            *slot = Some(map.next_value::<Option<AutoMode>>()?.unwrap_or_default());
        }
        Ok(DefaultAutoMode {
            chat: chat.unwrap_or_default(),
            code: code.unwrap_or_default(),
        })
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
    /// Value last loaded from `tui.toml`, used to preserve interactive `:auto default`
    /// overrides across unrelated `tui.toml` reloads.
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
            Self::check_status_segment(segment)?;
        }
        Ok(())
    }

    fn check_status_segment(segment: &StatusSegment) -> Result<()> {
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

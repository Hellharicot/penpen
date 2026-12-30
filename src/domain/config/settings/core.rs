use super::display::{AutoMode, DisplaySettings, TuiSettings};
use super::filled::filled;
use super::harness::{AskBefore, DEFAULT_ACTIVITY_LOG, HarnessLimits, HarnessSettings};
use crate::domain::config::mode::WorkingMode;
use crate::domain::config::providers::ProviderEntry;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use std::collections::HashMap;
use std::sync::Arc;

pub type Shared<T> = Arc<RwLock<T>>;

pub const DEFAULT_MAX_TOOL_OUTPUT_CHARS: usize = 12_000;
pub const DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST: usize = 0;
pub const DEFAULT_COMPRESS_THRESHOLD: usize = 32_000;
pub const DEFAULT_COMPRESS_KEEP_LAST: usize = 6;
pub const DEFAULT_COMPRESS_MERGE: bool = true;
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
    /// For CODE mode. `mistral:mistral-large-latest` when unset, the one to chat when empty.
    #[serde(deserialize_with = "filled")]
    pub code: Option<String>,
    /// To compress sessions. The one to chat, when unset.
    #[serde(deserialize_with = "filled")]
    pub compress: Option<String>,
    /// Ask the clients of `clients.toml` for their models at launch, and offer to update
    /// `clients.toml` when some changed. Off by default: PenPen then contacts no provider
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
    #[serde(deserialize_with = "filled")]
    pub session: Option<String>,
    #[serde(deserialize_with = "filled")]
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
    #[serde(rename = "use", deserialize_with = "filled")]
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
    #[serde(deserialize_with = "filled")]
    pub endpoint: Option<String>,
    #[serde(deserialize_with = "filled")]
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
    #[serde(deserialize_with = "filled")]
    pub summarize_agent: Option<String>,
    #[serde(deserialize_with = "filled")]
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
    /// Outputs older than this many turns are no longer sent (`0` disables masking).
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

/// Effective compression settings for a session or agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressionSettings {
    pub threshold: usize,
    pub keep_last: usize,
    pub merge: bool,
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
    /// From `models.sync_on_startup`. Only read at launch: ask the clients of `clients.toml`
    /// for their models, and offer to update `clients.toml` when some changed.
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

impl Settings {
    /// Compression settings for an internal CODE agent, overriding `history.*` where set.
    pub fn compression_for_code_agent(&self, role: &str) -> CompressionSettings {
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

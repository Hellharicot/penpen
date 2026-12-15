//! The parts of `config.yaml` and `clients.yaml`, one struct per responsibility. Most are
//! read as they are: each field is a setting of the group.
//!
//! Locking rule: holders of a settings guard must not take another lock. Only
//! `Conversation` may read settings while its own lock is held, so the lock
//! graph has no cycle.
use crate::config::providers::ProviderEntry;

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
pub const DEFAULT_MAX_ROUNDS: i64 = -1;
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
}

impl Default for ModelDefaults {
    fn default() -> Self {
        Self {
            chat: DEFAULT_CHAT_MODEL.into(),
            code: Some(DEFAULT_CODE_MODEL.into()),
            compress: None,
        }
    }
}

/// What the REPL starts with.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StartSettings {
    pub session: Option<String>,
    pub role: Option<String>,
    /// The session each agent starts with.
    pub agent_session: Option<String>,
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
    /// The language and country of the results, such as `fr-fr`.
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
    pub const ALL: [Self; 3] = [Self::Linkup, Self::Tavily, Self::Staan];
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
#[derive(Debug, Clone)]
pub struct DisplaySettings {
    pub highlight: bool,
    /// Shows `<think>...</think>` blocks; `false` hides the model's reasoning.
    pub show_thinking: bool,
    pub theme: Option<String>,
    /// Color name for `>> tool ...` lines in the REPL (dimmed when unset).
    pub tool_color: Option<String>,
    pub wrap: Option<String>,
    pub wrap_code: bool,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            highlight: true,
            show_thinking: true,
            theme: None,
            tool_color: None,
            wrap: None,
            wrap_code: false,
        }
    }
}

impl DisplaySettings {
    pub fn light_theme(&self) -> bool {
        matches!(self.theme.as_deref(), Some("light"))
    }
}

/// The line editor and its prompts.
#[derive(Debug, Clone)]
pub struct ReplSettings {
    pub keybindings: String,
    pub editor: Option<String>,
    pub left_prompt: Option<String>,
    pub right_prompt: Option<String>,
}

impl Default for ReplSettings {
    fn default() -> Self {
        Self {
            keybindings: "emacs".into(),
            editor: None,
            left_prompt: None,
            right_prompt: None,
        }
    }
}

/// Persistence and compression of chat history.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionSettings {
    /// Writes what is said outside of sessions to `messages.md`.
    pub save: bool,
    /// Asks when unset.
    pub save_session: Option<bool>,
    pub compress_threshold: usize,
    pub compress_keep_last: usize,
    pub compress_merge: bool,
    /// Roles whose prompts replace the built-in ones.
    pub summarize_role: Option<String>,
    pub merge_role: Option<String>,
    /// From `models`.
    #[serde(skip)]
    pub compress_model: Option<String>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            save: false,
            save_session: None,
            compress_threshold: DEFAULT_COMPRESS_THRESHOLD,
            compress_keep_last: DEFAULT_COMPRESS_KEEP_LAST,
            compress_merge: DEFAULT_COMPRESS_MERGE,
            summarize_role: None,
            merge_role: None,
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
pub enum Approval {
    /// Each change of a file, before it is made.
    Edit,
    /// Each task, before it is committed.
    #[default]
    Commit,
    /// The whole branch, at the end.
    Merge,
}

impl Approval {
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

impl Settings {
    /// For the code that knows nothing else of CODE mode.
    pub fn approval(&self) -> Approval {
        self.harness.read().approval
    }

    pub fn set_approval(&self, name: &str) -> Result<()> {
        let Some((_, approval)) = Approval::NAMES.iter().find(|(v, _)| *v == name) else {
            bail!("`approval` is `edit`, `commit` or `merge`");
        };
        self.harness.write().approval = *approval;
        Ok(())
    }
}

/// Limits of the DEV orchestration harness.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HarnessSettings {
    pub approval: Approval,
    /// Commands agents may use to read, besides the built-in ones. Each entry is the start
    /// of a command, such as `cargo tree`.
    pub read_commands: Vec<String>,
    /// Commands that check the work, such as `cargo test`, and may run without asking.
    pub test_commands: Vec<String>,
    /// Those of `test_commands` that the sandbox would stop, such as tests that need the network.
    pub outside_sandbox: Vec<String>,
    pub oracle_timeout_secs: u64,
    /// Never guessed: a language server may run code of the project, such as `build.rs`.
    pub language_servers: Vec<LanguageServerConfig>,
    pub language_server_timeout_secs: u64,
    pub max_rounds: i64,
    pub activity_log: bool,
    pub activity_log_max_lines: usize,
    /// Longest command line the harness accepts, in characters.
    pub max_command_length: usize,
}

impl Default for HarnessSettings {
    fn default() -> Self {
        Self {
            approval: Approval::default(),
            read_commands: vec![],
            test_commands: vec![],
            outside_sandbox: vec![],
            oracle_timeout_secs: DEFAULT_ORACLE_TIMEOUT_SECS,
            language_servers: vec![],
            language_server_timeout_secs: DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS,
            max_rounds: DEFAULT_MAX_ROUNDS,
            activity_log: DEFAULT_ACTIVITY_LOG,
            activity_log_max_lines: DEFAULT_ACTIVITY_LOG_MAX_LINES,
            max_command_length: DEFAULT_MAX_COMMAND_LENGTH,
        }
    }
}

/// Flags that affect every request of the current process.
#[derive(Debug, Clone)]
pub struct RunFlags {
    pub stream: bool,
    /// Injects the current date into the system prompt of every request.
    pub system_prompt_date: bool,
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
        }
    }
}

/// One independently shared handle per settings part.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub providers: Shared<ProviderSettings>,
    pub display: Shared<DisplaySettings>,
    pub repl: Shared<ReplSettings>,
    pub sessions: Shared<SessionSettings>,
    pub files: Shared<FileSettings>,
    pub tools: Shared<ToolSettings>,
    pub harness: Shared<HarnessSettings>,
    pub run: Shared<RunFlags>,
    pub start: Shared<StartSettings>,
    pub search: Shared<SearchSettings>,
}

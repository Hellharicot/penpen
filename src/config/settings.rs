//! The parts of `config.yaml`, one struct per responsibility.
//!
//! Locking rule: holders of a settings guard must not take another lock. Only
//! `Conversation` may read settings while its own lock is held, so the lock
//! graph has no cycle.
use crate::config::providers::ProviderEntry;

use indexmap::IndexMap;
use parking_lot::RwLock;
use serde::Deserialize;

use std::collections::HashMap;
use std::sync::Arc;

pub type Shared<T> = Arc<RwLock<T>>;

const SERVE_ADDR: &str = "127.0.0.1:8000";
const SYNC_MODELS_URL: &str =
    "https://raw.githubusercontent.com/hellharicot/penpen/refs/heads/main/models.yaml";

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
pub const DEFAULT_SYSTEM_PROMPT_DATE: bool = true;

/// Model choice and sampling a conversation starts from.
#[derive(Debug, Clone, Default)]
pub struct ModelDefaults {
    pub chat_model: String,
    pub code_model: Option<String>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub use_tools: Option<String>,
}

/// LLM providers and how to reach them.
#[derive(Debug, Clone, Default)]
pub struct ProviderSettings {
    pub clients: Vec<ProviderEntry>,
    pub user_agent: Option<String>,
    pub sync_models_url: Option<String>,
}

impl ProviderSettings {
    pub fn sync_models_url(&self) -> String {
        self.sync_models_url
            .clone()
            .unwrap_or_else(|| SYNC_MODELS_URL.into())
    }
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

/// Interactive editor behaviour and startup preludes.
#[derive(Debug, Clone)]
pub struct ReplSettings {
    pub keybindings: String,
    pub editor: Option<String>,
    pub left_prompt: Option<String>,
    pub right_prompt: Option<String>,
    pub repl_prelude: Option<String>,
    pub cmd_prelude: Option<String>,
    pub agent_prelude: Option<String>,
    pub save_shell_history: bool,
}

impl Default for ReplSettings {
    fn default() -> Self {
        Self {
            keybindings: "emacs".into(),
            editor: None,
            left_prompt: None,
            right_prompt: None,
            repl_prelude: None,
            cmd_prelude: None,
            agent_prelude: None,
            save_shell_history: true,
        }
    }
}

/// Persistence and compression of chat history.
#[derive(Debug, Clone)]
pub struct SessionSettings {
    pub save: bool,
    pub save_session: Option<bool>,
    pub compress_threshold: usize,
    pub compress_keep_last: usize,
    pub compress_model: Option<String>,
    pub summarize_prompt: Option<String>,
    pub compress_merge: bool,
    pub merge_prompt: Option<String>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            save: false,
            save_session: None,
            compress_threshold: DEFAULT_COMPRESS_THRESHOLD,
            compress_keep_last: DEFAULT_COMPRESS_KEEP_LAST,
            compress_model: None,
            summarize_prompt: None,
            compress_merge: DEFAULT_COMPRESS_MERGE,
            merge_prompt: None,
        }
    }
}

/// RAG tuning and how documents are loaded.
#[derive(Debug, Clone)]
pub struct RagSettings {
    pub embedding_model: Option<String>,
    pub reranker_model: Option<String>,
    pub top_k: usize,
    pub chunk_size: Option<usize>,
    pub chunk_overlap: Option<usize>,
    pub template: Option<String>,
    pub document_loaders: HashMap<String, String>,
}

impl Default for RagSettings {
    fn default() -> Self {
        Self {
            embedding_model: None,
            reranker_model: None,
            top_k: 5,
            chunk_size: None,
            chunk_overlap: None,
            template: None,
            document_loaders: Default::default(),
        }
    }
}

/// Whether tools may run, and the limits applied to them.
#[derive(Debug, Clone)]
pub struct ToolSettings {
    pub function_calling: bool,
    pub max_tool_output_chars: usize,
    pub tool_output_mask_keep_last: usize,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            function_calling: true,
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

/// Limits of the DEV orchestration harness.
#[derive(Debug, Clone)]
pub struct HarnessSettings {
    /// Commands agents may use to read, besides the built-in ones. Each entry is the start
    /// of a command, such as `cargo tree`.
    pub read_commands: Vec<String>,
    /// Commands that check the work, such as `cargo test`, and may run without asking.
    pub test_commands: Vec<String>,
    pub oracle_timeout_secs: u64,
    /// Never guessed: a language server may run code of the project, such as `build.rs`.
    pub language_servers: Vec<LanguageServerConfig>,
    pub language_server_timeout_secs: u64,
    pub max_rounds: i64,
    pub activity_log: bool,
    pub activity_log_max_lines: usize,
}

impl Default for HarnessSettings {
    fn default() -> Self {
        Self {
            read_commands: vec![],
            test_commands: vec![],
            oracle_timeout_secs: DEFAULT_ORACLE_TIMEOUT_SECS,
            language_servers: vec![],
            language_server_timeout_secs: DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS,
            max_rounds: DEFAULT_MAX_ROUNDS,
            activity_log: DEFAULT_ACTIVITY_LOG,
            activity_log_max_lines: DEFAULT_ACTIVITY_LOG_MAX_LINES,
        }
    }
}

/// Flags that affect every request of the current process.
#[derive(Debug, Clone)]
pub struct RunFlags {
    pub dry_run: bool,
    pub stream: bool,
    /// Injects the current date into the system prompt of every request.
    pub system_prompt_date: bool,
}

impl Default for RunFlags {
    fn default() -> Self {
        Self {
            dry_run: false,
            stream: true,
            system_prompt_date: DEFAULT_SYSTEM_PROMPT_DATE,
        }
    }
}

/// The built-in HTTP server.
#[derive(Debug, Clone, Default)]
pub struct ServeSettings {
    pub serve_addr: Option<String>,
}

impl ServeSettings {
    pub fn serve_addr(&self) -> String {
        self.serve_addr.clone().unwrap_or_else(|| SERVE_ADDR.into())
    }
}

/// One independently shared handle per settings part.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub providers: Shared<ProviderSettings>,
    pub display: Shared<DisplaySettings>,
    pub repl: Shared<ReplSettings>,
    pub sessions: Shared<SessionSettings>,
    pub rag: Shared<RagSettings>,
    pub tools: Shared<ToolSettings>,
    pub harness: Shared<HarnessSettings>,
    pub run: Shared<RunFlags>,
    pub serve: Shared<ServeSettings>,
}

fn copy<T: Clone>(part: &Shared<T>) -> Shared<T> {
    Arc::new(RwLock::new(part.read().clone()))
}

impl Settings {
    /// Independent copy, so an isolated run (a server request) cannot affect the original.
    pub fn fork(&self) -> Self {
        Self {
            providers: copy(&self.providers),
            display: copy(&self.display),
            repl: copy(&self.repl),
            sessions: copy(&self.sessions),
            rag: copy(&self.rag),
            tools: copy(&self.tools),
            harness: copy(&self.harness),
            run: copy(&self.run),
            serve: copy(&self.serve),
        }
    }
}

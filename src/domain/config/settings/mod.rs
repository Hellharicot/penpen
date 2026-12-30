//! The parts of the configuration files, one struct per responsibility. Most are
//! read as they are: each field is a setting of the group.
//!
//! Locking rule: holders of a settings guard must not take another lock. Only
//! `Conversation` may read settings while its own lock is held, so the lock
//! graph has no cycle.

mod core;
mod display;
mod filled;
mod harness;

pub use self::core::{
    ChatSettings, DEFAULT_MAX_TOOL_OUTPUT_CHARS, DEFAULT_SYSTEM_PROMPT_DATE, FileSettings,
    LinkupDepth, ModelDefaults, ProviderSettings, SearchClient, SearchProvider, SearchSettings,
    SessionSettings, Settings, Shared, StartSettings, ToolSettings,
};
#[cfg(test)]
pub use self::core::{DEFAULT_CHAT_MODEL, DEFAULT_CODE_MODEL, DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST};
pub use self::display::{
    AutoMode, DEFAULT_MASCOT_SPEECH_CHANCE, DefaultAutoMode, DisplaySettings, StatusSegment,
    TuiSettings,
};
pub use self::filled::{filled, filled_value};
#[cfg(test)]
pub use self::harness::{AgentSettings, MergeAfter};
pub use self::harness::{
    AskBefore, AuditMode, CodePane, CommitSignature, HARNESS_AGENT_ROLES, HarnessLimits,
    HarnessSettings, History, LanguageServerConfig, TestRatioSettings,
};

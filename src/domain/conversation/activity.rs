//! Port for recording structured CHAT activity events without depending on storage.
use std::fmt::Debug;
use std::path::PathBuf;

pub const DEFAULT_CHAT_ROLE: &str = "chat";

/// One structured CHAT activity log record.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ActivityEvent<'a> {
    pub subject: &'a str,
    pub role: &'a str,
    pub event: &'a str,
    pub tool: &'a str,
    pub detail: &'a str,
    pub model: &'a str,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

/// Sink for CHAT activity events.
pub trait ActivityLog: Debug + Send + Sync {
    /// Subject label associated with this log target (e.g. an ACP session id), if fixed.
    fn subject(&self) -> Option<&str> {
        None
    }

    /// Writes one activity event. Implementations should be best-effort.
    fn record(&self, event: ActivityEvent<'_>);

    /// Writes a process RSS event when supported by the runtime.
    fn record_rss(&self, _subject: &str, _role: &str, _label: &str) {}

    /// Takes the backing log directory once when available (used for end-of-run summaries).
    fn take_dir(&self) -> Option<PathBuf> {
        None
    }
}

//! Agent activity log for CHAT mode: `logs.csv` and `summary.txt` under
//! `~/.config/penpen/logs/<timestamp>-<pid>/`.
//!
//! Uses the exact same CSV schema, rotation, and summary engine as CODE mode so runs can
//! be compared directly:
//! - `lane`: `"chat"`
//! - `phase`: `"chat"`
//! - `subject`: session name (or `"unnamed"`), preserved across `delegate` calls
//! - `role`: active agent name (or `"chat"` when talking without an agent), switching to
//!   the callee agent name during `delegate` calls.
use crate::base::activity::{DEFAULT_ACTIVITY_LOG_MAX_LINES, append_activity_row, timestamp};
use crate::domain::config::settings::{ChatSettings, Shared};
use crate::infra::storage::paths;

use anyhow::Result;
use serde_json::Value;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const CHAT_LANE: &str = "chat";
pub const CHAT_PHASE: &str = "chat";
pub const DEFAULT_CHAT_ROLE: &str = "chat";

/// Run folder lazily created on the first logged CHAT event when `chat.activity_log` is true.
static CHAT_LOG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Debug, Default)]
struct SessionLogState {
    dir: Option<PathBuf>,
    finalized: bool,
}

/// Per-session activity log target (used by ACP so each session writes to its own
/// subdirectory `<timestamp>-<pid>/<session_id>/` with `subject = <session_id>`).
#[derive(Debug, Clone)]
pub struct ChatActivityLog {
    state: Arc<Mutex<SessionLogState>>,
    subdir: String,
    subject: String,
}

impl ChatActivityLog {
    pub fn new(session_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        Self {
            state: Arc::new(Mutex::new(SessionLogState::default())),
            subdir: session_id.clone(),
            subject: session_id,
        }
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub(crate) fn ensure_dir_under(&self, parent: &Path) -> Result<PathBuf> {
        let mut state = self.state.lock().unwrap_or_else(|v| v.into_inner());
        if state.finalized {
            anyhow::bail!(
                "session activity log `{}` is already finalized",
                self.subdir
            );
        }
        if let Some(dir) = state.dir.as_ref() {
            return Ok(dir.clone());
        }
        let dir = parent.join(&self.subdir);
        paths::make_private(&dir)?;
        state.dir = Some(dir.clone());
        Ok(dir)
    }

    pub fn ensure_dir(&self) -> Result<PathBuf> {
        {
            let state = self.state.lock().unwrap_or_else(|v| v.into_inner());
            if state.finalized {
                anyhow::bail!(
                    "session activity log `{}` is already finalized",
                    self.subdir
                );
            }
            if let Some(dir) = state.dir.as_ref() {
                return Ok(dir.clone());
            }
        }
        let parent = ensure_chat_log_dir()?;
        self.ensure_dir_under(&parent)
    }

    /// Takes the session log directory once and seals it so late tasks cannot recreate it.
    pub fn take_dir(&self) -> Option<PathBuf> {
        let mut state = self.state.lock().unwrap_or_else(|v| v.into_inner());
        state.finalized = true;
        state.dir.take()
    }
}

pub fn activity_log_enabled(chat: &Shared<ChatSettings>) -> bool {
    chat.read().activity_log
}

fn take_chat_log_dir() -> Option<PathBuf> {
    CHAT_LOG_DIR
        .lock()
        .unwrap_or_else(|v| v.into_inner())
        .take()
}

pub(crate) fn ensure_chat_log_dir() -> Result<PathBuf> {
    let mut slot = CHAT_LOG_DIR.lock().unwrap_or_else(|v| v.into_inner());
    if let Some(dir) = slot.as_ref() {
        return Ok(dir.clone());
    }
    let run_id = format!("{}-{}", timestamp(), std::process::id());
    let dir = paths::logs_dir().join(run_id);
    paths::make_private(&dir)?;
    *slot = Some(dir.clone());
    Ok(dir)
}

pub fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

/// Logs an event to an explicit directory with explicit `subject` and `role`.
#[expect(
    clippy::too_many_arguments,
    reason = "matches flat CSV activity log columns"
)]
pub fn log_event_in(
    dir: &Path,
    subject: &str,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
) -> Result<()> {
    let total = input_tokens.saturating_add(output_tokens);
    append_activity_row(
        dir,
        DEFAULT_ACTIVITY_LOG_MAX_LINES,
        CHAT_LANE,
        CHAT_PHASE,
        subject,
        role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        total,
        cost_usd,
    )
}

/// Returns the current run's CHAT log directory if logging is enabled and at least one event was recorded.
pub fn take_chat_log_dir_if_enabled(chat: &Shared<ChatSettings>) -> Option<PathBuf> {
    let dir = take_chat_log_dir()?;
    activity_log_enabled(chat).then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::activity::{ACTIVITY_FILE, ACTIVITY_HEADER};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-chat-activity-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn chat_log_uses_shared_csv_schema() {
        let dir = temp_dir("schema");
        log_event_in(
            &dir,
            "bench-1",
            "coder",
            "llm_round",
            "",
            "round 0, cache 50%",
            "test-model",
            100,
            50,
            20,
            0.01,
        )
        .unwrap();
        log_event_in(
            &dir,
            "bench-1",
            "coder",
            "tool_call",
            "run_read",
            r#"{"command":"ls"}"#,
            "",
            0,
            0,
            0,
            0.0,
        )
        .unwrap();
        log_event_in(
            &dir,
            "bench-1",
            "researcher",
            "delegate_start",
            "delegate",
            "delegation start to researcher",
            "",
            0,
            0,
            0,
            0.0,
        )
        .unwrap();
        log_event_in(
            &dir,
            "bench-1",
            "researcher",
            "llm_round",
            "",
            "round 0, cache 0%",
            "test-model",
            40,
            0,
            10,
            0.005,
        )
        .unwrap();
        log_event_in(
            &dir,
            "bench-1",
            "researcher",
            "delegate_end",
            "delegate",
            "delegation end, back from researcher, in=40 cached=0 out=10",
            "",
            0,
            0,
            0,
            0.0,
        )
        .unwrap();
        log_event_in(
            &dir,
            "bench-1",
            "coder",
            "tool_result",
            "run_read",
            r#"{"exit_code":0}"#,
            "",
            0,
            0,
            0,
            0.0,
        )
        .unwrap();

        let csv = std::fs::read_to_string(dir.join(ACTIVITY_FILE)).unwrap();
        assert_eq!(csv.lines().next(), Some(ACTIVITY_HEADER));
        assert_eq!(csv.lines().count(), 7);
        assert!(csv.contains(",chat,chat,bench-1,coder,llm_round,"));
        assert!(csv.contains(",chat,chat,bench-1,researcher,delegate_start,delegate,"));
        assert!(csv.contains(",chat,chat,bench-1,researcher,llm_round,"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

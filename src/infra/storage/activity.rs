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
use crate::base::activity::{
    DEFAULT_ACTIVITY_LOG_MAX_LINES, append_activity_row, current_rss_kb, timestamp,
};
use crate::domain::conversation::activity::{ActivityEvent, ActivityLog};
use crate::infra::storage::paths;

use anyhow::Result;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const CHAT_LANE: &str = "chat";
pub const CHAT_PHASE: &str = "chat";

/// Run folder lazily created on the first logged CHAT event when `chat.activity_log` is true.
static CHAT_LOG_DIR: Mutex<SessionLogState> = Mutex::new(SessionLogState {
    dir: None,
    finalized: false,
});

/// Default process-wide CHAT activity log writing to `~/.config/penpen/logs/<timestamp>-<pid>/`.
#[derive(Debug, Default, Clone, Copy)]
pub struct GlobalChatActivityLog;

impl ActivityLog for GlobalChatActivityLog {
    fn record(&self, event: ActivityEvent<'_>) {
        let Ok(dir) = ensure_chat_log_dir() else {
            return;
        };
        record_event_to(&dir, event);
    }

    fn record_rss(&self, subject: &str, role: &str, label: &str) {
        let Some(rss_kb) = current_rss_kb() else {
            return;
        };
        let Ok(dir) = ensure_chat_log_dir() else {
            return;
        };
        record_rss_to(&dir, subject, role, label, rss_kb);
    }

    fn take_dir(&self) -> Option<PathBuf> {
        take_chat_log_dir()
    }
}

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

impl ActivityLog for ChatActivityLog {
    fn subject(&self) -> Option<&str> {
        Some(&self.subject)
    }

    fn record(&self, event: ActivityEvent<'_>) {
        let Ok(dir) = self.ensure_dir() else {
            return;
        };
        record_event_to(&dir, event);
    }

    fn record_rss(&self, subject: &str, role: &str, label: &str) {
        let Some(rss_kb) = current_rss_kb() else {
            return;
        };
        let Ok(dir) = self.ensure_dir() else {
            return;
        };
        record_rss_to(&dir, subject, role, label, rss_kb);
    }

    fn take_dir(&self) -> Option<PathBuf> {
        ChatActivityLog::take_dir(self)
    }
}

fn record_event_to(dir: &Path, event: ActivityEvent<'_>) {
    let _ = log_event_in(
        dir,
        event.subject,
        event.role,
        event.event,
        event.tool,
        event.detail,
        event.model,
        event.input_tokens,
        event.cached_tokens,
        event.output_tokens,
        event.cost_usd,
    );
}

fn record_rss_to(dir: &Path, subject: &str, role: &str, label: &str, rss_kb: u64) {
    let detail = format!("{label}: {rss_kb}");
    let _ = log_event_in(dir, subject, role, "rss_kb", "", &detail, "", 0, 0, 0, 0.0);
}

fn take_chat_log_dir() -> Option<PathBuf> {
    let mut state = CHAT_LOG_DIR.lock().unwrap_or_else(|v| v.into_inner());
    state.finalized = true;
    state.dir.take()
}

pub(crate) fn ensure_chat_log_dir() -> Result<PathBuf> {
    let mut state = CHAT_LOG_DIR.lock().unwrap_or_else(|v| v.into_inner());
    if state.finalized {
        anyhow::bail!("chat activity log is already finalized");
    }
    if let Some(dir) = state.dir.as_ref() {
        return Ok(dir.clone());
    }
    let run_id = format!("{}-{}", timestamp(), std::process::id());
    let dir = paths::logs_dir().join(run_id);
    paths::make_private(&dir)?;
    state.dir = Some(dir.clone());
    Ok(dir)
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

    #[test]
    fn session_activity_log_creates_subdir_lazily_and_seals_on_take() {
        let parent = temp_dir("acp-parent");
        let session_log = ChatActivityLog::new("session-abc");

        assert_eq!(ActivityLog::subject(&session_log), Some("session-abc"));
        // No folder is created until a log event actually needs it.
        assert!(!parent.join("session-abc").exists());
        // `take_dir` seals the session log so late tasks cannot recreate it.
        assert_eq!(session_log.take_dir(), None);
        assert!(session_log.ensure_dir_under(&parent).is_err());
        assert!(!parent.join("session-abc").exists());

        let session_log_2 = ChatActivityLog::new("session-def");
        let dir = session_log_2.ensure_dir_under(&parent).unwrap();
        assert_eq!(dir, parent.join("session-def"));
        assert!(dir.is_dir());
        assert_eq!(ActivityLog::take_dir(&session_log_2), Some(dir));
        assert_eq!(ActivityLog::take_dir(&session_log_2), None);
        assert!(session_log_2.ensure_dir_under(&parent).is_err());

        let _ = std::fs::remove_dir_all(&parent);
    }
}

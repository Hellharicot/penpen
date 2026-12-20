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
use crate::chat::{AppContext, Conversation};
use crate::config::paths;
use crate::config::settings::{ChatSettings, Shared};
use crate::utils::activity::{
    DEFAULT_ACTIVITY_LOG_MAX_LINES, append_activity_row, current_rss_kb, timestamp,
};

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

    fn ensure_dir_under(&self, parent: &Path) -> Result<PathBuf> {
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

fn should_log(context: &AppContext) -> bool {
    activity_log_enabled(&context.settings.chat)
        && !context.conversation.read().working_mode.is_dev()
}

fn take_chat_log_dir() -> Option<PathBuf> {
    CHAT_LOG_DIR
        .lock()
        .unwrap_or_else(|v| v.into_inner())
        .take()
}

fn ensure_chat_log_dir() -> Result<PathBuf> {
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

fn ensure_target_dir(context: &AppContext) -> Result<PathBuf> {
    match &context.activity_log {
        Some(session_log) => session_log.ensure_dir(),
        None => ensure_chat_log_dir(),
    }
}

pub fn subject_for(conversation: &Conversation) -> String {
    conversation
        .delegate_subject
        .as_deref()
        .or_else(|| conversation.session.as_ref().map(|s| s.display_name()))
        .unwrap_or("unnamed")
        .to_string()
}

pub fn subject_for_context(context: &AppContext) -> String {
    context
        .activity_log
        .as_ref()
        .map(|log| log.subject().to_string())
        .unwrap_or_else(|| subject_for(&context.conversation.read()))
}

pub fn role_for(conversation: &Conversation) -> String {
    conversation
        .agent_name()
        .unwrap_or(DEFAULT_CHAT_ROLE)
        .to_string()
}

pub fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

/// Logs an event to an explicit directory with explicit `subject` and `role`.
#[allow(clippy::too_many_arguments)]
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

/// Logs a CHAT-mode event with explicit `subject` and `role` (used for delegation boundaries).
/// Errors are swallowed: a failed log must not break the conversation.
#[allow(clippy::too_many_arguments)]
pub fn log_event_with_role(
    context: &AppContext,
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
) {
    if !should_log(context) {
        return;
    }
    let Ok(dir) = ensure_target_dir(context) else {
        return;
    };
    let _ = log_event_in(
        &dir,
        subject,
        role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        cost_usd,
    );
}

/// Logs a CHAT-mode event using the context's session name (`subject`) and agent name (`role`).
/// Errors are swallowed: a failed log must not break the conversation.
#[allow(clippy::too_many_arguments)]
pub fn log_event(
    context: &AppContext,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
) {
    if !activity_log_enabled(&context.settings.chat) {
        return;
    }
    let (is_dev, subject, role) = {
        let conv = context.conversation.read();
        let subject = context
            .activity_log
            .as_ref()
            .map(|log| log.subject().to_string())
            .unwrap_or_else(|| subject_for(&conv));
        (conv.working_mode.is_dev(), subject, role_for(&conv))
    };
    if is_dev {
        return;
    }
    let Ok(dir) = ensure_target_dir(context) else {
        return;
    };
    let _ = log_event_in(
        &dir,
        &subject,
        &role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        cost_usd,
    );
}

/// Records the process resident memory alongside a lifecycle event for profiling parity with CODE mode.
pub fn log_rss_event(context: &AppContext, event: &str) {
    if let Some(rss_kb) = current_rss_kb() {
        log_event(
            context,
            "rss_kb",
            "",
            &format!("{event}: {rss_kb}"),
            "",
            0,
            0,
            0,
            0.0,
        );
    }
}

/// Returns the current run's CHAT log directory if logging is enabled and at least one event was recorded.
pub fn take_chat_log_dir_if_enabled(chat: &Shared<ChatSettings>) -> Option<PathBuf> {
    let dir = take_chat_log_dir()?;
    activity_log_enabled(chat).then_some(dir)
}

/// Returns a per-session CHAT log directory if logging is enabled and at least one event was recorded.
pub fn take_session_log_dir_if_enabled(context: &AppContext) -> Option<PathBuf> {
    let dir = context.activity_log.as_ref()?.take_dir()?;
    activity_log_enabled(&context.settings.chat).then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::RoleLike;
    use crate::chat::session::Session;
    use crate::utils::activity::{ACTIVITY_FILE, ACTIVITY_HEADER};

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
    fn subject_and_role_follow_session_agent_and_delegate_override() {
        let mut conv = Conversation::default();
        assert_eq!(subject_for(&conv), "unnamed");
        assert_eq!(role_for(&conv), "chat");

        let mut session = Session::new(&conv, Some("bench-session"));
        let mut role = crate::chat::Role::new("coder", "");
        role.set_model(conv.model.clone());
        session.set_role(role);
        conv.session = Some(session);

        assert_eq!(subject_for(&conv), "bench-session");
        assert_eq!(role_for(&conv), "coder");

        // Delegated callee keeps the caller's session name via delegate_subject.
        let mut callee = Conversation {
            is_delegate: true,
            delegate_subject: Some("bench-session".to_string()),
            ..Default::default()
        };
        let mut sub_session = Session::new(&callee, None);
        let mut sub_role = crate::chat::Role::new("researcher", "");
        sub_role.set_model(callee.model.clone());
        sub_session.set_role(sub_role);
        callee.session = Some(sub_session);

        assert_eq!(subject_for(&callee), "bench-session");
        assert_eq!(role_for(&callee), "researcher");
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
    fn disabled_chat_activity_log_writes_nothing() {
        let context = AppContext::default();
        context.settings.chat.write().activity_log = false;
        assert!(!activity_log_enabled(&context.settings.chat));

        // Verify `should_log` rejects both disabled setting and DEV mode.
        assert!(!should_log(&context));
        context.settings.chat.write().activity_log = true;
        assert!(should_log(&context));
        context.conversation.write().working_mode = crate::config::WorkingMode::Dev;
        assert!(!should_log(&context));
    }

    #[test]
    fn session_activity_log_creates_subdir_lazily_and_sets_subject() {
        let parent = temp_dir("acp-parent");
        let session_log = ChatActivityLog::new("session-abc");
        let context = AppContext::default().with_activity_log(session_log.clone());

        assert_eq!(subject_for_context(&context), "session-abc");
        // No folder is created until a log event actually needs it.
        assert!(!parent.join("session-abc").exists());
        // `take_dir` seals the session log so late tasks cannot recreate it.
        assert_eq!(session_log.take_dir(), None);
        assert!(session_log.ensure_dir_under(&parent).is_err());
        assert!(!parent.join("session-abc").exists());

        let session_log_2 = ChatActivityLog::new("session-def");
        let context_2 = AppContext::default().with_activity_log(session_log_2.clone());
        let dir = session_log_2.ensure_dir_under(&parent).unwrap();
        assert_eq!(dir, parent.join("session-def"));
        assert!(dir.is_dir());

        // `take_session_log_dir_if_enabled` honors `chat.activity_log` and seals the dir once.
        context_2.settings.chat.write().activity_log = false;
        assert_eq!(take_session_log_dir_if_enabled(&context_2), None);
        assert!(session_log_2.ensure_dir_under(&parent).is_err());

        let session_log_3 = ChatActivityLog::new("session-ghi");
        let context_3 = AppContext::default().with_activity_log(session_log_3.clone());
        let dir3 = session_log_3.ensure_dir_under(&parent).unwrap();
        context_3.settings.chat.write().activity_log = true;
        assert_eq!(take_session_log_dir_if_enabled(&context_3), Some(dir3));
        assert_eq!(take_session_log_dir_if_enabled(&context_3), None);
        assert!(session_log_3.ensure_dir_under(&parent).is_err());

        let _ = std::fs::remove_dir_all(&parent);
    }
}

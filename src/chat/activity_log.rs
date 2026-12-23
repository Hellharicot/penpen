//! Logging CHAT events using the active `AppContext` and `Conversation`.
use crate::base::activity::current_rss_kb;
use crate::chat::{AppContext, Conversation};
use crate::infra::storage::activity::{
    DEFAULT_CHAT_ROLE, activity_log_enabled, ensure_chat_log_dir, log_event_in,
};

use anyhow::Result;

use std::path::PathBuf;

fn should_log(context: &AppContext) -> bool {
    activity_log_enabled(&context.settings.chat)
        && !context.conversation.read().working_mode.is_dev()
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

/// Logs a CHAT-mode event with explicit `subject` and `role` (used for delegation boundaries).
/// Errors are swallowed: a failed log must not break the conversation.
#[expect(
    clippy::too_many_arguments,
    reason = "forwards flat CSV activity log columns"
)]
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
#[expect(
    clippy::too_many_arguments,
    reason = "forwards flat CSV activity log columns"
)]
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

#[cfg(test)]
mod tests {
    use super::{activity_log_enabled, role_for, should_log, subject_for, subject_for_context};
    use crate::chat::{AppContext, Conversation, RoleLike};
    use crate::infra::storage::activity::ChatActivityLog;

    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-chat-activity-log-{tag}-{}-{}",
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

        let mut session = conv.new_session(Some("bench-session"));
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
        let mut sub_session = callee.new_session(None);
        let mut sub_role = crate::chat::Role::new("researcher", "");
        sub_role.set_model(callee.model.clone());
        sub_session.set_role(sub_role);
        callee.session = Some(sub_session);

        assert_eq!(subject_for(&callee), "bench-session");
        assert_eq!(role_for(&callee), "researcher");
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
        context.conversation.write().working_mode = crate::domain::config::WorkingMode::Dev;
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
        assert_eq!(context_2.take_activity_log_dir_if_enabled(), None);
        assert!(session_log_2.ensure_dir_under(&parent).is_err());

        let session_log_3 = ChatActivityLog::new("session-ghi");
        let context_3 = AppContext::default().with_activity_log(session_log_3.clone());
        let dir3 = session_log_3.ensure_dir_under(&parent).unwrap();
        context_3.settings.chat.write().activity_log = true;
        assert_eq!(context_3.take_activity_log_dir_if_enabled(), Some(dir3));
        assert_eq!(context_3.take_activity_log_dir_if_enabled(), None);
        assert!(session_log_3.ensure_dir_under(&parent).is_err());

        let _ = std::fs::remove_dir_all(&parent);
    }
}

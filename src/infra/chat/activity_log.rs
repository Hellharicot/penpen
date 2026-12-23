//! Logging CHAT events using the active `AppContext` and `Conversation`.
use crate::domain::conversation::activity::{ActivityEvent, DEFAULT_CHAT_ROLE};
use crate::infra::chat::{AppContext, Conversation};

fn activity_log_enabled(context: &AppContext) -> bool {
    context.settings.chat.read().activity_log
}

fn should_log(context: &AppContext) -> bool {
    activity_log_enabled(context) && !context.conversation.read().working_mode.is_dev()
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
        .and_then(|log| log.subject())
        .map(str::to_string)
        .unwrap_or_else(|| subject_for(&context.conversation.read()))
}

pub fn role_for(conversation: &Conversation) -> String {
    conversation
        .agent_name()
        .unwrap_or(DEFAULT_CHAT_ROLE)
        .to_string()
}

fn current_target(context: &AppContext) -> Option<(String, String)> {
    if !activity_log_enabled(context) {
        return None;
    }
    let fixed_subject = context.activity_log.as_ref().and_then(|log| log.subject());
    let conv = context.conversation.read();
    if conv.working_mode.is_dev() {
        return None;
    }
    let subject = fixed_subject
        .map(str::to_string)
        .unwrap_or_else(|| subject_for(&conv));
    let role = role_for(&conv);
    Some((subject, role))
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
    let Some(log) = context.activity_log.as_ref() else {
        return;
    };
    if !should_log(context) {
        return;
    }
    log.record(ActivityEvent {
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
    });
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
    let Some(log) = context.activity_log.as_ref() else {
        return;
    };
    let Some((subject, role)) = current_target(context) else {
        return;
    };
    log.record(ActivityEvent {
        subject: &subject,
        role: &role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        cost_usd,
    });
}

/// Records the process resident memory alongside a lifecycle event for profiling parity with CODE mode.
pub fn log_rss_event(context: &AppContext, event: &str) {
    let Some(log) = context.activity_log.as_ref() else {
        return;
    };
    let Some((subject, role)) = current_target(context) else {
        return;
    };
    log.record_rss(&subject, &role, event);
}

#[cfg(test)]
mod tests {
    use super::{
        activity_log_enabled, log_event, log_event_with_role, log_rss_event, role_for, should_log,
        subject_for, subject_for_context,
    };
    use crate::domain::conversation::activity::{ActivityEvent, ActivityLog};
    use crate::domain::conversation::role::{Role, RoleLike};
    use crate::infra::chat::{AppContext, Conversation};

    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct FakeActivityLog {
        subject: Option<String>,
        dir: Mutex<Option<PathBuf>>,
        events: Mutex<Vec<String>>,
    }

    impl FakeActivityLog {
        fn with_subject(subject: &str, dir: PathBuf) -> Self {
            Self {
                subject: Some(subject.to_string()),
                dir: Mutex::new(Some(dir)),
                events: Mutex::new(Vec::new()),
            }
        }
    }

    impl ActivityLog for FakeActivityLog {
        fn subject(&self) -> Option<&str> {
            self.subject.as_deref()
        }

        fn record(&self, event: ActivityEvent<'_>) {
            self.events.lock().unwrap().push(format!(
                "{}:{}:{}:{}",
                event.subject, event.role, event.event, event.detail
            ));
        }

        fn record_rss(&self, subject: &str, role: &str, label: &str) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{subject}:{role}:rss_kb:{label}"));
        }

        fn take_dir(&self) -> Option<PathBuf> {
            self.dir.lock().unwrap().take()
        }
    }

    #[test]
    fn subject_and_role_follow_session_agent_and_delegate_override() {
        let mut conv = Conversation::default();
        assert_eq!(subject_for(&conv), "unnamed");
        assert_eq!(role_for(&conv), "chat");

        let mut session = conv.new_session(Some("bench-session"));
        let mut role = Role::parse("coder", "");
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
        let mut sub_role = Role::parse("researcher", "");
        sub_role.set_model(callee.model.clone());
        sub_session.set_role(sub_role);
        callee.session = Some(sub_session);

        assert_eq!(subject_for(&callee), "bench-session");
        assert_eq!(role_for(&callee), "researcher");
    }

    #[test]
    fn disabled_chat_activity_log_writes_nothing() {
        let fake = Arc::new(FakeActivityLog::default());
        let context = AppContext::default().with_activity_log(fake.clone());
        context.settings.chat.write().activity_log = false;
        assert!(!activity_log_enabled(&context));
        assert!(!should_log(&context));

        log_event(&context, "turn_start", "", "hi", "", 0, 0, 0, 0.0);
        log_rss_event(&context, "turn_start");
        assert!(fake.events.lock().unwrap().is_empty());

        context.settings.chat.write().activity_log = true;
        assert!(should_log(&context));
        context.conversation.write().working_mode = crate::domain::config::WorkingMode::Dev;
        assert!(!should_log(&context));

        log_event_with_role(&context, "s", "r", "e", "", "d", "", 0, 0, 0, 0.0);
        assert!(fake.events.lock().unwrap().is_empty());
    }

    #[test]
    fn injected_activity_log_receives_events_and_honors_take_dir_flag() {
        let fake = Arc::new(FakeActivityLog::with_subject(
            "session-abc",
            PathBuf::from("/tmp/session-abc"),
        ));
        let context = AppContext::default().with_activity_log(fake.clone());
        context.settings.chat.write().activity_log = true;

        assert_eq!(subject_for_context(&context), "session-abc");
        log_event(&context, "turn_start", "", "go", "", 0, 0, 0, 0.0);
        log_event_with_role(
            &context,
            "session-abc",
            "researcher",
            "d",
            "",
            "ok",
            "",
            0,
            0,
            0,
            0.0,
        );
        log_rss_event(&context, "turn_end");

        assert_eq!(
            *fake.events.lock().unwrap(),
            vec![
                "session-abc:chat:turn_start:go",
                "session-abc:researcher:d:ok",
                "session-abc:chat:rss_kb:turn_end",
            ]
        );

        // Disabled setting suppresses returning the directory even when the sink has one.
        context.settings.chat.write().activity_log = false;
        assert_eq!(context.take_activity_log_dir_if_enabled(), None);

        let fake_enabled = Arc::new(FakeActivityLog::with_subject(
            "session-def",
            PathBuf::from("/tmp/session-def"),
        ));
        let context_enabled = AppContext::default().with_activity_log(fake_enabled);
        context_enabled.settings.chat.write().activity_log = true;
        assert_eq!(
            context_enabled.take_activity_log_dir_if_enabled(),
            Some(PathBuf::from("/tmp/session-def"))
        );
        assert_eq!(context_enabled.take_activity_log_dir_if_enabled(), None);
    }
}

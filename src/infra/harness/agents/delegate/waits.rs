//! The waits of the requests of an agent, in the activity log: they would pass for slow models.
use crate::base::request_wait::RequestWait;
use crate::infra::chat::AppContext;
use crate::infra::harness::logs::activity::{HarnessEvent, log_event};

pub(super) fn log_waits(
    config: &AppContext,
    role: &str,
    model: String,
) -> impl Fn(&RequestWait) + Send + Sync + 'static {
    let (harness, role) = (config.settings.harness.clone(), role.to_string());
    move |wait| {
        let (event, detail) = describe(wait);
        log_event(
            &harness,
            &HarnessEvent {
                role: &role,
                event,
                detail: &detail,
                model: &model,
                ..Default::default()
            },
        );
    }
}

fn describe(wait: &RequestWait) -> (&'static str, String) {
    match wait {
        RequestWait::Refused {
            retry,
            delay,
            reason,
        } => (
            "llm_retry",
            format!(
                "retry {retry} — rate limited (429): {reason} — retrying in {}ms",
                delay.as_millis()
            ),
        ),
        RequestWait::Throttled { waited, limit } => (
            "llm_throttled",
            format!(
                "waited {}ms for room in {limit} tokens per minute",
                waited.as_millis()
            ),
        ),
    }
}

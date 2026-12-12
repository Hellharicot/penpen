//! Who gets a message typed in DEV mode: the pilot of the current phase or, while an
//! agent is running, a queue read when it returns. Also the state to forget between
//! phases.
use crate::chat::AppContext;
use crate::harness::attempts;
use crate::harness::dev_state::dev_state_mut;
use crate::harness::state::{Phase, current_phase};
use crate::utils::AbortSignal;

use anyhow::{Result, bail};

use std::sync::Mutex;

static PENDING_MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// While set, the REPL queues what the user types.
static EXECUTION_IN_PROGRESS: Mutex<bool> = Mutex::new(false);

/// The user is only asked once whether to move to the next phase.
static NEXT_PROMPTED: Mutex<bool> = Mutex::new(false);

/// The pilot waiting for the running sub-agent, which answers its questions.
static CALLER_PILOT: Mutex<Option<String>> = Mutex::new(None);

pub fn caller_pilot() -> Option<String> {
    CALLER_PILOT.lock().ok().and_then(|g| g.clone())
}

pub(crate) fn set_caller_pilot(pilot: Option<String>) {
    if let Ok(mut g) = CALLER_PILOT.lock() {
        *g = pilot;
    }
}

pub fn next_prompted() -> bool {
    NEXT_PROMPTED.lock().map(|b| *b).unwrap_or(false)
}

pub fn set_next_prompted(prompted: bool) {
    if let Ok(mut b) = NEXT_PROMPTED.lock() {
        *b = prompted;
    }
}

pub fn execution_in_progress() -> bool {
    EXECUTION_IN_PROGRESS.lock().map(|b| *b).unwrap_or(false)
}

pub fn set_execution_in_progress(running: bool) {
    if let Ok(mut b) = EXECUTION_IN_PROGRESS.lock() {
        *b = running;
    }
}

/// At the end of the pipeline, a new message starts over with the specs.
pub fn route_target_pilot(phase: Phase) -> &'static str {
    match phase {
        Phase::EndOfPipeline => Phase::Phase1Spec.pilot(),
        other => other.pilot(),
    }
}

pub fn enqueue_pending_message(message: &str) {
    if let Ok(mut queue) = PENDING_MESSAGES.lock() {
        queue.push(message.to_string());
    }
}

pub fn drain_pending_messages() -> Vec<String> {
    match PENDING_MESSAGES.lock() {
        Ok(mut queue) => std::mem::take(&mut *queue),
        Err(_) => Vec::new(),
    }
}

pub fn pending_count() -> usize {
    PENDING_MESSAGES.lock().map(|q| q.len()).unwrap_or(0)
}

/// Tells the user's messages from the sub-agent's result.
pub fn format_pending_for_pilot(messages: &[String]) -> String {
    let mut out = String::new();
    for m in messages {
        out.push_str("\n\n## User message (pending during execution)\n\n");
        out.push_str(m.trim());
    }
    out
}

pub fn route_free_message(config: &AppContext, message: &str) -> Result<(String, String)> {
    if !config.conversation.read().working_mode.is_dev() {
        bail!("Harness routing only applies in DEV mode");
    }
    let dir = crate::harness::project_harness_dir()?;
    let phase = current_phase(&dir)?;
    let pilot = route_target_pilot(phase);
    if pilot.is_empty() {
        bail!("No active pilot for the current phase");
    }
    Ok((pilot.to_string(), message.to_string()))
}

/// Returns `false` if it was already aborted.
pub fn trigger_global_abort(abort_signal: &AbortSignal) -> bool {
    let was_aborted = abort_signal.aborted_ctrlc();
    abort_signal.set_ctrlc();
    !was_aborted
}

pub fn is_aborted(abort_signal: &AbortSignal) -> bool {
    abort_signal.aborted_ctrlc()
}

/// Forgets everything but the blackboard, from which the work then resumes. Called on
/// every phase change and on `:reload`.
pub fn purge_ram(config: &AppContext) -> Result<()> {
    config.conversation.write().exit_session()?;
    if let Ok(dir) = crate::harness::project_harness_dir()
        && let Ok(phase) = current_phase(&dir)
        && let Some(name) = crate::harness::pilot_session::phase_session_name(phase)
    {
        let _ = crate::harness::pilot_session::delete_pilot_session(&dir, name);
        let _ = crate::harness::pilot_session::delete_subagent_sessions_for_phase(&dir, name);
    }
    dev_state_mut(&mut config.conversation.write()).pilot_session = None;
    dev_state_mut(&mut config.conversation.write())
        .subagent_sessions
        .clear();
    let _ = drain_pending_messages();
    attempts::forget_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Phase, attempts, enqueue_pending_message, pending_count, purge_ram, route_target_pilot,
    };
    use crate::chat::AppContext;
    use crate::harness::dev_state::dev_state;

    #[test]
    fn end_of_pipeline_routes_to_specs_phase1() {
        assert_eq!(route_target_pilot(Phase::EndOfPipeline), "%specifier%");
    }

    #[test]
    fn purge_ram_clears_the_pending_queue_and_the_attempts() {
        enqueue_pending_message("pending");
        attempts::record_failure("T-purge", "reason");
        assert!(pending_count() > 0);
        assert!(attempts::failure_count("T-purge") > 0);

        let config: crate::chat::AppContext = AppContext::default();
        purge_ram(&config).unwrap();

        assert_eq!(pending_count(), 0);
        assert_eq!(attempts::failure_count("T-purge"), 0);
        assert!(config.conversation.read().session.is_none());
        assert!(
            dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
    }
}

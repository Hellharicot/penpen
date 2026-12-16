//! Who gets a message: the pilot of the current phase for the user's, the calling agent for
//! the questions of a sub-agent. Also the state to forget between phases.
use crate::chat::AppContext;
use crate::harness::attempts;
use crate::harness::dev_state::dev_state_mut;
use crate::harness::state::{Phase, current_phase};
use crate::utils::AbortSignal;

use anyhow::{Result, bail};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The user is only asked once whether to move to the next phase.
static NEXT_PROMPTED: Mutex<bool> = Mutex::new(false);

/// The questions of the running sub-agent for the agent that called it. `None` when no
/// agent is there to answer.
static QUESTIONS: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn questions() -> MutexGuard<'static, Option<Vec<String>>> {
    QUESTIONS.lock().unwrap_or_else(|err| err.into_inner())
}

/// Held by an agent while its sub-agent runs, to get its questions.
pub struct Caller(());

impl Caller {
    pub fn listen() -> Self {
        *questions() = Some(vec![]);
        Self(())
    }

    /// The questions asked, if any.
    pub fn take_question(self) -> Option<String> {
        let asked = questions().take()?.join("\n\n");
        (!asked.is_empty()).then_some(asked)
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        *questions() = None;
    }
}

/// Returns `false` when there is no calling agent to answer.
pub fn ask_caller(question: &str) -> bool {
    let mut questions = questions();
    if let Some(asked) = questions.as_mut() {
        asked.push(question.trim().to_string());
    }
    questions.is_some()
}

/// The sub-agent must then end its turn: its caller only answers once it has returned.
pub fn is_caller_asked() -> bool {
    questions().as_ref().is_some_and(|v| !v.is_empty())
}

/// Whether `%specifier%` said so since the user was last asked. Its specs are only locked by
/// the user, so nothing else tells.
static SPECS_FINISHED: AtomicBool = AtomicBool::new(false);

pub fn set_specs_finished(is_finished: bool) {
    SPECS_FINISHED.store(is_finished, Ordering::SeqCst);
}

pub fn specs_finished() -> bool {
    SPECS_FINISHED.load(Ordering::SeqCst)
}

pub fn next_prompted() -> bool {
    NEXT_PROMPTED.lock().map(|b| *b).unwrap_or(false)
}

pub fn set_next_prompted(prompted: bool) {
    if let Ok(mut b) = NEXT_PROMPTED.lock() {
        *b = prompted;
    }
}

/// At the end of the pipeline, a new message starts over with the specs.
/// What the user types goes to the design: the build runs in its own lane, and asks with
/// `:answer`.
pub fn route_target_pilot(phase: Phase) -> &'static str {
    match phase {
        Phase::Phase4Exec | Phase::Phase5Review | Phase::EndOfPipeline => Phase::Phase1Spec.pilot(),
        other => other.pilot(),
    }
}

pub fn route_free_message(config: &AppContext, message: &str) -> Result<(String, String)> {
    if !config.conversation.read().working_mode.is_dev() {
        bail!("Harness routing only applies in CODE mode");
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
/// every phase change.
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
    attempts::forget_all();
    crate::harness::tester::forget_waiting();
    set_specs_finished(false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Phase, attempts, purge_ram, route_target_pilot};
    use crate::chat::AppContext;
    use crate::harness::dev_state::dev_state;

    #[test]
    fn end_of_pipeline_routes_to_specs_phase1() {
        assert_eq!(route_target_pilot(Phase::EndOfPipeline), "%specifier%");
    }

    #[test]
    fn purge_ram_forgets_the_session_and_the_attempts() {
        attempts::record_failure("T-purge", "reason");
        assert!(attempts::failure_count("T-purge") > 0);

        let config: crate::chat::AppContext = AppContext::default();
        purge_ram(&config).unwrap();

        assert_eq!(attempts::failure_count("T-purge"), 0);
        assert!(config.conversation.read().session.is_none());
        assert!(
            dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
    }
}

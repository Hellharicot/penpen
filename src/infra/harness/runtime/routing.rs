//! Who gets a message: the pilot of the Design lane (`_specifier`) for the user's free
//! messages, and the calling agent (per lane) for the questions of a sub-agent. Also the
//! state to forget between phases.
use crate::base::AbortSignal;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::state::{Phase, current_phase};
use crate::infra::harness::lane;
use crate::infra::harness::lane::Lane;
use crate::infra::harness::runtime::dev_state::dev_state_mut;

use anyhow::{Result, bail};

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The user is only asked once per lane whether to move to the next phase.
static NEXT_PROMPTED: Mutex<[bool; Lane::COUNT]> = Mutex::new([false; Lane::COUNT]);

/// The questions of the running sub-agent for the agent that called it, isolated per lane
/// so concurrent sub-agents in Design, Plan, and Build never interfere.
static QUESTIONS: Mutex<[Option<Vec<String>>; Lane::COUNT]> = Mutex::new([None, None, None]);

tokio::task_local! {
    /// Per-future question bucket used when multiple sub-agents run concurrently on one lane.
    static CALLER_QUESTIONS: Arc<Mutex<Option<Vec<String>>>>;
}

/// Runs `fut` with its own isolated `Caller` question bucket so concurrent sub-agents on
/// the same lane never overwrite or steal each other's questions.
pub async fn scope_caller<F: Future>(fut: F) -> F::Output {
    CALLER_QUESTIONS
        .scope(Arc::new(Mutex::new(None)), fut)
        .await
}

fn current_slot() -> Option<Arc<Mutex<Option<Vec<String>>>>> {
    CALLER_QUESTIONS.try_with(Arc::clone).ok()
}

fn questions() -> MutexGuard<'static, [Option<Vec<String>>; Lane::COUNT]> {
    QUESTIONS.lock().unwrap_or_else(|err| err.into_inner())
}

/// Held by an agent while its sub-agent runs, to get its questions on the current lane.
pub struct Caller {
    lane: usize,
    slot: Option<Arc<Mutex<Option<Vec<String>>>>>,
}

impl Caller {
    pub fn listen() -> Self {
        let lane = lane::current().index();
        let slot = current_slot();
        if let Some(ref slot) = slot {
            *slot.lock().unwrap_or_else(|err| err.into_inner()) = Some(vec![]);
        } else {
            questions()[lane] = Some(vec![]);
        }
        Self { lane, slot }
    }

    /// The questions asked, if any.
    pub fn take_question(self) -> Option<String> {
        let asked = if let Some(ref slot) = self.slot {
            slot.lock().unwrap_or_else(|err| err.into_inner()).take()?
        } else {
            questions()[self.lane].take()?
        }
        .join("\n\n");
        (!asked.is_empty()).then_some(asked)
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        if let Some(ref slot) = self.slot {
            *slot.lock().unwrap_or_else(|err| err.into_inner()) = None;
        } else {
            questions()[self.lane] = None;
        }
    }
}

/// Returns `false` when there is no calling agent on this lane to answer.
pub fn ask_caller(question: &str) -> bool {
    if let Some(slot) = current_slot() {
        let mut guard = slot.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(asked) = guard.as_mut() {
            asked.push(question.trim().to_string());
        }
        return guard.is_some();
    }
    let lane = lane::current().index();
    let mut all = questions();
    if let Some(asked) = all[lane].as_mut() {
        asked.push(question.trim().to_string());
    }
    all[lane].is_some()
}

/// The sub-agent must then end its turn: its caller only answers once it has returned.
pub fn is_caller_asked() -> bool {
    if let Some(slot) = current_slot() {
        return slot
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .is_some_and(|v| !v.is_empty());
    }
    let lane = lane::current().index();
    questions()[lane].as_ref().is_some_and(|v| !v.is_empty())
}

/// Whether `_specifier` said so since the user was last asked. Its specs are only locked by
/// the user, so nothing else tells.
static SPECS_FINISHED: AtomicBool = AtomicBool::new(false);

pub fn set_specs_finished(is_finished: bool) {
    SPECS_FINISHED.store(is_finished, Ordering::SeqCst);
}

pub fn specs_finished() -> bool {
    SPECS_FINISHED.load(Ordering::SeqCst)
}

pub fn next_prompted() -> bool {
    let lane = lane::current().index();
    NEXT_PROMPTED.lock().map(|arr| arr[lane]).unwrap_or(false)
}

pub fn set_next_prompted(prompted: bool) {
    let lane = lane::current().index();
    if let Ok(mut arr) = NEXT_PROMPTED.lock() {
        arr[lane] = prompted;
    }
}

/// Resets the Design lane's prompt/specs-finished flags even when called from a background lane.
pub fn reset_design_prompt_state() {
    set_specs_finished(false);
    if let Ok(mut arr) = NEXT_PROMPTED.lock() {
        arr[Lane::Design.index()] = false;
    }
}

/// What the user types in the Design lane always goes to `_specifier`:
/// audit and plan run in the Plan lane, and build and review run in the Build lane.
pub fn route_target_pilot(_phase: Phase) -> &'static str {
    Phase::Phase1Spec.pilot()
}

pub fn route_free_message(config: &AppContext, message: &str) -> Result<(String, String)> {
    if !config.conversation.read().working_mode.is_dev() {
        bail!("Harness routing only applies in CODE mode");
    }
    let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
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

/// Forgets the RAM session and on-disk pilot session of a single `phase_name` (such as
/// `"audit"` or `"plan"`) without disturbing Build's task attempts/tester or Design's specs state.
pub fn purge_phase_ram(config: &AppContext, phase_name: &str) -> Result<()> {
    config.conversation.write().exit_session()?;
    if let Ok(dir) = crate::infra::harness::workspace::project::project_harness_dir()
        && !phase_name.is_empty()
    {
        let _ =
            crate::infra::harness::runtime::pilot_session::delete_pilot_session(&dir, phase_name);
        let _ = crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
            &dir, phase_name,
        );
    }
    let mut conversation = config.conversation.write();
    let state = dev_state_mut(&mut conversation);
    state.pilot_session = None;
    state.subagent_sessions.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Caller, Phase, ask_caller, is_caller_asked, route_target_pilot};
    use crate::infra::chat::AppContext;

    #[test]
    fn end_of_pipeline_routes_to_specs_phase1() {
        assert_eq!(route_target_pilot(Phase::EndOfPipeline), "PenSpecs");
        assert_eq!(route_target_pilot(Phase::Phase2Audit), "PenSpecs");
        assert_eq!(route_target_pilot(Phase::Phase3Plan), "PenSpecs");
    }

    #[test]
    fn caller_questions_are_isolated_per_lane() {
        let design_caller = Caller::listen();
        assert!(ask_caller("design question"));
        assert!(is_caller_asked());

        let (tx, rx) = std::sync::mpsc::channel();
        let handle = crate::infra::harness::runtime::lanes::spawn_plan(
            &AppContext::default(),
            move |_| async move {
                assert!(!is_caller_asked(), "plan lane has no caller yet");
                let plan_caller = Caller::listen();
                assert!(ask_caller("plan question"));
                tx.send(plan_caller.take_question()).unwrap();
            },
        )
        .unwrap();
        handle.join().unwrap();
        assert_eq!(rx.recv().unwrap().as_deref(), Some("plan question"));
        assert_eq!(
            design_caller.take_question().as_deref(),
            Some("design question")
        );
    }

    #[tokio::test]
    async fn scoped_caller_questions_are_isolated_within_one_lane() {
        use super::scope_caller;
        use std::sync::Arc;

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let b2 = Arc::clone(&barrier);
        let (q1, q2) = tokio::join!(
            scope_caller(async move {
                let caller = Caller::listen();
                assert!(ask_caller("first"));
                b1.wait().await;
                assert!(is_caller_asked());
                caller.take_question()
            }),
            scope_caller(async move {
                let caller = Caller::listen();
                b2.wait().await;
                assert!(!is_caller_asked());
                assert!(ask_caller("second"));
                caller.take_question()
            }),
        );
        assert_eq!(q1.as_deref(), Some("first"));
        assert_eq!(q2.as_deref(), Some("second"));
    }
}

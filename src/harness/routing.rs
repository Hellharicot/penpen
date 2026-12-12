//! Message routing, pending queue & global interruption in DEV mode.
//!
//! - **Routing**: in DEV mode, every free message is routed to the pilot of the
//!   current phase; at the end of the pipeline (Phase 5 APPROVED), it goes by
//!   default to `:specs` (Phase 1), with `review.md` still available.
//! - **Queue**: messages typed during an execution (sub-agent running) are
//!   queued and injected into the pilot's context when the sub-agent returns.
//! - **Interruption**: a global `CTRL+C` in DEV mode cancels the LLM call, tools
//!   and sub-agents through the shared `AbortSignal`, cleans up and returns
//!   control to the REPL.
//!
//! None of these functions makes a real LLM call: routing only determines the
//! target pilot and hands back the message to inject (or queues it).
use crate::chat::AppContext;
use crate::harness::dev_state::dev_state_mut;
use crate::harness::phases::BlockedCounter;
use crate::harness::state::{Phase, current_phase};
use crate::utils::AbortSignal;

use anyhow::{Result, bail};

use std::sync::{LazyLock, Mutex};

/// Global queue of messages typed while an execution is in progress. They are
/// stored here and drained by [`drain_pending_messages`] when the sub-agent
/// returns.
static PENDING_MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// BLOCKED counter per `T-x` task, in RAM only.
/// Destroyed on every phase transition and on `:reload`.
static BLOCKED_COUNTER: LazyLock<Mutex<BlockedCounter>> =
    LazyLock::new(|| Mutex::new(BlockedCounter::new()));

/// RAM flag "a harness execution is in progress": while it is set, the REPL
/// feeds `enqueue_pending_message` instead of interrupting.
static EXECUTION_IN_PROGRESS: Mutex<bool> = Mutex::new(false);

/// RAM flag "the Y/n prompt to move to the next phase was already shown for the
/// current state": avoids asking again after every message while the state has
/// not changed. Reset on every advance.
static NEXT_PROMPTED: Mutex<bool> = Mutex::new(false);

/// Calling pilot (saved_pilot) set by `SubagentPilotGuard::new` while a
/// sub-agent runs, restored on Drop. Lets `request_info` / `escalate_user`
/// route the question to the pilot instead of blocking on the user when the
/// call comes from a sub-agent.
static CALLER_PILOT: Mutex<Option<String>> = Mutex::new(None);

/// Current calling pilot (`Some(p)` during a sub-agent run, `None` otherwise).
pub fn caller_pilot() -> Option<String> {
    CALLER_PILOT.lock().ok().and_then(|g| g.clone())
}

/// Sets the calling pilot (internal: used by the RAII guard).
pub(crate) fn set_caller_pilot(pilot: Option<String>) {
    if let Ok(mut g) = CALLER_PILOT.lock() {
        *g = pilot;
    }
}

/// `true` if the "move to the next phase?" prompt was already shown for the
/// current blackboard state.
pub fn next_prompted() -> bool {
    NEXT_PROMPTED.lock().map(|b| *b).unwrap_or(false)
}

/// Sets the "next phase prompt shown" flag.
pub fn set_next_prompted(prompted: bool) {
    if let Ok(mut b) = NEXT_PROMPTED.lock() {
        *b = prompted;
    }
}

/// `true` if a harness execution (LLM call / tool / sub-agent) is in progress:
/// the REPL then queues the messages typed by the user.
pub fn execution_in_progress() -> bool {
    EXECUTION_IN_PROGRESS.lock().map(|b| *b).unwrap_or(false)
}

/// Sets the "execution in progress" flag.
pub fn set_execution_in_progress(running: bool) {
    if let Ok(mut b) = EXECUTION_IN_PROGRESS.lock() {
        *b = running;
    }
}

/// Pilot that receives a free message in DEV mode.
///
/// - Phase 1..5 -> pilot of the phase (`%specifier%`, `%auditor%`,
///   `%planner%`, `%lead%`, `%reviewer%`);
/// - End of pipeline (Phase 5 APPROVED) -> back to `:specs` (Phase 1): the
///   pilot is `%specifier%` and `review.md` stays available for the report.
pub fn route_target_pilot(phase: Phase) -> &'static str {
    match phase {
        Phase::EndOfPipeline => Phase::Phase1Spec.pilot(),
        other => other.pilot(),
    }
}

/// Records a message typed while a sub-agent is running.
pub fn enqueue_pending_message(message: &str) {
    if let Ok(mut queue) = PENDING_MESSAGES.lock() {
        queue.push(message.to_string());
    }
}

/// Drains the queue and returns the pending messages in the order they were
/// typed. They are injected into the pilot's context when the sub-agent
/// returns.
pub fn drain_pending_messages() -> Vec<String> {
    match PENDING_MESSAGES.lock() {
        Ok(mut queue) => std::mem::take(&mut *queue),
        Err(_) => Vec::new(),
    }
}

/// Number of messages currently pending (useful for tests and display).
pub fn pending_count() -> usize {
    PENDING_MESSAGES.lock().map(|q| q.len()).unwrap_or(0)
}

/// Formats the pending messages for injection into the pilot's context when a
/// sub-agent returns: one block per message, prefixed so that the pilot can
/// tell the user's input from the sub-agent's result.
pub fn format_pending_for_pilot(messages: &[String]) -> String {
    let mut out = String::new();
    for m in messages {
        out.push_str("\n\n## User message (pending during execution)\n\n");
        out.push_str(m.trim());
    }
    out
}

/// Routes a free user message in DEV mode: determines the current phase from
/// the Blackboard, picks the target pilot (end of pipeline -> `:specs`) and
/// returns the pair `(pilot, message to inject)`.
///
/// Makes no LLM call. Fails if the Blackboard is not initialized.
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

/// Propagates the global interruption (CTRL+C): sets the abort flag on the
/// shared signal, the same one passed to LLM calls, tools and delegated
/// sub-sessions. Returns `true` if the signal was not already set (i.e. the
/// abort was actually triggered).
pub fn trigger_global_abort(abort_signal: &AbortSignal) -> bool {
    let was_aborted = abort_signal.aborted_ctrlc();
    abort_signal.set_ctrlc();
    !was_aborted
}

/// `true` if a harness execution (LLM call / tool / sub-agent) must stop.
pub fn is_aborted(abort_signal: &AbortSignal) -> bool {
    abort_signal.aborted_ctrlc()
}

// --- Full RAM purge ---

/// Records a BLOCKED return from `%dev%` on `task_id` in the global RAM-only
/// counter and returns the new count.
pub fn record_blocked(task_id: &str) -> u32 {
    match BLOCKED_COUNTER.lock() {
        Ok(mut c) => c.record_blocked(task_id),
        Err(_) => 0,
    }
}

/// Current BLOCKED count for `task_id` (0 if it was never blocked).
pub fn blocked_count(task_id: &str) -> u32 {
    match BLOCKED_COUNTER.lock() {
        Ok(c) => c.count(task_id),
        Err(_) => 0,
    }
}

/// Resets the BLOCKED counter of `task_id` (task DONE).
pub fn reset_blocked(task_id: &str) {
    if let Ok(mut c) = BLOCKED_COUNTER.lock() {
        c.reset(task_id);
    }
}

/// Full purge of the harness RAM: destroys the history of the current pilot
/// session and its persisted session files, drains the pending message queue
/// and resets the BLOCKED counter. The resume then relies only on the
/// Blackboard files on disk.
///
/// Called on every phase transition and on `:reload`.
pub fn purge_ram(config: &AppContext) -> Result<()> {
    // 1. Destroy the pilot session (RAM only in DEV mode).
    config.conversation.write().exit_session()?;
    // 1b. Also destroy the persistent session of the current phase
    // (`<phase>.yaml` file), so that coming back to the phase later starts a
    // fresh session (memory is lost on phase change). Phase without a session
    // (end of pipeline): nothing to delete.
    if let Ok(dir) = crate::harness::project_harness_dir()
        && let Ok(phase) = current_phase(&dir)
        && let Some(name) = crate::harness::pilot_session::phase_session_name(phase)
    {
        let _ = crate::harness::pilot_session::delete_pilot_session(&dir, name);
        // Also destroy the persistent sub-agent sessions of the phase
        // (`<phase>/` subdirectory).
        let _ = crate::harness::pilot_session::delete_subagent_sessions_for_phase(&dir, name);
    }
    dev_state_mut(&mut config.conversation.write()).pilot_session = None;
    dev_state_mut(&mut config.conversation.write())
        .subagent_sessions
        .clear();
    // 2. Queue of messages typed during an execution.
    let _ = drain_pending_messages();
    // 3. BLOCKED counter (RAM only).
    if let Ok(mut c) = BLOCKED_COUNTER.lock() {
        c.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Phase, blocked_count, caller_pilot, drain_pending_messages, enqueue_pending_message,
        format_pending_for_pilot, is_aborted, pending_count, purge_ram, record_blocked,
        route_target_pilot, set_caller_pilot, trigger_global_abort,
    };
    use crate::chat::AppContext;
    use crate::harness::dev_state::{dev_state, dev_state_mut};

    #[test]
    fn route_target_pilot_maps_each_phase() {
        assert_eq!(route_target_pilot(Phase::Phase1Spec), "%specifier%");
        assert_eq!(route_target_pilot(Phase::Phase2Audit), "%auditor%");
        assert_eq!(route_target_pilot(Phase::Phase3Plan), "%planner%");
        assert_eq!(route_target_pilot(Phase::Phase4Exec), "%lead%");
        assert_eq!(route_target_pilot(Phase::Phase5Review), "%reviewer%");
    }

    #[test]
    fn end_of_pipeline_routes_to_specs_phase1() {
        // Phase 5 APPROVED -> back to :specs (Phase 1).
        assert_eq!(route_target_pilot(Phase::EndOfPipeline), "%specifier%");
    }

    #[test]
    fn pending_queue_enqueue_drain_order() {
        let before = pending_count();
        enqueue_pending_message("first");
        enqueue_pending_message("second");
        assert_eq!(pending_count(), before + 2);
        let drained = drain_pending_messages();
        assert_eq!(drained, vec!["first".to_string(), "second".to_string()]);
        assert_eq!(pending_count(), before);
    }

    #[test]
    fn format_pending_for_pilot_marks_user_messages() {
        let out = format_pending_for_pilot(&["hello".to_string(), "world".to_string()]);
        assert!(out.contains("User message"));
        assert!(out.contains("hello"));
        assert!(out.contains("world"));
    }

    #[test]
    fn purge_ram_clears_pending_queue_and_blocked_counter() {
        // The purge drains the pending queue and clears the BLOCKED counter.
        enqueue_pending_message("pending");
        record_blocked("T-1");
        assert!(pending_count() > 0);
        assert!(blocked_count("T-1") > 0);

        let config: crate::chat::AppContext = AppContext::default();
        purge_ram(&config).unwrap();

        assert_eq!(pending_count(), 0);
        assert_eq!(blocked_count("T-1"), 0);
        assert!(config.conversation.read().session.is_none());
        // The purge also resets `pilot_session` to None.
        assert!(
            dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
    }

    #[test]
    fn purge_ram_deletes_pilot_session_file_of_current_phase() {
        // purge_ram deletes `<harness>/pilot_sessions/<phase>.yaml` of the current
        // phase (here Phase 1 -> specs.yaml).
        let root = std::env::temp_dir().join(format!(
            "penpen-purge-pilot-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        // The project name is derived from the cwd: create a project directory
        // `bb` under the harness root, entered below so that
        // `project_harness_dir()` points to it.
        let dir = root.join("bb");
        crate::harness::init_blackboard(&dir, "main").unwrap();
        let session = crate::chat::session::Session::default();
        crate::harness::pilot_session::save_pilot_session(&dir, "specs", &session).unwrap();
        assert!(dir.join("pilot_sessions").join("specs.yaml").exists());
        // Subdirectory of the phase's sub-agent sessions.
        crate::harness::pilot_session::save_subagent_session(&dir, "specs", "explorer", &session)
            .unwrap();
        assert!(
            dir.join("pilot_sessions")
                .join("specs")
                .join("explorer.yaml")
                .exists()
        );

        let prev = std::env::var("PENPEN_HARNESS_DIR").ok();
        unsafe { std::env::set_var("PENPEN_HARNESS_DIR", &root) };
        let config: crate::chat::AppContext = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot_session =
            Some(crate::chat::session::Session::default());
        dev_state_mut(&mut config.conversation.write())
            .subagent_sessions
            .insert(
                "explorer".to_string(),
                crate::chat::session::Session::default(),
            );
        // The project name is derived from the cwd: move into a subdirectory of
        // the harness root so that `project_harness_dir()` points to `dir`.
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let result = purge_ram(&config);
        std::env::set_current_dir(cwd).unwrap();
        result.unwrap();
        match prev {
            Some(v) => unsafe { std::env::set_var("PENPEN_HARNESS_DIR", v) },
            None => unsafe { std::env::remove_var("PENPEN_HARNESS_DIR") },
        }

        assert!(!dir.join("pilot_sessions").join("specs.yaml").exists());
        assert!(
            !dir.join("pilot_sessions").join("specs").exists(),
            "sub-agent <phase>/ subdirectory removed"
        );
        assert!(
            dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
        assert!(
            dev_state(&config.conversation.read())
                .subagent_sessions
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn caller_pilot_set_and_cleared() {
        set_caller_pilot(Some("%lead%".to_string()));
        assert_eq!(caller_pilot(), Some("%lead%".to_string()));
        set_caller_pilot(None);
        assert_eq!(caller_pilot(), None);
    }

    #[test]
    fn global_abort_sets_ctrlc_flag() {
        let signal = crate::utils::create_abort_signal();
        assert!(!is_aborted(&signal));
        assert!(trigger_global_abort(&signal));
        assert!(is_aborted(&signal));
        // A second trigger changes nothing (already set).
        assert!(!trigger_global_abort(&signal));
    }
}

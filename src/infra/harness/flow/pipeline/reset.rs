use super::queue::reset_deferred_work;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::Result;
use std::path::Path;

pub(super) fn resume_files_unchanged(dir: &Path, phase_name: &str, pilot: &str) -> Result<bool> {
    let current = crate::infra::harness::board::state::current_pilot_checksums(dir, phase_name);
    let mut state = crate::infra::harness::board::state::load_state(dir)?;
    if let Some(last) = state.last_pilot_checksums.as_ref() {
        let same = current.iter().all(|(k, v)| last.get(k) == Some(v))
            && last.keys().all(|k| current.contains_key(k));
        if same && !current.is_empty() {
            say!(
                Next,
                "phase resumed, files unchanged — staying on pilot {pilot}."
            );
            return Ok(true);
        }
    }
    state.last_pilot_checksums = Some(current);
    let _ = crate::infra::harness::board::state::save_state(dir, &state);
    Ok(false)
}

/// Forgets everything but the blackboard, from which the work then resumes. Called on
/// feature reset or full phase reset.
pub(super) fn purge_ram(config: &AppContext) -> Result<()> {
    config.conversation.write().exit_session()?;
    if let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::infra::harness::board::state::current_phase(&dir)
        && let Some(name) = crate::infra::harness::board::state::phase_session_name(phase)
    {
        let _ = crate::infra::harness::runtime::pilot_session::delete_pilot_session(&dir, name);
        let _ = crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
            &dir, name,
        );
    }
    crate::infra::harness::runtime::dev_state::dev_state_mut(&mut config.conversation.write())
        .pilot_session = None;
    crate::infra::harness::runtime::dev_state::dev_state_mut(&mut config.conversation.write())
        .subagent_sessions
        .clear();
    crate::infra::harness::board::attempts::forget_all();
    crate::infra::harness::agents::tester_turn::forget_waiting();
    crate::infra::harness::runtime::routing::set_specs_finished(false);
    Ok(())
}

/// Applies a pending feature close signaled by the build lane so the design lane and REPL
/// status bar reset immediately (pilot, sessions, usage) instead of waiting for the next message.
pub fn sync_new_feature(config: &AppContext) -> Result<bool> {
    if !crate::infra::harness::runtime::build::new_feature_pending() {
        return Ok(false);
    }
    reset_deferred_work();
    purge_ram(config)?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    crate::infra::harness::runtime::pilot::start_afresh(config)?;
    crate::infra::harness::runtime::build::clear_new_feature();
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_specifier");
    Ok(true)
}

/// The locks already say Phase 1: hands over to `_specifier`, without asking anything —
/// the user's next message goes straight to `_specifier`.
pub(super) fn back_to_specs(config: &AppContext, dir: &Path) -> Result<()> {
    // The next review must not resume this one.
    let _ = crate::infra::harness::runtime::pilot_session::delete_pilot_session(dir, "review");
    let _ = crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
        dir, "review",
    );
    crate::infra::harness::flow::phases::apply_phase_command("specs")?;
    purge_ram(config)?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    let start = crate::infra::harness::flow::phases::start_phase_pilot("specs")?;
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, start.pilot);
    Ok(())
}

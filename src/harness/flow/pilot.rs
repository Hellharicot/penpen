//! Which agent of CODE mode is in charge, and what entering its turn changes.
use crate::chat::AppContext;
use crate::harness::flow::dev_state::dev_state_mut;

pub fn set_dev_pilot(config: &AppContext, pilot: &str) {
    select_dev_pilot(config, pilot);
    load_pilot_agent_override(config, pilot);
}

/// Restores the pilot identity and UI context without reloading its API parameters.
pub(crate) fn restore_dev_pilot(config: &AppContext, pilot: &str) {
    select_dev_pilot(config, pilot);
}

fn select_dev_pilot(config: &AppContext, pilot: &str) {
    dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
    if crate::harness::lane::current() == crate::harness::lane::Lane::Build {
        crate::harness::flow::lanes::set_build_in_review(matches!(pilot, "_reviewer" | "_tester"));
    }
    if let Some(phase) = crate::harness::board::state::pilot_phase(pilot) {
        crate::harness::logs::activity::set_phase(phase);
    }
}

/// The API parameters of `code.agents.<role>`, or none. Prompts and tools stay built in.
pub fn load_pilot_agent_override(config: &AppContext, pilot: &str) {
    let role = pilot.strip_prefix('_').unwrap_or(pilot);
    let agent = config.settings.harness.read().agents.get(role).cloned();
    let mut cfg = config.conversation.write();
    let state = dev_state_mut(&mut cfg);
    state.pilot_model = agent.as_ref().and_then(|v| v.model.clone());
    state.pilot_reasoning = agent.as_ref().and_then(|v| v.reasoning.clone());
    state.pilot_temperature = agent.as_ref().and_then(|v| v.temperature);
    state.pilot_top_p = agent.as_ref().and_then(|v| v.top_p);
}

/// Unlike `exit_agent()`, works on a session with messages: in CODE mode, only the agents
/// of the harness talk.
pub fn clear_role_for_dev(config: &AppContext) {
    let mut cfg = config.conversation.write();
    if let Some(session) = cfg.session.as_mut() {
        session.clear_role();
    }
}

/// So that agents are shown live, even with `stream: false` in the config.
pub(crate) fn force_stream_in_dev(config: &AppContext) {
    let cfg = config.conversation.write();
    if cfg.working_mode.is_dev() {
        cfg.settings.run.write().stream = true;
    }
}

/// For a new blackboard. Not when resuming, or the total would be lost on every `:dev`.
pub(in crate::harness) fn start_afresh(config: &AppContext) {
    force_stream_in_dev(config);
    clear_role_for_dev(config);
    // Last, as the functions above take the same lock.
    let mut conversation = config.conversation.write();
    dev_state_mut(&mut conversation).reset_usage();
    conversation.forget_turn();
}

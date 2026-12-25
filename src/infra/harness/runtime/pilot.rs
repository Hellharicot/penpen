//! Which agent of CODE mode is in charge, and what entering its turn changes.
use crate::infra::chat::AppContext;
use crate::infra::harness::runtime::dev_state::dev_state_mut;
use anyhow::Result;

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
    if crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Build {
        crate::infra::harness::runtime::lanes::set_build_in_review(matches!(
            pilot,
            "_reviewer" | "_tester"
        ));
    }
    if let Some(phase) = crate::infra::harness::board::state::pilot_phase(pilot) {
        crate::infra::harness::logs::activity::set_phase(phase);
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
pub(in crate::infra::harness) fn start_afresh(config: &AppContext) -> Result<()> {
    force_stream_in_dev(config);
    clear_role_for_dev(config);
    // Last, as the functions above take the same lock.
    let usage_dir = crate::infra::harness::workspace::project::project_harness_dir()?;
    let mut conversation = config.conversation.write();
    let state = dev_state_mut(&mut conversation);
    let previous_usage_dir = state.usage_dir.replace(usage_dir);
    if let Err(err) = state.reset_usage() {
        state.usage_dir = previous_usage_dir;
        return Err(err);
    }
    conversation.forget_turn();
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn pilot_api_parameters_follow_code_agents_on_reload() {
        use crate::domain::config::settings::AgentSettings;

        let config = crate::infra::chat::AppContext::default();
        config.settings.harness.write().agents.insert(
            "reviewer".to_string(),
            AgentSettings {
                model: Some("mock:review".to_string()),
                reasoning: Some(serde_json::json!("high")),
                temperature: Some(0.2),
                top_p: Some(0.8),
                ..Default::default()
            },
        );
        crate::infra::harness::runtime::pilot::load_pilot_agent_override(&config, "_reviewer");
        {
            let conversation = config.conversation.read();
            let state = crate::infra::harness::runtime::dev_state::dev_state(&conversation);
            assert_eq!(state.pilot_model.as_deref(), Some("mock:review"));
            assert_eq!(state.pilot_reasoning, Some(serde_json::json!("high")));
            assert_eq!(state.pilot_temperature, Some(0.2));
            assert_eq!(state.pilot_top_p, Some(0.8));
        }

        // A config reload replaces the shared harness settings; the next turn reloads its pilot.
        config
            .settings
            .harness
            .write()
            .agents
            .insert("reviewer".to_string(), AgentSettings::default());
        crate::infra::harness::runtime::pilot::load_pilot_agent_override(&config, "_reviewer");
        let conversation = config.conversation.read();
        let state = crate::infra::harness::runtime::dev_state::dev_state(&conversation);
        assert_eq!(state.pilot_model, None);
        assert_eq!(state.pilot_reasoning, None);
        assert_eq!(state.pilot_temperature, None);
        assert_eq!(state.pilot_top_p, None);
    }

    #[test]
    fn a_new_blackboard_starts_from_zero_without_blocking() {
        let config = crate::infra::chat::AppContext::default();
        {
            let mut conversation = config.conversation.write();
            let usage = crate::domain::conversation::usage::TokenUsage {
                input_tokens: 5,
                ..Default::default()
            };
            *crate::infra::harness::runtime::dev_state::dev_state_mut(&mut conversation)
                .usage
                .lock() = usage.clone();
            conversation.last_turn_usage = Some(usage);
        }
        let (done, is_done) = std::sync::mpsc::channel();
        let shared = config.clone();
        std::thread::spawn(move || {
            crate::infra::harness::runtime::pilot::start_afresh(&shared).unwrap();
            let _ = done.send(());
        });
        let result = is_done.recv_timeout(std::time::Duration::from_secs(5));
        assert!(result.is_ok(), "it waits for a lock that it holds");
        let conversation = config.conversation.read();
        assert_eq!(
            crate::infra::harness::runtime::dev_state::dev_state(&conversation)
                .usage_snapshot()
                .input_tokens,
            0
        );
        assert!(conversation.last_turn_usage.is_none());
    }
}

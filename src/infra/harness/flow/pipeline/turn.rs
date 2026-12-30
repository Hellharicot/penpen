//! One turn of a pilot, and one call of an agent.
use crate::base::icons::NEXT;
use crate::base::{AbortSignal, dimmed_text};
use crate::domain::client::{Message, MessageContent, MessageRole};
use crate::domain::conversation::agents::internal_agent_role;
use crate::domain::ui_port::{say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::{
    compress_after_code_turn, eval_delegate_tool, note_interruption, run_subagent_session_inner,
};
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::seen::Seen;
use crate::infra::harness::board::state::Phase;
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use crate::infra::harness::runtime::pilot_session::{load_pilot_session, save_pilot_session};
use crate::infra::harness::workspace::project::project_harness_dir;

use anyhow::Result;
use crossterm::cursor;
use serde_json::Value;

/// `None` at the end of the pipeline: activating a pilot would reopen its phase, and the
/// closing menu would never be offered.
pub fn pilot_after_phase_sync(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::EndOfPipeline => None,
        other => Some(crate::infra::harness::runtime::routing::route_target_pilot(
            other,
        )),
    }
}

fn pilot_phase_name(pilot: &str) -> &'static str {
    match pilot {
        "PenSpecs" => "specs",
        "PenCheck" => "audit",
        "PenPlan" => "plan",
        "PenBuild" => "build",
        "PenCare" => "review",
        _ => "",
    }
}

fn ensure_pilot_session_loaded(
    config: &AppContext,
    harness_dir: Option<&std::path::Path>,
    role: &str,
    phase_name: &str,
    subject: Option<&lead::Subject>,
) -> Result<()> {
    let is_new_session = dev_state(&config.conversation.read())
        .pilot_session
        .is_none();
    if !is_new_session {
        return Ok(());
    }
    let loaded = harness_dir
        .filter(|_| !phase_name.is_empty())
        .and_then(|dir| match subject {
            Some(subject) if subject.kind == lead::SubjectKind::Review => {
                lead::load_review_session(dir, &subject.id)
            }
            Some(subject) => lead::load_session(dir, &subject.id),
            None => load_pilot_session(dir, phase_name),
        });
    let mut session = loaded.unwrap_or_default();
    session.set_save_session(Some(false));
    if session.messages_mut().is_empty() {
        let system_prompt =
            crate::infra::harness::agents::delegate::build_subagent_system_prompt(role)?;
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text(system_prompt),
        ));
    }
    dev_state_mut(&mut config.conversation.write()).pilot_session = Some(session);
    Ok(())
}

fn prepare_pilot_message(
    harness_dir: Option<&std::path::Path>,
    pilot: &str,
    subject: Option<&lead::Subject>,
    is_resumed: bool,
    message: &str,
) -> Result<(String, usize)> {
    let mut message = message.to_string();
    if let Some(seen) = harness_dir.and_then(|v| Seen::by(v, pilot)) {
        match is_resumed {
            true => {
                if let Some(changes) = seen.take_changes()? {
                    message = format!("{message}\n\n{changes}");
                    say!(Dim, "  with your changes to the documents");
                }
            }
            false => seen.forget(),
        }
    }
    let mut read_events = 0;
    match (harness_dir, subject) {
        (_, Some(subject)) if subject.kind == lead::SubjectKind::Review => {
            if !is_resumed {
                message = format!("{}\n\n## Message\n\n{message}", subject.context.trim_end());
            }
        }
        (Some(dir), Some(subject)) => {
            (message, read_events) = lead::build_message(dir, subject, !is_resumed, &message)?;
        }
        _ => {}
    }
    Ok((message, read_events))
}

fn save_pilot_turn_session(
    config: &AppContext,
    harness_dir: Option<&std::path::Path>,
    phase_name: &str,
    subject: Option<&lead::Subject>,
    read_events: usize,
) {
    let Some(dir) = harness_dir.filter(|_| !phase_name.is_empty()) else {
        return;
    };
    let guard = config.conversation.read();
    let Some(session) = dev_state(&guard).pilot_session.as_ref() else {
        return;
    };
    match subject {
        Some(subject) if subject.kind == lead::SubjectKind::Review => {
            if let Err(err) = lead::save_review_session(dir, &subject.id, session) {
                say!(Warning, "PenCare will forget this turn: {err:#}");
            }
        }
        Some(subject) => {
            if let Err(err) = lead::save_session(dir, &subject.id, session, read_events) {
                say!(Warning, "PenBuild will forget this turn: {err:#}");
            }
        }
        None => {
            let _ = save_pilot_session(dir, phase_name, session);
        }
    }
}

fn finish_pilot_output(config: &AppContext, text: &str) {
    // The design session may have moved to another phase: the prompt shows its pilot. After
    // `finish_backlog` it stays `_planner` until the build takes the plan. The build manages
    // its own pilot (`_lead` / `_reviewer`).
    if crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Design
        && let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::infra::harness::board::state::current_phase(&dir)
        && let Some(pilot) = pilot_after_phase_sync(phase)
    {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, pilot);
    }
    // Streamed text has already been displayed.
    if !text.is_empty() && !config.settings.run.read().stream {
        show!("{text}");
    }
    let (total_in, total_cached, total_out, total_cost) = {
        let cfg = config.conversation.read();
        let u = dev_state(&cfg).usage_snapshot();
        (u.input_tokens, u.cached_tokens, u.output_tokens, u.cost_usd)
    };
    if !crate::domain::ui_port::is_tui()
        && let Ok((col, _)) = cursor::position()
        && col != 0
    {
        show!();
    }
    show!(
        "{}",
        dimmed_text(&format!(
            "(total cumulative usage: in={total_in} cached={total_cached} out={total_out} cost=${total_cost:.6})"
        ))
    );
}

async fn execute_pilot_session_turn(
    config: &AppContext,
    abort_signal: &AbortSignal,
    pilot: &str,
    role: &str,
    prepared: String,
) -> Result<String> {
    let mut session = dev_state_mut(&mut config.conversation.write())
        .pilot_session
        .take()
        .unwrap_or_default();
    session.push_message(Message::new(
        MessageRole::User,
        MessageContent::Text(prepared),
    ));
    let max_rounds_before_nudge = config
        .settings
        .harness
        .read()
        .max_rounds_before_nudge_for(role);
    let mut result = run_subagent_session_inner(
        config,
        role,
        &mut session,
        max_rounds_before_nudge,
        Some(abort_signal.clone()),
    )
    .await;
    if let Ok((text, ..)) = &result {
        if !text.is_empty() {
            session.push_message(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(text.clone()),
            ));
        }
        if compress_after_code_turn(config, role, &mut session, Some(abort_signal.clone())).await {
            result = Err(anyhow::anyhow!("pilot `{pilot}` interrupted (CTRL+C)"));
        }
    }
    if result.is_err() && abort_signal.aborted_ctrlc() {
        note_interruption(session.messages_mut());
    }
    dev_state_mut(&mut config.conversation.write()).pilot_session = Some(session);
    result.map(|(text, ..)| text)
}

/// Returns the reply of the pilot, or `None` if the user interrupted it. `subject` is what
/// `_lead` talks about.
pub(super) async fn run_pilot_turn(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    subject: Option<&lead::Subject>,
    message: &str,
    is_kickoff: bool,
) -> Result<Option<String>> {
    // In CODE mode, only the agents of the harness talk.
    crate::infra::harness::runtime::pilot::clear_role_for_dev(config);
    let role = internal_agent_role(pilot)
        .ok_or_else(|| anyhow::anyhow!("Invalid harness pilot name `{pilot}`"))?;
    crate::infra::harness::runtime::pilot::load_pilot_agent_override(config, pilot);
    say!(Dim, "{NEXT} pilot {pilot}");
    // Even if the cursor is not reported at column 0, the next block must not stick
    // to this line.
    show!();
    let phase_name = pilot_phase_name(pilot);
    let harness_dir = project_harness_dir().ok();
    {
        let mut conversation = config.conversation.write();
        let state = dev_state_mut(&mut conversation);
        state.forget_session_of_other_pilots(pilot);
        if pilot == "PenBuild" {
            // It has one for each task: the one in RAM may be of another.
            state.pilot_session = None;
            // Only a choice made in this turn is followed.
            lead::take_route();
        }
    }
    if let Some(subject) = subject {
        say!(Dim, "  about {}", subject.id);
    }
    ensure_pilot_session_loaded(config, harness_dir.as_deref(), role, phase_name, subject)?;
    let is_resumed = dev_state(&config.conversation.read())
        .pilot_session
        .as_ref()
        .is_some_and(|v| v.messages().len() > 1 || v.has_compressed_messages());
    if is_kickoff && is_resumed {
        // Some APIs refuse a conversation that ends with a reply, so wait for the user.
        say!(
            Next,
            "{pilot} is back with its conversation: type a message to go on."
        );
        return Ok(Some(String::new()));
    }
    crate::infra::harness::logs::activity::log_event(
        &config.settings.harness,
        &crate::infra::harness::logs::activity::HarnessEvent {
            role,
            event: "pilot_start",
            detail: &format!("pilot {pilot} started"),
            ..Default::default()
        },
    );
    let (prepared, read_events) =
        prepare_pilot_message(harness_dir.as_deref(), pilot, subject, is_resumed, message)?;
    let result = execute_pilot_session_turn(config, &abort_signal, pilot, role, prepared).await;
    save_pilot_turn_session(
        config,
        harness_dir.as_deref(),
        phase_name,
        subject,
        read_events,
    );
    if result.is_err() && abort_signal.aborted_ctrlc() {
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            &crate::infra::harness::logs::activity::HarnessEvent {
                role,
                event: "interrupted",
                detail: "CTRL+C",
                ..Default::default()
            },
        );
        crate::domain::ui_port::start_line();
        return Ok(None);
    }
    crate::infra::harness::logs::activity::log_event(
        &config.settings.harness,
        &crate::infra::harness::logs::activity::HarnessEvent {
            role,
            event: "pilot_end",
            detail: &format!("pilot {pilot} ended"),
            ..Default::default()
        },
    );
    let text = result?;
    finish_pilot_output(config, &text);
    Ok(Some(text))
}

pub(super) async fn ask_agent(
    config: &AppContext,
    tool: &str,
    args: &Value,
    abort_signal: &AbortSignal,
) -> Result<String> {
    let output = eval_delegate_tool(config, tool, args, Some(abort_signal.clone())).await?;
    crate::domain::ui_port::start_line();
    let reply = output.as_ref().and_then(|v| v["response"].as_str());
    Ok(reply.unwrap_or_default().to_string())
}

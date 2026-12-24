use super::prompts::plan_kickoff_message;
use super::turn::run_pilot_turn;
use crate::base::AbortSignal;
use crate::domain::config::settings::AuditMode;
use crate::domain::ui_port::{edit_text, say};
use crate::infra::chat::AppContext;
use crate::infra::harness::board::state::{Phase, Verdict};
use crate::infra::harness::flow::gate::{Answer, ask_gate};
use crate::infra::harness::runtime::pilot_session::load_pilot_session;
use crate::infra::harness::runtime::routing::is_aborted;
use anyhow::Result;
use std::path::Path;
use tokio::task::spawn_blocking;

pub(super) async fn await_plan_audit_gate(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
) -> bool {
    use crate::infra::harness::board::state::{Gate, audit_state};
    use crate::infra::harness::runtime::plan::step;

    let gate_passed = audit_state(dir)
        .ok()
        .and_then(|a| a.gate)
        .is_some_and(Gate::is_passed);
    if gate_passed {
        return true;
    }
    let verdict = audit_state(dir)
        .ok()
        .and_then(|a| a.verdict)
        .unwrap_or(Verdict::Pending);
    let question = match verdict {
        Verdict::Go => {
            format!("Audit verdict ({increment_id}): GO. Approve it and move to Phase 3 (Plan)?")
        }
        _ => {
            format!("Audit verdict ({increment_id}): BLOCKED. Move to Phase 3 (Plan) anyway?")
        }
    };
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async(&question).await else {
        step("stopped — `:resume plan` goes on");
        return false;
    };
    match ask_gate(&config.settings, dir, Phase::Phase2Audit, &question).await {
        Ok(Answer::GoOn | Answer::SkipAudit) => {
            if let Err(err) = crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "APPROVED")],
            ) {
                step(&format!("failed: {err:#}"));
                return false;
            }
            let _ = crate::infra::harness::runtime::routing::purge_phase_ram(config, "audit");
            if let Err(err) = crate::infra::harness::flow::phases::prepare_plan_phase(dir, "plan") {
                step(&format!("failed: {err:#}"));
                return false;
            }
            true
        }
        Ok(Answer::NotYet) => {
            if is_aborted(abort_signal) {
                step("stopped — `:resume plan` goes on");
            } else {
                step("audit paused — `:resume plan` or `:plan skip-audit` to go on");
            }
            false
        }
        Err(err) => {
            step(&format!(
                "audit gate failed: {err:#} — `:resume plan` tries again"
            ));
            false
        }
    }
}

pub(super) async fn run_plan_audit(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
    fresh: bool,
) -> bool {
    use crate::infra::harness::board::state::audit_state;
    use crate::infra::harness::runtime::plan::step;

    if audit_state(dir)
        .ok()
        .and_then(|a| a.verdict)
        .is_some_and(|v| v != Verdict::Pending)
    {
        return true;
    }
    step(&format!("{increment_id}: auditing specs (_auditor)"));
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_auditor");
    let has_session = !fresh && load_pilot_session(dir, "audit").is_some();
    let mut message = match has_session {
        true => "Continue the audit from where you were.".to_string(),
        false => crate::infra::harness::flow::phases::phase_kickoff("audit").to_string(),
    };
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_auditor");
        let reply = run_pilot_turn(
            config,
            abort_signal.clone(),
            "_auditor",
            None,
            &message,
            false,
        )
        .await;
        crate::infra::harness::workspace::setup::record_repo_state();
        let reply = match reply {
            Ok(Some(text)) => text,
            Ok(None) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(_) if is_aborted(abort_signal) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(err) => {
                step(&format!(
                    "audit failed: {err:#} — `:resume plan` tries again"
                ));
                return false;
            }
        };
        if audit_state(dir)
            .ok()
            .and_then(|a| a.verdict)
            .is_some_and(|v| v != Verdict::Pending)
        {
            return true;
        }
        let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("_auditor asks").await
        else {
            step("stopped — `:resume plan` goes on");
            return false;
        };
        let question = format!(
            "_auditor asks ({increment_id}):\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, ""))
            .await
            .ok()
            .flatten();
        if is_aborted(abort_signal) {
            step("stopped — `:resume plan` goes on");
            return false;
        }
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            step("audit waits — `:resume plan` goes on");
            return false;
        };
        message = answer;
    }
}

pub(super) async fn run_plan_planner(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
    fresh: bool,
) -> bool {
    use crate::infra::harness::board::state::{Status, simple_state};
    use crate::infra::harness::runtime::plan::step;

    step(&format!("{increment_id}: planning deliverables (_planner)"));
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_planner");
    let has_session = !fresh && load_pilot_session(dir, "plan").is_some();
    let mut message = plan_kickoff_message(dir, has_session);
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_planner");
        let reply = run_pilot_turn(
            config,
            abort_signal.clone(),
            "_planner",
            None,
            &message,
            false,
        )
        .await;
        crate::infra::harness::workspace::setup::record_repo_state();
        let reply = match reply {
            Ok(Some(text)) => text,
            Ok(None) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(_) if is_aborted(abort_signal) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(err) => {
                step(&format!(
                    "plan failed: {err:#} — `:resume plan` tries again"
                ));
                return false;
            }
        };
        if simple_state(dir, "backlog.yaml")
            .ok()
            .and_then(|s| s.status)
            == Some(Status::Approved)
        {
            return true;
        }
        let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("_planner asks").await
        else {
            step("stopped — `:resume plan` goes on");
            return false;
        };
        let question = format!(
            "_planner asks ({increment_id}):\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, ""))
            .await
            .ok()
            .flatten();
        if is_aborted(abort_signal) {
            step("stopped — `:resume plan` goes on");
            return false;
        }
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            step("plan waits — `:resume plan` goes on");
            return false;
        };
        message = answer;
    }
}

/// The phase of a fresh increment, including the audit choice made in the Design menu.
pub(super) fn fresh_start_phase(
    config: &AppContext,
    dir: &Path,
    answer: Answer,
) -> Result<&'static str> {
    match answer {
        Answer::SkipAudit => {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped.");
            Ok("plan")
        }
        _ if config.settings.harness.read().audit == AuditMode::Never => {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped (`code.audit: never`).");
            Ok("plan")
        }
        _ => Ok("audit"),
    }
}

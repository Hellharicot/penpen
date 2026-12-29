use super::stream::{SubagentPilotGuard, resolve_subagent_model, wait_optional_abort};
use super::waits::log_waits;
use crate::base::AbortSignal;
use crate::base::request_wait::watch_waits;
use crate::domain::client::Model;
use crate::domain::session::state::Session;
use crate::infra::chat::{AppContext, compress_code_session};
use crate::infra::harness::runtime::routing::is_aborted;
use anyhow::{Result, bail};

pub(super) async fn maybe_compress_code_session(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    model: &Model,
    in_tool_loop: bool,
    abort_signal: Option<AbortSignal>,
) -> Result<()> {
    if abort_signal.as_ref().is_some_and(is_aborted) {
        bail!("Sub-agent `_{role}_` interrupted (CTRL+C)");
    }
    let attempted_model = config
        .settings
        .sessions
        .read()
        .compress_model
        .clone()
        .unwrap_or_else(|| model.id());
    let log_call = |call: &crate::infra::chat::CompressCallStats| {
        let detail = call.detail();
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            &crate::infra::harness::logs::activity::HarnessEvent {
                role,
                event: "llm_round",
                detail: &detail,
                model: &call.model,
                input_tokens: call.input_tokens,
                cached_tokens: call.cached_tokens,
                output_tokens: call.output_tokens,
                cost_usd: call.cost_usd,
                ..Default::default()
            },
        );
    };
    let is_design =
        crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Design;
    let outcome = tokio::select! {
        biased;
        _ = wait_optional_abort(&abort_signal) => {
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
        }
        _ = tokio::signal::ctrl_c(), if is_design => {
            if let Some(ref signal) = abort_signal {
                signal.set_ctrlc();
            }
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
        }
        ret = watch_waits(
            log_waits(config, role, attempted_model.clone()),
            compress_code_session(config, role, session, model, in_tool_loop, Some(&log_call)),
        ) => ret,
    };
    match outcome {
        Ok(Some(report)) => {
            let detail = report.format_detail();
            crate::infra::harness::logs::activity::log_event(
                &config.settings.harness,
                &crate::infra::harness::logs::activity::HarnessEvent {
                    role,
                    event: if report.applied {
                        "compress"
                    } else {
                        "compress_skipped"
                    },
                    detail: &detail,
                    model: &report.model,
                    ..Default::default()
                },
            );
        }
        Ok(None) => {}
        Err(err) => {
            let detail = format!("compression failed: {err:#}");
            crate::infra::harness::logs::activity::log_event(
                &config.settings.harness,
                &crate::infra::harness::logs::activity::HarnessEvent {
                    role,
                    event: "compress_error",
                    detail: &detail,
                    model: &attempted_model,
                    ..Default::default()
                },
            );
            log::warn!("Failed to compress _{role}_ session: {err:#}");
        }
    }
    Ok(())
}

/// Compresses at the end of a CODE turn; returns `true` when aborted by CTRL+C.
pub(crate) async fn compress_after_code_turn(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    abort_signal: Option<AbortSignal>,
) -> bool {
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    let Ok(model) = resolve_subagent_model(config) else {
        return false;
    };
    maybe_compress_code_session(config, role, session, &model, false, abort_signal)
        .await
        .is_err()
}

use super::stream::{SubagentPilotGuard, resolve_subagent_model, wait_optional_abort};
use crate::base::AbortSignal;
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
        ret = compress_code_session(config, role, session, model, in_tool_loop) => ret,
    };
    match outcome {
        Ok(Some((before, after))) => {
            let threshold = config.settings.compression_for_code_agent(role).threshold;
            let delta = after as isize - before as isize;
            crate::infra::harness::logs::activity::log_event(
                &config.settings.harness,
                &crate::infra::harness::logs::activity::HarnessEvent {
                    role,
                    event: "compress",
                    detail: &format!(
                        "compressed session from {before} to {after} tokens ({delta:+} tokens, threshold {threshold})"
                    ),
                    model: &model.id(),
                    ..Default::default()
                },
            );
        }
        Ok(None) => {}
        Err(err) => {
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

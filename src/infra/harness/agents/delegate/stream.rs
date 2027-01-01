use super::waits::log_waits;
use crate::base::request_wait::watch_waits;
use crate::base::{AbortSignal, wait_abort_signal};
use crate::domain::client::{
    ChatCompletionsData, Client, Model, StreamInterruptedError, StreamSink,
};
use crate::infra::chat::{AppContext, sse_handler};
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use crate::infra::harness::runtime::routing::is_aborted;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use tokio::sync::mpsc::unbounded_channel;

const LLM_MAX_ATTEMPTS: u32 = 3;
const LLM_RETRY_BACKOFF_MS: [u64; 2] = [500, 1000];

/// Network errors, timeouts, mid-stream interruptions and HTTP 5xx.
pub(super) fn is_transient_llm_error(err: &anyhow::Error) -> bool {
    let mut saw_5xx = false;
    for cause in err.chain() {
        if cause.downcast_ref::<StreamInterruptedError>().is_some() {
            return true; // provider aborted mid-stream
        }
        if let Some(req_err) = cause.downcast_ref::<reqwest::Error>()
            && (req_err.is_timeout() || req_err.is_connect())
        {
            return true; // network / timeout
        }
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
            && is_transient_io_error(io_err.kind())
        {
            return true; // connection reset / dropped mid-body
        }
        let msg = cause.to_string();
        match classify_http_status(&msg) {
            Some(false) => return false, // 4xx: never retry
            Some(true) => saw_5xx = true,
            None => {}
        }
    }
    saw_5xx
}

fn is_transient_io_error(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::TimedOut
    )
}

/// Returns `Some(true)` if a 5xx status was found, `Some(false)` on 4xx, or `None`.
fn classify_http_status(msg: &str) -> Option<bool> {
    static STATUS_RE: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"status: (\d{3})").unwrap());
    let mut saw_5xx = false;
    for cap in STATUS_RE.captures_iter(msg) {
        let Some(code) = cap
            .ok()
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u16>().ok())
        else {
            continue;
        };
        if (400..500).contains(&code) {
            return Some(false);
        }
        if (500..600).contains(&code) {
            saw_5xx = true;
        }
    }
    saw_5xx.then_some(true)
}

async fn subagent_stream_once(
    client: &dyn Client,
    config: &AppContext,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::domain::client::ChatCompletionsOutput> {
    let (tx, rx) = unbounded_channel();
    let signal = abort_signal.unwrap_or_else(crate::base::create_abort_signal);
    let mut handler = sse_handler(tx, signal.clone());
    let (send_ret, render_ret) = tokio::join!(
        async {
            tokio::select! {
                ret = client.chat_completions_streaming(&mut handler, data) => {
                    handler.done();
                    ret
                }
                _ = wait_abort_signal(&signal) => {
                    handler.done();
                    Ok(())
                }
            }
        },
        // Not shown in the build, whose UI says so.
        config.render_stream(rx, signal.clone()),
    );
    if handler.abort().aborted() {
        bail!("Sub-agent interrupted (CTRL+C)");
    }
    render_ret?;
    send_ret.context("Sub-agent chat-completions streaming call failed")?;
    Ok(handler.into_output())
}

pub(super) async fn wait_optional_abort(abort_signal: &Option<AbortSignal>) {
    match abort_signal {
        Some(signal) => wait_abort_signal(signal).await,
        None => std::future::pending().await,
    }
}

/// Streams when the global `stream` flag is on. Transient errors are retried here, and 429s
/// by the client, which knows when to.
pub(super) async fn subagent_chat_completions(
    client: &dyn Client,
    config: &AppContext,
    role: &str,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::domain::client::ChatCompletionsOutput> {
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        let watcher = log_waits(config, role, client.model().id());
        let result = if !data.stream {
            tokio::select! {
                biased;
                _ = wait_optional_abort(&abort_signal) => {
                    bail!("Sub-agent interrupted (CTRL+C)");
                }
                res = watch_waits(watcher, client.chat_completions(data.clone())) => {
                    res.context("Failed to call chat-completions api")
                        .context("Sub-agent chat-completions call failed")
                }
            }
        } else {
            let once = subagent_stream_once(client, config, data.clone(), abort_signal.clone());
            watch_waits(watcher, once).await
        };
        match result {
            Ok(output) => return Ok(output),
            Err(e) => {
                if abort_signal.as_ref().is_some_and(is_aborted) {
                    return Err(e);
                }
                if attempt < LLM_MAX_ATTEMPTS && is_transient_llm_error(&e) {
                    let backoff = LLM_RETRY_BACKOFF_MS[(attempt - 1) as usize];
                    crate::infra::harness::logs::activity::log_event(
                        &config.settings.harness,
                        &crate::infra::harness::logs::activity::HarnessEvent {
                            role,
                            event: "llm_retry",
                            detail: &format!(
                                "attempt {attempt}/{LLM_MAX_ATTEMPTS} — transient error: {e:#} — retrying in {backoff}ms"
                            ),
                            model: &client.model().id(),
                            ..Default::default()
                        },
                    );
                    tokio::select! {
                        biased;
                        _ = wait_optional_abort(&abort_signal) => {
                            bail!("Sub-agent interrupted (CTRL+C)");
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(backoff)) => {}
                    }
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// The pilot identity and API parameters to restore after a nested agent turn.
struct SavedPilot {
    pilot: Option<String>,
    model: Option<String>,
    reasoning: Option<Value>,
    temperature: Option<f64>,
    top_p: Option<f64>,
}

impl SavedPilot {
    fn capture(config: &AppContext) -> Self {
        let cfg = config.conversation.read();
        let state = dev_state(&cfg);
        Self {
            pilot: state.pilot.clone(),
            model: state.pilot_model.clone(),
            reasoning: state.pilot_reasoning.clone(),
            temperature: state.pilot_temperature,
            top_p: state.pilot_top_p,
        }
    }

    fn restore(&self, config: &AppContext) {
        let Some(pilot) = self.pilot.as_deref() else {
            dev_state_mut(&mut config.conversation.write()).clear_pilot();
            return;
        };
        crate::infra::harness::runtime::pilot::restore_dev_pilot(config, pilot);
        let mut cfg = config.conversation.write();
        let state = dev_state_mut(&mut cfg);
        state.pilot_model = self.model.clone();
        state.pilot_reasoning = self.reasoning.clone();
        state.pilot_temperature = self.temperature;
        state.pilot_top_p = self.top_p;
    }
}

/// Makes the sub-agent the active pilot, and restores the previous one on drop, so also
/// when `?` leaves the async function early.
pub(super) struct SubagentPilotGuard {
    config: AppContext,
    saved_pilot: SavedPilot,
}

impl SubagentPilotGuard {
    pub(super) fn new(config: &AppContext, role: &str) -> Self {
        let saved_pilot = SavedPilot::capture(config);
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, role);
        Self {
            config: config.clone(),
            saved_pilot,
        }
    }
}

impl Drop for SubagentPilotGuard {
    fn drop(&mut self) {
        self.saved_pilot.restore(&self.config);
    }
}

/// The active pilot's model from the provider settings, with its optional reasoning override.
pub(super) fn resolve_subagent_model(config: &AppContext) -> Result<Model> {
    let (model_id, pilot_reasoning) = {
        let cfg = config.conversation.read();
        let state = dev_state(&cfg);
        (
            state
                .pilot_model
                .clone()
                .unwrap_or_else(|| cfg.code_model_id().to_string()),
            state.pilot_reasoning.clone(),
        )
    };
    let mut model = config
        .retrieve_model(&model_id)
        .context("Unable to resolve dev model for sub-agent")?;
    if let Some(reasoning) = pilot_reasoning {
        model.data_mut().reasoning = Some(reasoning);
    }
    Ok(model)
}

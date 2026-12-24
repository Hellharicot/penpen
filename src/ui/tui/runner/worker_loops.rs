use super::super::bridge::{self, TuiHandle};
use super::super::event::{ChatTabId, CircuitId};
use super::types::{CodeWork, TabRegistry, TabWork, UserAction, quit_action_for_flow};
use crate::base::AbortSignal;
use crate::domain::tui_host::{TuiContext, TuiFlow, TuiHarness};
use crate::domain::ui_port::{render_error, say, show};
use crate::ui::mascot;

use parking_lot::RwLock;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

async fn run_code_enter_dev(
    config: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    registry: &Arc<RwLock<TabRegistry>>,
    handle: &TuiHandle,
    harness: &Arc<dyn TuiHarness>,
    from_chat_tab: ChatTabId,
) {
    match config.enter_dev_mode().await {
        Ok(()) if config.is_dev() => {
            registry.write().is_dev = true;
            handle.clear(CircuitId::Design);
            handle.select_circuit(CircuitId::Design);
            config.set_dev_pilot("_specifier");
            let plan_resumed = config.resume_plan_if_needed().unwrap_or_else(|err| {
                render_error(err);
                false
            });
            if let Err(err) = config.resume_build_if_needed() {
                render_error(err);
            }
            if !plan_resumed && !harness.build_is_running() {
                let kickoff = harness.phase_kickoff("specs");
                if let Err(err) = config
                    .start_pilot_session(worker_abort.clone(), "_specifier", kickoff.to_string())
                    .await
                {
                    render_error(err);
                }
            }
        }
        Ok(()) => {}
        Err(err) => {
            bridge::with_chat_tab(from_chat_tab, || {
                render_error(err);
                show!();
            });
        }
    }
}

async fn run_code_submit(
    config: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    worker_busy: &Arc<AtomicBool>,
    handle: &TuiHandle,
    action_tx: &UnboundedSender<UserAction>,
    line: &str,
) {
    worker_abort.reset();
    mascot::set_mood(mascot::Eye::Open);
    if config.is_dev() {
        let _ = config.sync_new_feature();
    }
    worker_busy.store(true, Ordering::SeqCst);
    handle.set_busy(CircuitId::Design, true);
    let flow = match config
        .run_repl_command_flow(worker_abort.clone(), line)
        .await
    {
        Ok(flow) => Some(flow),
        Err(err) => {
            if worker_abort.aborted_ctrlc() && err.to_string().to_lowercase().starts_with("aborted")
            {
                say!(Dim, "Interrupted.");
            } else {
                render_error(err);
                show!();
            }
            None
        }
    };
    worker_busy.store(false, Ordering::SeqCst);
    handle.set_busy(CircuitId::Design, false);
    if let Some(flow) = flow
        && let Some(action) = quit_action_for_flow(flow)
    {
        // The coordinator owns shutdown; a quit-requesting worker
        // remains alive until the committed transaction stops it.
        let _ = action_tx.send(action);
    }
}

pub(super) async fn run_tab_worker_loop(
    mut rx: UnboundedReceiver<TabWork>,
    id: ChatTabId,
    worker_cfg: Arc<dyn TuiContext>,
    worker_abort: AbortSignal,
    worker_busy: Arc<AtomicBool>,
    handle: TuiHandle,
    action_tx: UnboundedSender<UserAction>,
) {
    while let Some(work) = rx.recv().await {
        run_tab_work(
            work,
            id,
            &worker_cfg,
            &worker_abort,
            &worker_busy,
            &handle,
            &action_tx,
        )
        .await;
    }
}

async fn run_tab_work(
    work: TabWork,
    id: ChatTabId,
    worker_cfg: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    worker_busy: &Arc<AtomicBool>,
    handle: &TuiHandle,
    action_tx: &UnboundedSender<UserAction>,
) {
    match work {
        TabWork::OpenFiles => {
            worker_abort.reset();
            if let Err(err) = worker_cfg.manage_attachments(worker_abort.clone()).await {
                render_error(err);
            }
        }
        TabWork::Submit(line) => {
            worker_abort.reset();
            mascot::set_mood(mascot::Eye::Open);
            worker_busy.store(true, Ordering::SeqCst);
            handle.set_busy(CircuitId::Chat(id), true);
            let result = worker_cfg
                .run_repl_command_flow(worker_abort.clone(), &line)
                .await;
            let flow = match result {
                Ok(flow) => Some(flow),
                Err(err) => {
                    if worker_abort.aborted_ctrlc()
                        && err.to_string().to_lowercase().starts_with("aborted")
                    {
                        say!(Dim, "Interrupted.");
                    } else {
                        render_error(err);
                        show!();
                    }
                    None
                }
            };
            worker_busy.store(false, Ordering::SeqCst);
            handle.set_busy(CircuitId::Chat(id), false);
            if let Some(flow) = flow {
                send_quit_action(action_tx, flow);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Passes the CODE worker handles explicitly without allocating a wrapper struct per task"
)]
pub(super) async fn run_code_worker_loop(
    mut rx: UnboundedReceiver<CodeWork>,
    config: Arc<dyn TuiContext>,
    worker_abort: AbortSignal,
    worker_busy: Arc<AtomicBool>,
    registry: Arc<RwLock<TabRegistry>>,
    handle: TuiHandle,
    action_tx: UnboundedSender<UserAction>,
    harness: Arc<dyn TuiHarness>,
) {
    while let Some(work) = rx.recv().await {
        run_code_work(
            work,
            &config,
            &worker_abort,
            &worker_busy,
            &registry,
            &handle,
            &action_tx,
            &harness,
        )
        .await;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Passes the CODE worker handles explicitly without allocating a wrapper struct per task"
)]
async fn run_code_work(
    work: CodeWork,
    config: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    worker_busy: &Arc<AtomicBool>,
    registry: &Arc<RwLock<TabRegistry>>,
    handle: &TuiHandle,
    action_tx: &UnboundedSender<UserAction>,
    harness: &Arc<dyn TuiHarness>,
) {
    match work {
        CodeWork::OpenFiles => {
            worker_abort.reset();
            if let Err(err) = config.manage_attachments(worker_abort.clone()).await {
                render_error(err);
            }
        }
        CodeWork::EnterDev { from_chat_tab } => {
            worker_abort.reset();
            mascot::set_mood(mascot::Eye::Open);
            worker_busy.store(true, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, true);
            run_code_enter_dev(
                config,
                worker_abort,
                registry,
                handle,
                harness,
                from_chat_tab,
            )
            .await;
            worker_busy.store(false, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, false);
        }
        CodeWork::FirstMessage(text) => {
            worker_abort.reset();
            mascot::set_mood(mascot::Eye::Open);
            worker_busy.store(true, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, true);
            if let Err(err) = config.send_message(worker_abort.clone(), &text).await {
                render_error(err);
            }
            show!();
            worker_busy.store(false, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, false);
        }
        CodeWork::Submit(line) => {
            run_code_submit(config, worker_abort, worker_busy, handle, action_tx, &line).await;
        }
    }
}

pub(super) fn remove_chat_tab_from_registry(reg: &mut TabRegistry, id: ChatTabId) {
    let Some(rpos) = reg.chat_tabs.iter().position(|(tid, _, _)| *tid == id) else {
        return;
    };
    reg.chat_tabs.remove(rpos);
    if reg.active_chat_tab == id {
        let next_idx = rpos.saturating_sub(1).min(reg.chat_tabs.len() - 1);
        reg.active_chat_tab = reg.chat_tabs[next_idx].0;
    }
}

pub(super) fn send_quit_action(action_tx: &UnboundedSender<UserAction>, flow: TuiFlow) {
    if let Some(action) = quit_action_for_flow(flow) {
        // The coordinator owns shutdown; a quit-requesting worker
        // remains alive until the committed transaction stops it.
        let _ = action_tx.send(action);
    }
}

use super::super::bridge::{self, TuiHandle};
use super::super::event::{ChatTabId, CircuitId};
use super::types::{CodeWork, TabRegistry, TabWork, UserAction};
use super::worker_loops::{CodeWorkerCtx, run_code_worker_loop, run_tab_worker_loop};
use crate::base::AbortSignal;
use crate::domain::tui_host::{TuiContext, TuiHarness};

use anyhow::Result;
use parking_lot::RwLock;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct ChatTabWorker {
    pub(super) id: ChatTabId,
    pub(super) config: Arc<dyn TuiContext>,
    #[cfg(test)]
    pub(super) abort_signal: AbortSignal,
    #[cfg(not(test))]
    abort_signal: AbortSignal,
    busy: Arc<AtomicBool>,
    #[cfg(test)]
    pub(super) tx: Option<UnboundedSender<TabWork>>,
    #[cfg(not(test))]
    tx: Option<UnboundedSender<TabWork>>,
    #[cfg(test)]
    pub(super) join: Option<std::thread::JoinHandle<()>>,
    #[cfg(not(test))]
    join: Option<std::thread::JoinHandle<()>>,
}

impl ChatTabWorker {
    pub(super) fn spawn(
        id: ChatTabId,
        config: Arc<dyn TuiContext>,
        abort_signal: AbortSignal,
        handle: TuiHandle,
        action_tx: UnboundedSender<UserAction>,
    ) -> Result<Self> {
        let (tx, rx) = unbounded_channel::<TabWork>();
        let worker_cfg = config.clone();
        let worker_abort = abort_signal.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = busy.clone();
        let join = std::thread::Builder::new()
            .name(format!("penpen-chat-{id}"))
            .spawn(move || {
                bridge::set_current_chat_tab(Some(id));
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .on_thread_start(move || bridge::set_current_chat_tab(Some(id)))
                    .build();
                let Ok(runtime) = runtime else {
                    handle.error(CircuitId::Chat(id), "Unable to start chat tab worker");
                    return;
                };
                runtime.block_on(run_tab_worker_loop(
                    rx,
                    id,
                    worker_cfg,
                    worker_abort,
                    worker_busy,
                    handle,
                    action_tx,
                ));
            })?;
        Ok(Self {
            id,
            config,
            abort_signal,
            busy,
            tx: Some(tx),
            join: Some(join),
        })
    }

    pub(super) fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub(super) fn send(&self, work: TabWork) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(work);
        }
    }

    pub(super) async fn stop(mut self, handle: &TuiHandle) -> Arc<dyn TuiContext> {
        self.abort_signal.set_ctrlc();
        handle.cancel_prompts(CircuitId::Chat(self.id));
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = join.join();
            })
            .await;
        }
        self.config
    }
}

/// Dedicated worker for CODE mode's `Design` circuit so long-running LLM turns never block
/// the main `UserAction` loop (allowing concurrent `:commands` and immediate `:q`).
pub(super) struct CodeWorker {
    abort_signal: AbortSignal,
    busy: Arc<AtomicBool>,
    tx: Option<UnboundedSender<CodeWork>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl CodeWorker {
    pub(super) fn spawn(
        config: Arc<dyn TuiContext>,
        abort_signal: AbortSignal,
        registry: Arc<RwLock<TabRegistry>>,
        handle: TuiHandle,
        action_tx: UnboundedSender<UserAction>,
        harness: Arc<dyn TuiHarness>,
    ) -> Result<Self> {
        let (tx, rx) = unbounded_channel::<CodeWork>();
        let worker_abort = abort_signal.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = busy.clone();
        let join = std::thread::Builder::new()
            .name("penpen-code-design".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    handle.error(CircuitId::Design, "Unable to start CODE mode worker");
                    return;
                };
                runtime.block_on(run_code_worker_loop(
                    rx,
                    CodeWorkerCtx {
                        config,
                        worker_abort,
                        worker_busy,
                        registry,
                        handle,
                        action_tx,
                        harness,
                    },
                ));
            })?;
        Ok(Self {
            abort_signal,
            busy,
            tx: Some(tx),
            join: Some(join),
        })
    }

    pub(super) fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub(super) fn send(&self, work: CodeWork) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(work);
        }
    }

    pub(super) async fn stop(mut self, handle: &TuiHandle) {
        self.abort_signal.set_ctrlc();
        handle.cancel_prompts(CircuitId::Design);
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = join.join();
            })
            .await;
        }
    }
}

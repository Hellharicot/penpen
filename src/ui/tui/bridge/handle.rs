use super::super::event::{ChatTabId, CircuitId, PromptRequest, StreamChunk, TuiEvent};
use super::scope::{current_chat_tab, is_command_mode};
use crate::base::style::Line;
use crate::domain::harness::lane::Lane;
use crate::domain::ui_port::Message;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};

/// Read-only view of the active CODE-mode lane state, injected from the composition root so
/// `ui/tui/bridge` never imports `crate::infra::harness`.
pub trait LaneProbe: Send + Sync {
    fn current_lane(&self) -> Lane;
    fn build_in_review(&self) -> bool;
    fn global_prompts(&self) -> bool;
}

#[cfg(test)]
struct NoopLaneProbe;

#[cfg(test)]
impl LaneProbe for NoopLaneProbe {
    fn current_lane(&self) -> Lane {
        Lane::Design
    }

    fn build_in_review(&self) -> bool {
        false
    }

    fn global_prompts(&self) -> bool {
        false
    }
}

/// Sender side of the TUI channel. Cheap to clone and safe to use from sync or async code.
#[derive(Clone)]
pub struct TuiHandle {
    tx: UnboundedSender<TuiEvent>,
    probe: Arc<dyn LaneProbe>,
}

impl fmt::Debug for TuiHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TuiHandle").finish_non_exhaustive()
    }
}

impl TuiHandle {
    #[cfg(test)]
    pub fn channel() -> (Self, UnboundedReceiver<TuiEvent>) {
        Self::channel_with_probe(Arc::new(NoopLaneProbe))
    }

    pub fn channel_with_probe(probe: Arc<dyn LaneProbe>) -> (Self, UnboundedReceiver<TuiEvent>) {
        let (tx, rx) = unbounded_channel();
        (Self { tx, probe }, rx)
    }

    pub fn current_circuit(&self) -> CircuitId {
        match self.probe.current_lane() {
            Lane::Plan => CircuitId::Plan,
            Lane::Build => {
                if self.probe.build_in_review() {
                    CircuitId::Review
                } else {
                    CircuitId::Build
                }
            }
            Lane::Design => match current_chat_tab() {
                Some(id) => CircuitId::Chat(id),
                None => CircuitId::Design,
            },
        }
    }

    pub fn send(&self, event: TuiEvent) {
        let _ = self.tx.send(event);
    }

    pub fn show(&self, circuit: CircuitId, message: Message) {
        self.send(TuiEvent::Show { circuit, message });
    }

    pub fn styled_lines(&self, circuit: CircuitId, lines: Vec<Line>) {
        self.send(TuiEvent::StyledLines { circuit, lines });
    }

    pub fn stream_start(&self, circuit: CircuitId) {
        self.send(TuiEvent::StreamStart { circuit });
    }

    pub fn stream_chunk(&self, circuit: CircuitId, chunk: StreamChunk) {
        self.send(TuiEvent::StreamChunk { circuit, chunk });
    }

    pub fn stream_end(&self, circuit: CircuitId) {
        self.send(TuiEvent::StreamEnd { circuit });
    }

    pub fn set_spinner(&self, circuit: CircuitId, message: Option<String>) {
        self.send(TuiEvent::Spinner { circuit, message });
    }

    pub fn step(&self, circuit: CircuitId, text: impl Into<String>) {
        self.send(TuiEvent::Step {
            circuit,
            text: text.into(),
        });
    }

    pub fn start_line(&self, circuit: CircuitId) {
        self.send(TuiEvent::StartLine { circuit });
    }

    pub fn error(&self, circuit: CircuitId, text: impl Into<String>) {
        self.send(TuiEvent::Error {
            circuit,
            text: text.into(),
        });
    }

    pub fn user_message(&self, circuit: CircuitId, text: impl Into<String>) {
        self.send(TuiEvent::UserMessage {
            circuit,
            text: text.into(),
        });
    }

    pub fn set_busy(&self, circuit: CircuitId, busy: bool) {
        self.send(TuiEvent::Busy { circuit, busy });
    }

    pub fn cancel_prompts(&self, circuit: CircuitId) {
        self.send(TuiEvent::CancelPrompts { circuit });
    }

    pub fn set_diff_preview(&self, preview: Option<(String, Vec<String>)>) {
        self.send(TuiEvent::DiffPreview { preview });
    }

    pub fn tool_end(&self, circuit: CircuitId) {
        self.send(TuiEvent::ToolEnd { circuit });
    }

    pub fn select_circuit(&self, circuit: CircuitId) {
        self.send(TuiEvent::SelectCircuit { circuit });
    }

    pub fn clear(&self, circuit: CircuitId) {
        self.send(TuiEvent::Clear { circuit });
    }

    pub fn add_chat_tab(&self, id: ChatTabId, title: impl Into<String>, select: bool) {
        self.send(TuiEvent::AddChatTab {
            id,
            title: title.into(),
            select,
        });
    }

    pub fn remove_chat_tab(&self, id: ChatTabId) {
        self.send(TuiEvent::RemoveChatTab { id });
    }

    pub fn select_chat_tab(&self, id: ChatTabId) {
        self.send(TuiEvent::SelectChatTab { id });
    }

    pub fn notice(&self, text: impl Into<String>) {
        self.send(TuiEvent::Notice(text.into()));
    }

    pub fn shutdown(&self) {
        self.send(TuiEvent::Shutdown);
    }

    pub fn reset_quit_request(&self) {
        self.send(TuiEvent::ResetQuitRequest);
    }

    /// Sends a synchronous prompt request and waits for the TUI modal's reply.
    pub(super) fn ask<T>(
        &self,
        circuit: CircuitId,
        make: impl FnOnce(SyncSender<Option<T>>) -> PromptRequest,
    ) -> Option<T> {
        let (reply_tx, reply_rx) = sync_channel(1);
        let request = make(reply_tx);
        let global = self.probe.global_prompts() || is_command_mode();
        if self
            .tx
            .send(TuiEvent::Prompt {
                circuit,
                request,
                global,
            })
            .is_err()
        {
            return None;
        }
        reply_rx.recv().ok().flatten()
    }

    /// Suspends the TUI alternate screen while `work` runs (e.g. an external editor),
    /// always signaling resume even if `work` errors or panics.
    pub fn suspend_for<T>(&self, work: impl FnOnce() -> T) -> T {
        let (ready_tx, ready_rx) = sync_channel(1);
        let (resume_tx, resume_rx) = sync_channel(1);
        if self
            .tx
            .send(TuiEvent::Suspend {
                ready: ready_tx,
                resume: resume_rx,
            })
            .is_err()
        {
            return work();
        }
        let _ = ready_rx.recv();
        let _resume = ResumeOnDrop(Some(resume_tx));
        work()
    }
}

struct ResumeOnDrop(Option<SyncSender<()>>);

impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

//! Sync/async bridge between PenPen's `Ui` trait and the Ratatui event loop.
use super::event::{ChatTabId, CircuitId, PromptRequest, StreamChunk, TuiEvent};
use crate::base::style::Line;
use crate::domain::harness::lane::Lane;
use crate::domain::ui_port::{Eye, Message, Pick, Ui};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use std::cell::Cell;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};

/// Read-only view of the active CODE-mode lane state, injected from the composition root so
/// `ui/tui/bridge.rs` never imports `crate::infra::harness`.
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
            Lane::Design => match CHAT_TAB.with(Cell::get) {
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
    fn ask<T>(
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

thread_local! {
    static CHAT_TAB: Cell<Option<ChatTabId>> = const { Cell::new(None) };
    static COMMAND_MODE: Cell<bool> = const { Cell::new(false) };
}

pub fn is_command_mode() -> bool {
    COMMAND_MODE.with(Cell::get)
}

/// Runs `f` in UI command mode: prompts open globally on top of any tab, short `say!` /
/// error messages are routed to the TUI status notice instead of the chat buffer, and
/// `start_line` is a no-op so an actively streaming reply is never interrupted.
pub fn with_command_mode<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            COMMAND_MODE.with(|c| c.set(self.0));
        }
    }
    let prev = COMMAND_MODE.with(|c| c.replace(true));
    let _reset = Reset(prev);
    f()
}

/// Binds the calling thread (and any Tokio runtime threads initialized via `on_thread_start`)
/// to a specific CHAT tab so all `Ui` calls automatically route to `CircuitId::Chat(tab_id)`.
pub fn set_current_chat_tab(tab_id: Option<ChatTabId>) {
    CHAT_TAB.with(|v| v.set(tab_id));
}

/// Runs `f` with the calling thread temporarily bound to `tab_id`, restoring the previous
/// binding on return or panic.
pub fn with_chat_tab<R>(tab_id: ChatTabId, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<ChatTabId>);
    impl Drop for Reset {
        fn drop(&mut self) {
            set_current_chat_tab(self.0);
        }
    }
    let prev = CHAT_TAB.with(Cell::get);
    set_current_chat_tab(Some(tab_id));
    let _guard = Reset(prev);
    f()
}

/// `Ui` implementation that routes all messages, streams, spinners, editor handoffs and
/// prompts to the Ratatui event loop, tagging each event with the calling thread's circuit.
#[derive(Clone, Debug)]
pub struct TuiUi {
    handle: TuiHandle,
}

impl TuiUi {
    pub fn new(handle: TuiHandle) -> Self {
        Self { handle }
    }

    fn show_command_mode(&self, message: &Message) -> bool {
        match message {
            Message::Note(kind, text) => {
                if matches!(
                    kind,
                    crate::domain::ui_port::Kind::Warning | crate::domain::ui_port::Kind::Failed
                ) && crate::ui::mascot::mood() != crate::ui::mascot::Eye::KnockedOut
                {
                    crate::ui::mascot::set_mood(crate::ui::mascot::Eye::PokerFace);
                }
                self.push_trimmed_notice(text);
                true
            }
            Message::Mood { text, .. } | Message::Text(text) => {
                self.push_trimmed_notice(text);
                true
            }
            _ => false,
        }
    }

    fn push_trimmed_notice(&self, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            self.handle.notice(trimmed.to_string());
        }
    }
}

impl Ui for TuiUi {
    fn show(&self, message: Message) {
        if is_command_mode() && self.show_command_mode(&message) {
            return;
        }
        self.handle.show(self.handle.current_circuit(), message);
    }

    fn choose(&self, title: &str, options: &[String]) -> Option<usize> {
        if options.is_empty() {
            return None;
        }
        self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::Choose {
                title: title.to_string(),
                options: options.to_vec(),
                reply,
            }
        })
    }

    fn choose_many(
        &self,
        title: &str,
        options: &[String],
        chosen: &[usize],
        help: &str,
    ) -> Option<Vec<usize>> {
        self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::ChooseMany {
                title: title.to_string(),
                options: options.to_vec(),
                chosen: chosen.to_vec(),
                help: help.to_string(),
                reply,
            }
        })
    }

    fn secret(&self, prompt: &str, help: &str) -> Option<String> {
        self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::Secret {
                prompt: prompt.to_string(),
                help: help.to_string(),
                reply,
            }
        })
    }

    fn pick(&self, pick: &Pick) -> Option<usize> {
        self.handle
            .ask(self.handle.current_circuit(), |reply| PromptRequest::Pick {
                pick: pick.clone(),
                reply,
            })
    }

    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool> {
        self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::Confirm {
                prompt: prompt.to_string(),
                default_yes,
                reply,
            }
        })
    }

    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String> {
        let text = self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::EditText {
                prompt: prompt.to_string(),
                initial: initial.to_string(),
                reply,
            }
        })?;
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    fn answer(&self, prompt: &str) -> Option<String> {
        self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::Answer {
                prompt: prompt.to_string(),
                reply,
            }
        })
    }

    fn start_line(&self) {
        if is_command_mode() {
            return;
        }
        self.handle.start_line(self.handle.current_circuit());
    }

    /// Both Design and Build stream into their own circuit buffers in TUI mode.
    fn shows_streams(&self) -> bool {
        true
    }

    fn is_tui(&self) -> bool {
        true
    }

    fn styled_lines(&self, lines: &[Line]) -> bool {
        self.handle
            .styled_lines(self.handle.current_circuit(), lines.to_vec());
        true
    }

    fn stream_start(&self) {
        self.handle.stream_start(self.handle.current_circuit());
    }

    fn stream_thinking(&self, text: &str) {
        self.handle.stream_chunk(
            self.handle.current_circuit(),
            StreamChunk::Thinking(text.to_string()),
        );
    }

    fn stream_text(&self, text: &str) {
        self.handle.stream_chunk(
            self.handle.current_circuit(),
            StreamChunk::Text(text.to_string()),
        );
    }

    fn stream_end(&self) {
        self.handle
            .stream_chunk(self.handle.current_circuit(), StreamChunk::Done);
        self.handle.stream_end(self.handle.current_circuit());
    }

    fn error(&self, text: &str) -> bool {
        if is_command_mode() {
            if crate::ui::mascot::mood() != crate::ui::mascot::Eye::KnockedOut {
                crate::ui::mascot::set_mood(crate::ui::mascot::Eye::PokerFace);
            }
            let first_line = text.trim().lines().next().unwrap_or("Command failed");
            self.handle.notice(format!("Error: {first_line}"));
            return true;
        }
        self.handle.error(self.handle.current_circuit(), text);
        true
    }

    fn spinner(&self, message: Option<&str>) -> bool {
        self.handle
            .set_spinner(self.handle.current_circuit(), message.map(str::to_string));
        true
    }

    fn step(&self, text: &str) -> bool {
        self.handle.step(self.handle.current_circuit(), text);
        true
    }

    fn cancel_plan_prompts(&self) {
        self.handle.cancel_prompts(CircuitId::Plan);
    }

    fn cancel_build_prompts(&self) {
        self.handle.cancel_prompts(CircuitId::Build);
        self.handle.cancel_prompts(CircuitId::Review);
    }

    fn suspend_external(&self, work: &mut dyn FnMut()) {
        self.handle.suspend_for(work);
    }

    fn show_diff(&self, title: &str, lines: &[String]) -> bool {
        let _ = self
            .handle
            .ask(self.handle.current_circuit(), |reply| PromptRequest::Diff {
                title: title.to_string(),
                lines: lines.to_vec(),
                reply,
            });
        true
    }

    fn show_window(&self, title: &str, lines: &[String]) -> bool {
        let _ = self.handle.ask(self.handle.current_circuit(), |reply| {
            PromptRequest::Viewer {
                title: title.to_string(),
                lines: lines.to_vec(),
                reply,
            }
        });
        true
    }

    fn set_diff_preview(&self, preview: Option<(&str, &[String])>) {
        let owned = preview.map(|(t, l)| (t.to_string(), l.to_vec()));
        self.handle.set_diff_preview(owned);
    }

    fn tool_end(&self) {
        self.handle.tool_end(self.handle.current_circuit());
    }

    fn select_design(&self) {
        self.handle.select_circuit(CircuitId::Design);
    }

    fn set_mood(&self, eye: Eye) {
        crate::ui::mascot::set_mood(eye);
    }

    fn set_mascot(&self, is_on: bool) {
        crate::ui::mascot::set_mascot(is_on);
    }

    fn mascot_head(&self) -> String {
        crate::ui::mascot::head()
    }

    fn is_mascot_shown(&self) -> bool {
        crate::ui::mascot::is_shown()
    }

    fn clear_history(&self) {
        self.handle.clear(self.handle.current_circuit());
    }
}

/// Restores the plain `Terminal` UI when dropped so shutdown never leaves a dead TUI sender.
pub struct ActiveGuard;

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        crate::domain::ui_port::set_ui(Box::new(crate::ui::terminal::Terminal));
    }
}

/// Installs `TuiUi` as the process UI and returns the channel + restoration guard.
pub fn activate(
    probe: Arc<dyn LaneProbe>,
) -> (TuiHandle, UnboundedReceiver<TuiEvent>, ActiveGuard) {
    let (handle, rx) = TuiHandle::channel_with_probe(probe);
    crate::domain::ui_port::set_ui(Box::new(TuiUi::new(handle.clone())));
    (handle, rx, ActiveGuard)
}

#[cfg(test)]
mod tests {
    use super::{LaneProbe, TuiHandle, TuiUi};
    use crate::domain::harness::lane::Lane;
    use crate::domain::ui_port::{Kind, Message, Ui};
    use crate::infra::chat::AppContext;
    use crate::ui::tui::event::{CircuitId, PromptRequest, StreamChunk, TuiEvent};
    use std::sync::Arc;
    use tokio::sync::mpsc::UnboundedReceiver;

    struct HarnessLaneProbe;

    impl LaneProbe for HarnessLaneProbe {
        fn current_lane(&self) -> Lane {
            crate::infra::harness::lane::current()
        }

        fn build_in_review(&self) -> bool {
            crate::infra::harness::runtime::lanes::build_in_review()
        }

        fn global_prompts(&self) -> bool {
            crate::infra::harness::runtime::lanes::global_prompts()
        }
    }

    fn harness_channel() -> (TuiHandle, UnboundedReceiver<TuiEvent>) {
        TuiHandle::channel_with_probe(Arc::new(HarnessLaneProbe))
    }

    #[test]
    fn tui_ui_routes_messages_and_prompts_with_circuit_tag() {
        let (handle, mut rx) = TuiHandle::channel();
        let ui = TuiUi::new(handle);
        assert!(ui.is_tui());

        ui.show(Message::Note(Kind::Done, "ready".into()));
        match rx.try_recv().unwrap() {
            TuiEvent::Show { circuit, message } => {
                assert_eq!(circuit, CircuitId::Design);
                assert_eq!(message, Message::Note(Kind::Done, "ready".into()));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let ui_clone = ui.clone();
        let waiter = std::thread::spawn(move || ui_clone.confirm("Commit?", true));
        match rx.blocking_recv().unwrap() {
            TuiEvent::Prompt {
                circuit,
                request:
                    PromptRequest::Confirm {
                        prompt,
                        default_yes,
                        reply,
                    },
                global,
            } => {
                assert!(!global);
                assert_eq!(circuit, CircuitId::Design);
                assert_eq!(prompt, "Commit?");
                assert!(default_yes);
                reply.send(Some(true)).unwrap();
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(waiter.join().unwrap(), Some(true));
    }

    #[test]
    fn tui_ui_tags_build_lane_events_as_build_circuit() {
        let (handle, mut rx) = harness_channel();
        let ui = TuiUi::new(handle);
        let thread = crate::infra::harness::runtime::lanes::spawn_build(
            &AppContext::default(),
            move |_| async move {
                assert!(ui.shows_streams());
                ui.show(Message::Text("from build".into()));
                ui.stream_thinking("pondering");
                let picked = tokio::task::spawn_blocking(move || {
                    ui.choose("Run oracle?", &["Refuse".into(), "Allow".into()])
                })
                .await
                .unwrap();
                assert_eq!(picked, Some(1));
            },
        )
        .unwrap();

        match rx.blocking_recv().unwrap() {
            TuiEvent::Show { circuit, message } => {
                assert_eq!(circuit, CircuitId::Build);
                assert_eq!(message, Message::Text("from build".into()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.blocking_recv().unwrap() {
            TuiEvent::StreamChunk { circuit, chunk } => {
                assert_eq!(circuit, CircuitId::Build);
                assert_eq!(chunk, StreamChunk::Thinking("pondering".into()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.blocking_recv().unwrap() {
            TuiEvent::Prompt {
                circuit,
                request: PromptRequest::Choose { reply, .. },
                global,
            } => {
                assert_eq!(circuit, CircuitId::Build);
                assert!(!global);
                reply.send(Some(1)).unwrap();
            }
            other => panic!("unexpected event: {other:?}"),
        }
        thread.join().unwrap();
    }

    #[test]
    fn cancelled_prompt_unblocks_caller_with_none() {
        let (handle, mut rx) = TuiHandle::channel();
        let ui = TuiUi::new(handle);
        let waiter = std::thread::spawn(move || ui.choose("Pick?", &["a".into(), "b".into()]));
        match rx.blocking_recv().unwrap() {
            TuiEvent::Prompt { request, .. } => request.cancel(),
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(waiter.join().unwrap(), None);
    }

    fn handle_next_suspend(rx: &mut tokio::sync::mpsc::UnboundedReceiver<TuiEvent>) -> bool {
        if let Some(TuiEvent::Suspend { ready, resume }) = rx.blocking_recv() {
            ready.send(()).unwrap();
            resume.recv().unwrap();
            return true;
        }
        false
    }

    #[test]
    fn suspend_for_hands_off_and_resumes_even_on_panic() {
        let (handle, mut rx) = TuiHandle::channel();
        let responder = std::thread::spawn(move || {
            let mut resumed = 0;
            for _ in 0..2 {
                resumed += usize::from(handle_next_suspend(&mut rx));
            }
            resumed
        });

        let value = handle.suspend_for(|| 42);
        assert_eq!(value, 42);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle.suspend_for(|| panic!("editor failed"));
        }));
        assert!(panicked.is_err());
        assert_eq!(responder.join().unwrap(), 2);
    }

    #[test]
    fn tui_ui_tags_plan_lane_events_steps_and_prompt_cancellation() {
        let (handle, mut rx) = harness_channel();
        let ui = TuiUi::new(handle);
        let ui_clone = ui.clone();
        let thread = crate::infra::harness::runtime::lanes::spawn_plan(
            &AppContext::default(),
            move |_| async move {
                ui_clone.show(Message::Text("from plan".into()));
                assert!(ui_clone.step("I-1: auditing specs"));
                ui_clone.cancel_plan_prompts();
            },
        )
        .unwrap();
        thread.join().unwrap();

        match rx.blocking_recv().unwrap() {
            TuiEvent::Show { circuit, message } => {
                assert_eq!(circuit, CircuitId::Plan);
                assert_eq!(message, Message::Text("from plan".into()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.blocking_recv().unwrap() {
            TuiEvent::Step { circuit, text } => {
                assert_eq!(circuit, CircuitId::Plan);
                assert_eq!(text, "I-1: auditing specs");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.blocking_recv().unwrap() {
            TuiEvent::CancelPrompts { circuit } => {
                assert_eq!(circuit, CircuitId::Plan);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn tui_ui_routes_chat_tab_events_independently_of_code_lanes() {
        let (handle, mut rx) = TuiHandle::channel();
        let ui = TuiUi::new(handle);

        assert_eq!(ui.handle.current_circuit(), CircuitId::Design);
        super::with_chat_tab(2, || {
            assert_eq!(ui.handle.current_circuit(), CircuitId::Chat(2));
            ui.show(Message::Text("hello tab 2".into()));
            super::with_chat_tab(5, || {
                assert_eq!(ui.handle.current_circuit(), CircuitId::Chat(5));
                ui.stream_text("chunk 5");
            });
            assert_eq!(ui.handle.current_circuit(), CircuitId::Chat(2));
        });
        assert_eq!(ui.handle.current_circuit(), CircuitId::Design);

        assert!(matches!(
            rx.try_recv().unwrap(),
            TuiEvent::Show {
                circuit: CircuitId::Chat(2),
                ..
            }
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            TuiEvent::StreamChunk {
                circuit: CircuitId::Chat(5),
                ..
            }
        ));
    }

    #[test]
    fn tui_ui_routes_build_lane_between_exec_and_review_by_pilot() {
        let (handle, mut rx) = harness_channel();
        let ui = TuiUi::new(handle);
        let ui_clone = ui.clone();
        let thread = crate::infra::harness::runtime::lanes::spawn_build(
            &AppContext::default(),
            move |ctx| async move {
                crate::infra::harness::set_dev_pilot(&ctx, "_lead");
                ui_clone.show(Message::Text("from exec".into()));
                crate::infra::harness::set_dev_pilot(&ctx, "_reviewer");
                ui_clone.show(Message::Text("from review".into()));
                crate::infra::harness::set_dev_pilot(&ctx, "_tester");
                ui_clone.step("testing E2E");
                crate::infra::harness::set_dev_pilot(&ctx, "_lead");
                ui_clone.cancel_build_prompts();
            },
        )
        .unwrap();
        thread.join().unwrap();

        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::Show {
                circuit: CircuitId::Build,
                ..
            }
        ));
        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::Show {
                circuit: CircuitId::Review,
                ..
            }
        ));
        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::Step {
                circuit: CircuitId::Review,
                ..
            }
        ));
        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::CancelPrompts {
                circuit: CircuitId::Build
            }
        ));
        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::CancelPrompts {
                circuit: CircuitId::Review
            }
        ));
    }

    #[test]
    fn tui_ui_tags_global_prompts_across_spawn_blocking() {
        let (handle, mut rx) = harness_channel();
        let ui = TuiUi::new(handle);
        let thread = crate::infra::harness::runtime::lanes::spawn_build(
            &AppContext::default(),
            move |_| async move {
                let _global = crate::infra::harness::runtime::lanes::global_prompts_guard();
                let picked = tokio::task::spawn_blocking(move || {
                    ui.choose(
                        "Work finished",
                        &["Merge".into(), "Discard and quit".into()],
                    )
                })
                .await
                .unwrap();
                assert_eq!(picked, Some(0));
            },
        )
        .unwrap();

        match rx.blocking_recv().unwrap() {
            TuiEvent::Prompt {
                circuit,
                request: PromptRequest::Choose { reply, .. },
                global,
            } => {
                assert_eq!(circuit, CircuitId::Build);
                assert!(global);
                reply.send(Some(0)).unwrap();
            }
            other => panic!("unexpected event: {other:?}"),
        }
        thread.join().unwrap();
    }

    #[test]
    fn command_mode_routes_notes_and_errors_to_notice_and_marks_prompts_global() {
        let (handle, mut rx) = TuiHandle::channel();
        let ui = TuiUi::new(handle);
        let ui_clone = ui.clone();

        let t = std::thread::spawn(move || {
            super::with_command_mode(|| {
                ui_clone.show(Message::Note(
                    crate::domain::ui_port::Kind::Done,
                    "Model set.".into(),
                ));
                ui_clone.error("Unknown command.");
                ui_clone.start_line();
                assert!(ui_clone.show_window("Help", &["line 1".into()]));
            });
        });

        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::Notice(ref s) if s == "Model set."
        ));
        assert!(matches!(
            rx.blocking_recv().unwrap(),
            TuiEvent::Notice(ref s) if s.contains("Unknown command.")
        ));
        match rx.blocking_recv().unwrap() {
            TuiEvent::Prompt {
                request: PromptRequest::Viewer { title, reply, .. },
                global,
                ..
            } => {
                assert_eq!(title, "Help");
                assert!(global, "command windows must open globally over any tab");
                reply.send(Some(())).unwrap();
            }
            other => panic!("unexpected event (start_line must be suppressed): {other:?}"),
        }
        t.join().unwrap();
    }
}

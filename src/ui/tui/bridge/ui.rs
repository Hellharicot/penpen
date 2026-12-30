use super::super::event::{CircuitId, PromptRequest, StreamChunk, TuiEvent};
use super::handle::TuiHandle;
use super::scope::is_command_mode;
use crate::base::style::Line;
use crate::domain::tui_host::LaneProbe;
use crate::domain::ui_port::{Eye, Kind, Message, Pick, Ui};

use tokio::sync::mpsc::UnboundedReceiver;

use std::sync::Arc;

/// `Ui` implementation that routes all messages, streams, spinners, editor handoffs and
/// prompts to the Ratatui event loop, tagging each event with the calling thread's circuit.
#[derive(Clone, Debug)]
pub struct TuiUi {
    pub(super) handle: TuiHandle,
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

    fn announce(&self, kind: Kind, text: &str) {
        let text = text.to_string();
        self.handle.send(TuiEvent::Announce { kind, text });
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

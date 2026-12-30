use super::super::buffer::CopyLine;
use super::super::event::{CircuitId, PromptRequest, TuiEvent};
use super::super::modal::ActiveModal;
use super::types::{DiffPreview, QueuedPrompt, TuiApp};
use crate::ui::mascot;

use std::time::Instant;

impl TuiApp {
    fn apply_show_event(&mut self, circuit: CircuitId, message: crate::domain::ui_port::Message) {
        if !self.has_circuit(circuit) {
            return;
        }
        match &message {
            crate::domain::ui_port::Message::Note(crate::domain::ui_port::Kind::Warning, _) => {
                if mascot::mood() != mascot::Eye::KnockedOut {
                    mascot::set_mood(mascot::Eye::PokerFace);
                }
                self.trigger_mascot_speech(mascot::SpeechTrigger::Warning, Instant::now());
            }
            crate::domain::ui_port::Message::Note(crate::domain::ui_port::Kind::Failed, _) => {
                if mascot::mood() != mascot::Eye::KnockedOut {
                    mascot::set_mood(mascot::Eye::PokerFace);
                }
                self.trigger_mascot_speech(mascot::SpeechTrigger::Error, Instant::now());
            }
            crate::domain::ui_port::Message::Note(crate::domain::ui_port::Kind::Dim, text)
                if text.trim() == "Interrupted." =>
            {
                if mascot::mood() != mascot::Eye::KnockedOut {
                    mascot::set_mood(mascot::Eye::Annoyed);
                }
                self.trigger_mascot_speech(mascot::SpeechTrigger::Interrupted, Instant::now());
            }
            _ => {}
        }
        let visible = self.is_visible(circuit);
        let buf = self.buffer_mut(circuit);
        buf.push_message(message);
        buf.bump_unread(visible);
    }

    fn apply_prompt_event(&mut self, circuit: CircuitId, request: PromptRequest, global: bool) {
        if !self.has_circuit(circuit) {
            request.cancel();
            return;
        }
        let reopen = self.reopen_prompt_circuit == Some(circuit);
        if reopen {
            self.reopen_prompt_circuit = None;
        }
        let opens_everywhere =
            global || circuit == CircuitId::Design || request.is_overlay_viewer() || reopen;
        let immediate =
            self.active_modal.is_none() && (opens_everywhere || self.is_visible(circuit));
        if immediate {
            self.active_modal = Some(ActiveModal::from_request(circuit, request));
            self.trigger_mascot_speech(mascot::SpeechTrigger::Asking, Instant::now());
        } else {
            self.queued_prompts.push_back(QueuedPrompt {
                circuit,
                request,
                global: global || reopen,
            });
        }
    }

    fn apply_error_event(&mut self, circuit: CircuitId, text: String) {
        if !self.has_circuit(circuit) {
            return;
        }
        if mascot::mood() != mascot::Eye::KnockedOut {
            mascot::set_mood(mascot::Eye::PokerFace);
        }
        let visible = self.is_visible(circuit);
        let buf = self.buffer_mut(circuit);
        buf.push_error(text);
        buf.bump_unread(visible);
        self.trigger_mascot_speech(mascot::SpeechTrigger::Error, Instant::now());
    }

    fn apply_busy_event(&mut self, circuit: CircuitId, busy: bool) {
        if !self.has_circuit(circuit) {
            return;
        }
        let buf = self.buffer_mut(circuit);
        buf.busy = busy;
        if !busy {
            buf.spinner = None;
            buf.stream_end();
            buf.finish_active_tools();
        }
    }

    fn apply_notice_event(&mut self, text: String) {
        if text.starts_with("Error:") {
            if mascot::mood() != mascot::Eye::KnockedOut {
                mascot::set_mood(mascot::Eye::PokerFace);
            }
            self.trigger_mascot_speech(mascot::SpeechTrigger::Error, Instant::now());
        }
        self.set_notice(text);
    }

    pub fn apply_event(&mut self, event: TuiEvent) {
        self.note_activity(Instant::now());
        match event {
            TuiEvent::UserMessage { circuit, text } if self.has_circuit(circuit) => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_user(text);
                buf.bump_unread(visible);
            }
            TuiEvent::Busy { circuit, busy } => self.apply_busy_event(circuit, busy),
            TuiEvent::Show { circuit, message } => self.apply_show_event(circuit, message),
            TuiEvent::StyledLines { circuit, lines } if self.has_circuit(circuit) => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_styled(lines);
                buf.bump_unread(visible);
            }
            TuiEvent::StreamStart { circuit } if self.has_circuit(circuit) => {
                self.buffer_mut(circuit).stream_start();
            }
            TuiEvent::StreamChunk { circuit, chunk } if self.has_circuit(circuit) => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.stream_chunk(chunk);
                buf.bump_unread(visible);
            }
            TuiEvent::StreamEnd { circuit } if self.has_circuit(circuit) => {
                self.buffer_mut(circuit).stream_end();
            }
            TuiEvent::Spinner { circuit, message } if self.has_circuit(circuit) => {
                self.buffer_mut(circuit).set_spinner(message);
            }
            TuiEvent::Step { circuit, text } if self.has_circuit(circuit) => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_step(text);
                buf.bump_unread(visible);
            }
            TuiEvent::StartLine { circuit } if self.has_circuit(circuit) => {
                self.buffer_mut(circuit).start_line();
            }
            TuiEvent::Error { circuit, text } => self.apply_error_event(circuit, text),
            TuiEvent::Prompt {
                circuit,
                request,
                global,
            } => self.apply_prompt_event(circuit, request, global),
            TuiEvent::CancelPrompts { circuit } => self.cancel_prompts_for(circuit),
            TuiEvent::DiffPreview { preview } => {
                self.diff_preview = preview.map(|(title, lines)| {
                    let copy_lines = lines.iter().cloned().map(CopyLine::plain).collect();
                    DiffPreview {
                        title,
                        lines,
                        copy_lines,
                        scroll: 0,
                        last_page_h: 16,
                    }
                });
            }
            TuiEvent::ToolEnd { circuit } if self.has_circuit(circuit) => {
                self.buffer_mut(circuit).tool_end();
            }
            TuiEvent::SelectCircuit { circuit } => self.select_circuit(circuit),
            TuiEvent::Clear { circuit } if self.has_circuit(circuit) => {
                self.buffer_mut(circuit).clear();
            }
            TuiEvent::AddChatTab { id, title, select } => self.add_chat_tab(id, title, select),
            TuiEvent::RemoveChatTab { id } => {
                self.remove_chat_tab(id);
            }
            TuiEvent::SelectChatTab { id } => {
                self.select_chat_tab(id);
            }
            TuiEvent::Announce { kind, text } => self.apply_event(TuiEvent::Show {
                circuit: self.submit_target(),
                message: crate::domain::ui_port::Message::Note(kind, text),
            }),
            TuiEvent::Notice(text) => self.apply_notice_event(text),
            TuiEvent::Shutdown => self.should_quit = true,
            TuiEvent::ResetQuitRequest => self.quit_requested = false,
            // Handled directly by the terminal runner loop before dispatch, or unknown circuit.
            _ => {}
        }
    }
}

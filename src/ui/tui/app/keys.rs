use super::super::input::{EditStyle, InputAction, ViMode};
use super::super::modal::ModalOutcome;
use super::types::{AppCommand, TuiApp};
use crate::ui::mascot;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use std::time::Instant;

impl TuiApp {
    /// Intercepts `:tab ...` (and `:t`, `:to`, `:tc`, `:tn`, `:tp`) commands in CHAT mode so
    /// tab operations execute immediately even when the current chat tab is streaming a reply.
    fn try_handle_tab_command(&mut self, line: &str) -> Option<AppCommand> {
        if self.status.is_dev {
            return None;
        }
        let trimmed = line.trim();
        let (cmd, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((c, r)) => (c, r.trim()),
            None => (trimmed, ""),
        };
        let rest = match crate::domain::commands::catalog::canonical_command(cmd) {
            ":tab" => rest,
            ":tab new" => {
                if rest.is_empty() {
                    "new"
                } else {
                    rest
                }
            }
            ":tab close" => "close",
            ":tab next" => "next",
            ":tab prev" => "prev",
            _ => return None,
        };
        match rest {
            "" | "new" => Some(AppCommand::NewChatTab(None)),
            "close" => {
                if self.chat_tabs.len() <= 1 {
                    self.set_notice("Last chat tab — use :new to reset or :exit to quit");
                    Some(AppCommand::None)
                } else {
                    Some(AppCommand::CloseChatTab(self.active_chat_tab))
                }
            }
            "next" => match self.cycle_chat_tab(1) {
                Some(id) => Some(AppCommand::SelectChatTab(id)),
                None => Some(AppCommand::None),
            },
            "prev" => match self.cycle_chat_tab(-1) {
                Some(id) => Some(AppCommand::SelectChatTab(id)),
                None => Some(AppCommand::None),
            },
            arg => Some(AppCommand::NewChatTab(Some(arg.to_string()))),
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(modal) = &mut self.active_modal else {
            return;
        };
        if modal.is_inline() {
            // Keep conversation / diff preview scrollable while an inline prompt is open.
            let scroll_delta = match (key.code, key.modifiers) {
                (KeyCode::PageUp, _) => {
                    Some(-(self.last_view_height.saturating_sub(2).max(3) as isize))
                }
                (KeyCode::PageDown, _) => {
                    Some(self.last_view_height.saturating_sub(2).max(3) as isize)
                }
                (KeyCode::Up, KeyModifiers::SHIFT) => Some(-3),
                (KeyCode::Down, KeyModifiers::SHIFT) => Some(3),
                _ => None,
            };
            if let Some(delta) = scroll_delta {
                self.scroll_behind_inline_modal(key.code, delta);
                return;
            }
        }
        if modal.handle_key(key) == ModalOutcome::Finished {
            let finished_viewer = modal.is_diff().then_some(modal.circuit);
            self.active_modal = None;
            self.reopen_prompt_circuit = finished_viewer;
            self.promote_waiting_modal();
        }
    }

    fn scroll_behind_inline_modal(&mut self, code: KeyCode, delta: isize) {
        if let Some(diff) = &mut self.diff_preview {
            let step = match code {
                KeyCode::PageUp => -(diff.last_page_h.saturating_sub(2).max(4) as isize),
                KeyCode::PageDown => diff.last_page_h.saturating_sub(2).max(4) as isize,
                _ => delta,
            };
            diff.scroll_by(step);
        } else if delta < 0 {
            self.buffer_mut(self.active).scroll_up((-delta) as usize);
        } else {
            self.buffer_mut(self.active).scroll_down(delta as usize);
        }
    }

    fn handle_plan_overlay_key(&mut self, key: KeyEvent) {
        let page = self.plan_overlay_page_h.saturating_sub(2).max(4);
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _)
            | (KeyCode::Char('q'), KeyModifiers::NONE)
            | (KeyCode::Enter, KeyModifiers::NONE)
            | (KeyCode::Char('p'), KeyModifiers::ALT)
            | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                self.close_plan_overlay();
            }
            (KeyCode::Char('a'), KeyModifiers::ALT) => {
                self.close_plan_overlay();
                if !self.open_next_background_prompt() {
                    self.set_notice("No pending plan or build prompt");
                }
            }
            (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                self.plan_overlay_scroll = self.plan_overlay_scroll.saturating_sub(1);
            }
            (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                self.plan_overlay_scroll =
                    (self.plan_overlay_scroll + 1).min(self.plan_overlay_max_scroll);
            }
            (KeyCode::PageUp, _)
            | (KeyCode::Char('u'), KeyModifiers::CONTROL)
            | (KeyCode::Char('b'), KeyModifiers::NONE) => {
                self.plan_overlay_scroll = self.plan_overlay_scroll.saturating_sub(page);
            }
            (KeyCode::PageDown, _)
            | (KeyCode::Char('d'), KeyModifiers::CONTROL)
            | (KeyCode::Char('f'), KeyModifiers::NONE)
            | (KeyCode::Char(' '), KeyModifiers::NONE) => {
                self.plan_overlay_scroll =
                    (self.plan_overlay_scroll + page).min(self.plan_overlay_max_scroll);
            }
            (KeyCode::Home, _) | (KeyCode::Char('g'), KeyModifiers::NONE) => {
                self.plan_overlay_scroll = 0;
            }
            (KeyCode::End, _) | (KeyCode::Char('G'), _) => {
                self.plan_overlay_scroll = self.plan_overlay_max_scroll;
            }
            _ => {}
        }
    }

    fn handle_tab_shortcut(&mut self, key: KeyEvent) -> Option<AppCommand> {
        match (key.code, key.modifiers) {
            (KeyCode::Char(d @ '1'..='9'), KeyModifiers::ALT) => {
                let idx = (d as u8 - b'1') as usize;
                Some(self.select_tab_by_index_cmd(idx))
            }
            (KeyCode::F(n @ 1..=9), _) => Some(self.select_tab_by_index_cmd((n - 1) as usize)),
            (KeyCode::Tab, KeyModifiers::ALT)
            | (KeyCode::Tab, KeyModifiers::CONTROL)
            | (KeyCode::Char(']'), KeyModifiers::ALT)
            | (KeyCode::PageDown, KeyModifiers::CONTROL) => Some(self.cycle_active_tab(1)),
            (KeyCode::BackTab, KeyModifiers::ALT)
            | (KeyCode::Char('['), KeyModifiers::ALT)
            | (KeyCode::PageUp, KeyModifiers::CONTROL) => Some(self.cycle_active_tab(-1)),
            (KeyCode::Char('n'), KeyModifiers::ALT) => Some(if !self.status.is_dev {
                AppCommand::NewChatTab(None)
            } else {
                AppCommand::None
            }),
            (KeyCode::Char('w'), KeyModifiers::ALT) => Some(if !self.status.is_dev {
                if self.chat_tabs.len() <= 1 {
                    self.set_notice("Last chat tab — use :new to reset or :exit to quit");
                    AppCommand::None
                } else {
                    AppCommand::CloseChatTab(self.active_chat_tab)
                }
            } else {
                AppCommand::None
            }),
            _ => None,
        }
    }

    fn select_tab_by_index_cmd(&mut self, idx: usize) -> AppCommand {
        if self.status.is_dev {
            if let Some(&circuit) = self.visible_code_tabs().get(idx) {
                self.select_circuit(circuit);
            }
            return AppCommand::None;
        }
        self.select_chat_tab_by_index(idx)
            .map_or(AppCommand::None, AppCommand::SelectChatTab)
    }

    fn cycle_active_tab(&mut self, dir: isize) -> AppCommand {
        if self.status.is_dev {
            let tabs = self.visible_code_tabs();
            let cur = tabs.iter().position(|&c| c == self.active).unwrap_or(0);
            let next = if dir >= 0 {
                tabs[(cur + 1) % tabs.len()]
            } else {
                tabs[(cur + tabs.len() - 1) % tabs.len()]
            };
            self.select_circuit(next);
            return AppCommand::None;
        }
        self.cycle_chat_tab(dir)
            .map_or(AppCommand::None, AppCommand::SelectChatTab)
    }

    fn handle_ctrl_c(&mut self) -> AppCommand {
        if self.input.is_vi_command() {
            self.input.cancel_vi_command();
            return AppCommand::None;
        }
        let target = self.submit_target();
        if self.buffer(target).is_active() {
            if let Some(queued) = self.take_active_pending_input()
                && self.input.is_empty()
            {
                self.input.load_text(&queued);
            }
            self.set_active_pending_interrupt(false);
            self.set_notice("Aborting current turn...");
            return AppCommand::Abort;
        }
        if !self.input.is_empty() {
            self.input.clear();
            self.set_notice("Input cleared");
            return AppCommand::None;
        }
        self.set_notice("Press Ctrl+D or type :exit to quit");
        AppCommand::None
    }

    fn toggle_progress_panel(&mut self) {
        if !self.status.is_dev {
            return;
        }
        self.show_progress = !self.show_progress;
        let state = if self.show_progress {
            "shown"
        } else {
            "hidden"
        };
        self.set_notice(format!("Progress panel {state}"));
    }

    fn handle_view_shortcut(&mut self, key: KeyEvent) -> Option<AppCommand> {
        match (key.code, key.modifiers) {
            (KeyCode::Char('s'), KeyModifiers::ALT) => self.toggle_split(),
            (KeyCode::Char('p'), KeyModifiers::ALT) if self.status.is_dev => {
                self.toggle_plan_overlay();
            }
            (KeyCode::Char('p'), KeyModifiers::ALT) => {}
            (KeyCode::Char('b'), KeyModifiers::ALT) => self.toggle_progress_panel(),
            (KeyCode::Char('r'), KeyModifiers::ALT) => {
                self.show_thinking = !self.show_thinking;
                for buf in &mut self.buffers {
                    buf.clear_thinking_fold_overrides();
                }
                for tab in &mut self.chat_tabs {
                    tab.buffer.clear_thinking_fold_overrides();
                }
                let state = if self.show_thinking {
                    "shown"
                } else {
                    "folded"
                };
                self.set_notice(format!("Reasoning {state}"));
            }
            (KeyCode::Char('t'), KeyModifiers::ALT) => {
                self.fold_tools = !self.fold_tools;
                let fold = self.fold_tools;
                for buf in &mut self.buffers {
                    buf.set_all_tools_folded(fold);
                }
                for tab in &mut self.chat_tabs {
                    tab.buffer.set_all_tools_folded(fold);
                }
                let state = if self.fold_tools {
                    "folded"
                } else {
                    "expanded"
                };
                self.set_notice(format!("Tools {state}"));
            }
            (KeyCode::Char('f'), KeyModifiers::ALT) => return Some(AppCommand::OpenFiles),
            (KeyCode::Char('a'), KeyModifiers::ALT) => return Some(self.open_prompt_cmd(true)),
            (KeyCode::Char('m'), KeyModifiers::ALT) => {
                self.mouse_enabled = !self.mouse_enabled;
                let msg = if self.mouse_enabled {
                    "Mouse capture ON"
                } else {
                    "Mouse capture OFF (terminal text selection enabled)"
                };
                self.set_notice(msg);
                return Some(AppCommand::ToggleMouse(self.mouse_enabled));
            }
            (KeyCode::PageUp, _) => {
                let step = self.last_view_height.saturating_sub(2).max(3);
                self.buffer_mut(self.active).scroll_up(step);
            }
            (KeyCode::PageDown, _) => {
                let step = self.last_view_height.saturating_sub(2).max(3);
                self.buffer_mut(self.active).scroll_down(step);
            }
            (KeyCode::Up, KeyModifiers::SHIFT) => self.buffer_mut(self.active).scroll_up(3),
            (KeyCode::Down, KeyModifiers::SHIFT) => self.buffer_mut(self.active).scroll_down(3),
            (KeyCode::End, KeyModifiers::ALT) => self.buffer_mut(self.active).scroll_to_bottom(),
            (KeyCode::Home, KeyModifiers::ALT) => {
                self.buffer_mut(self.active).scroll_up(usize::MAX / 4);
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => return Some(self.handle_ctrl_c()),
            _ => return None,
        }
        Some(AppCommand::None)
    }

    fn open_prompt_cmd(&mut self, mention_plan: bool) -> AppCommand {
        let prev_tab = self.active_chat_tab;
        if !self.open_next_background_prompt() {
            let msg = if mention_plan && self.status.is_dev {
                "No pending plan or build prompt"
            } else if mention_plan {
                "No pending background prompt"
            } else {
                "No pending background prompt."
            };
            self.set_notice(msg);
            return AppCommand::None;
        }
        if !self.status.is_dev && self.active_chat_tab != prev_tab {
            return AppCommand::SelectChatTab(self.active_chat_tab);
        }
        AppCommand::None
    }

    fn handle_pending_input_key(&mut self, key: KeyEvent) -> Option<AppCommand> {
        if self.active_pending_input().is_none()
            || !self.input.is_empty()
            || self.input.completion.is_some()
            || self.input.is_vi_command()
        {
            return None;
        }
        let target = self.submit_target();
        if key.code == KeyCode::Enter && key.modifiers == KeyModifiers::NONE {
            if self.buffer(target).is_active() {
                self.set_active_pending_interrupt(true);
                self.set_notice("Interrupting reply to send queued prompt...");
                return Some(AppCommand::Abort);
            }
            if let Some(line) = self.take_ready_pending_input() {
                return Some(AppCommand::Submit(line));
            }
        }
        if key.code == KeyCode::Esc
            && (self.input.style == EditStyle::Emacs || self.input.vi_mode == ViMode::Normal)
            && let Some(queued) = self.take_active_pending_input()
        {
            self.input.load_text(&queued);
            if self.input.style == EditStyle::Vi {
                self.input.vi_mode = ViMode::Insert;
            }
            self.set_notice("Queued prompt moved back to input");
            return Some(AppCommand::None);
        }
        None
    }

    fn handle_submitted_line(&mut self, line: String) -> AppCommand {
        if let Some(cmd) = self.try_handle_tab_command(&line) {
            return cmd;
        }
        if line.trim() == ":answer" {
            return self.open_prompt_cmd(false);
        }
        // `:commands` control the UI/session — never send or queue them as chat messages.
        if crate::domain::commands::parse::parse_command(&line).is_some() {
            return AppCommand::Command(line);
        }
        let target = self.submit_target();
        if self.buffer(target).is_active() {
            self.queue_active_pending_input(line);
            return AppCommand::None;
        }
        self.record_submitted_entry(target, &line);
        self.buffer_mut(target).busy = true;
        AppCommand::Submit(line)
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> AppCommand {
        self.note_activity(Instant::now());
        self.selection = None;
        if self.active_modal.is_some() {
            self.handle_modal_key(key);
            return AppCommand::None;
        }
        self.reopen_prompt_circuit = None;
        if self.status.is_dev && self.plan_overlay_open {
            self.handle_plan_overlay_key(key);
            return AppCommand::None;
        }
        // Global navigation & view shortcuts
        if self.input.completion.is_none()
            && key.code == KeyCode::BackTab
            && !key.modifiers.contains(KeyModifiers::ALT)
            && !key.modifiers.contains(KeyModifiers::CONTROL)
        {
            let next = self.status.auto_mode.next_in(&self.status.auto_modes);
            self.status.auto_mode = next;
            self.set_notice(format!("{} — {}", next.badge(), next.short_description()));
            self.trigger_mascot_speech(mascot::SpeechTrigger::ModeChange, Instant::now());
            return AppCommand::SetAutoMode(next);
        }
        if let Some(cmd) = self
            .handle_tab_shortcut(key)
            .or_else(|| self.handle_view_shortcut(key))
            .or_else(|| self.handle_pending_input_key(key))
        {
            return cmd;
        }
        match self.input.handle_key(key, self.status.flags) {
            InputAction::None => AppCommand::None,
            InputAction::RequestCompletion => AppCommand::Complete,
            InputAction::LiveComplete => AppCommand::LiveComplete,
            InputAction::OpenEditor => AppCommand::OpenEditor,
            InputAction::Quit if self.quit_requested => AppCommand::None,
            InputAction::Quit => {
                self.quit_requested = true;
                AppCommand::Quit
            }
            InputAction::Submit(line) => self.handle_submitted_line(line),
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        self.note_activity(Instant::now());
        if let Some(modal) = &mut self.active_modal {
            modal.handle_paste(text);
        } else {
            self.input.paste(text);
        }
    }
}

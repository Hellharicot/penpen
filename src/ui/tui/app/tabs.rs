use super::super::event::{ChatTabId, CircuitId};
use super::super::modal::ActiveModal;
use super::types::{ChatTab, StatusSnapshot, TuiApp};
use crate::ui::mascot;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

impl TuiApp {
    /// Updates the status snapshot, syncing chat tab titles, restoring split preference
    /// when entering CODE mode, and restoring the active chat tab when returning to CHAT mode.
    pub fn set_status(&mut self, snapshot: StatusSnapshot) {
        let was_dev = self.status.is_dev;
        let is_dev = snapshot.is_dev;
        for (id, title) in &snapshot.chat_tab_titles {
            if let Some(tab) = self.chat_tab_mut(*id) {
                tab.title = title.clone();
            }
        }
        self.status = snapshot;
        if !is_dev {
            self.active = CircuitId::Chat(self.active_chat_tab);
            self.split = false;
        } else if !was_dev {
            self.active = CircuitId::Design;
            self.split = self.split_pref;
        } else if self.active == CircuitId::Review && !self.status.reviews_enabled {
            self.active = CircuitId::Design;
        }
    }

    pub fn select_circuit(&mut self, circuit: CircuitId) {
        if let CircuitId::Chat(id) = circuit {
            self.select_chat_tab(id);
            return;
        }
        if !self.status.is_dev {
            return;
        }
        if circuit == CircuitId::Review && !self.status.reviews_enabled {
            return;
        }
        self.active = circuit;
        self.reopen_prompt_circuit = None;
        self.buffers[circuit.index()].mark_read();
        if self.active_modal.is_none() && self.has_queued_prompt_for(circuit) {
            self.open_next_prompt(Some(circuit));
        }
    }

    /// Adds a new chat tab (ignoring duplicate IDs) and optionally switches focus to it.
    pub fn add_chat_tab(&mut self, id: ChatTabId, title: impl Into<String>, select: bool) {
        if !self.chat_tabs.iter().any(|t| t.id == id) {
            self.chat_tabs
                .push(ChatTab::new(id, title, self.fold_tools));
        }
        if select {
            self.select_chat_tab(id);
        }
    }

    /// Switches to chat tab `id`, saving and restoring unsent input drafts per tab.
    pub fn select_chat_tab(&mut self, id: ChatTabId) -> bool {
        if !self.chat_tabs.iter().any(|t| t.id == id) {
            return false;
        }
        if self.active_chat_tab != id {
            let current_draft = self.input.text();
            if let Some(cur) = self.chat_tab_mut(self.active_chat_tab) {
                cur.input_draft = current_draft;
            }
            self.active_chat_tab = id;
            let next_draft = self
                .chat_tab(id)
                .map(|t| t.input_draft.clone())
                .unwrap_or_default();
            self.input.cancel_vi_command();
            self.input.completion = None;
            self.input.clear();
            if !next_draft.is_empty() {
                self.input.load_text(&next_draft);
            }
        }
        if !self.status.is_dev {
            self.active = CircuitId::Chat(id);
        }
        if let Some(tab) = self.chat_tab_mut(id) {
            tab.buffer.mark_read();
        }
        self.selection = None;
        self.reopen_prompt_circuit = None;
        let circuit = CircuitId::Chat(id);
        if !self.status.is_dev && self.active_modal.is_none() && self.has_queued_prompt_for(circuit)
        {
            self.open_next_prompt(Some(circuit));
        }
        true
    }

    /// Removes chat tab `id`, cancelling any prompts for it and focusing a neighbor if needed.
    pub fn remove_chat_tab(&mut self, id: ChatTabId) -> Option<ChatTabId> {
        if self.chat_tabs.len() <= 1 {
            return None;
        }
        let pos = self.chat_tabs.iter().position(|t| t.id == id)?;
        self.cancel_prompts_for(CircuitId::Chat(id));
        self.chat_tabs.remove(pos);
        if self.active_chat_tab == id {
            let next_idx = pos.saturating_sub(1).min(self.chat_tabs.len() - 1);
            let next_id = self.chat_tabs[next_idx].id;
            self.active_chat_tab = next_id;
            let next_draft = self.chat_tabs[next_idx].input_draft.clone();
            self.input.cancel_vi_command();
            self.input.completion = None;
            self.input.clear();
            if !next_draft.is_empty() {
                self.input.load_text(&next_draft);
            }
            if !self.status.is_dev {
                self.active = CircuitId::Chat(next_id);
            }
            self.chat_tabs[next_idx].buffer.mark_read();
            self.selection = None;
            let circuit = CircuitId::Chat(next_id);
            if !self.status.is_dev
                && self.active_modal.is_none()
                && self.has_queued_prompt_for(circuit)
            {
                self.open_next_prompt(Some(circuit));
            }
        }
        Some(self.active_chat_tab)
    }

    pub fn select_chat_tab_by_index(&mut self, index: usize) -> Option<ChatTabId> {
        let id = self.chat_tabs.get(index)?.id;
        self.select_chat_tab(id).then_some(id)
    }

    pub fn cycle_chat_tab(&mut self, delta: isize) -> Option<ChatTabId> {
        let len = self.chat_tabs.len();
        if len <= 1 {
            return None;
        }
        let cur = self
            .chat_tabs
            .iter()
            .position(|t| t.id == self.active_chat_tab)
            .unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(len as isize) as usize;
        let id = self.chat_tabs[next].id;
        self.select_chat_tab(id).then_some(id)
    }

    pub(super) fn cancel_prompts_for(&mut self, circuit: CircuitId) {
        if self
            .active_modal
            .as_ref()
            .is_some_and(|m| m.circuit == circuit)
            && let Some(modal) = self.active_modal.take()
        {
            modal.cancel();
        }
        if self.reopen_prompt_circuit == Some(circuit) {
            self.reopen_prompt_circuit = None;
        }
        let mut kept = VecDeque::new();
        while let Some(queued) = self.queued_prompts.pop_front() {
            if queued.circuit == circuit {
                queued.request.cancel();
            } else {
                kept.push_back(queued);
            }
        }
        self.queued_prompts = kept;
        self.promote_waiting_modal();
    }

    pub fn open_plan_overlay(&mut self) {
        if !self.status.is_dev {
            return;
        }
        self.plan_overlay_open = true;
        self.plan_overlay_scroll = 0;
        self.selection = None;
    }

    pub fn close_plan_overlay(&mut self) {
        self.plan_overlay_open = false;
    }

    pub fn toggle_plan_overlay(&mut self) {
        if self.plan_overlay_open {
            self.close_plan_overlay();
        } else {
            self.open_plan_overlay();
        }
    }

    pub fn toggle_split(&mut self) {
        if !self.status.is_dev {
            self.split = false;
            return;
        }
        self.split = !self.split;
        self.split_pref = self.split;
        if self.split {
            for buf in &mut self.buffers {
                buf.mark_read();
            }
        }
    }

    pub fn set_notice(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    pub fn active_notice(&self) -> Option<&str> {
        self.notice
            .as_ref()
            .and_then(|(text, at)| (at.elapsed() < Duration::from_secs(4)).then_some(text.as_str()))
    }

    fn is_background_prompt_circuit(&self, circuit: CircuitId) -> bool {
        if self.status.is_dev {
            circuit.is_background()
        } else {
            !self.is_visible(circuit)
        }
    }

    pub fn first_queued_background_prompt(&self) -> Option<(CircuitId, &str)> {
        self.queued_prompts
            .iter()
            .find(|q| self.is_background_prompt_circuit(q.circuit))
            .map(|q| (q.circuit, q.request.title()))
    }

    pub fn open_next_background_prompt(&mut self) -> bool {
        let prefer = if self.status.is_dev
            && self.active.is_background()
            && self.has_queued_prompt_for(self.active)
        {
            Some(self.active)
        } else {
            self.queued_prompts
                .iter()
                .find(|q| self.is_background_prompt_circuit(q.circuit))
                .map(|q| q.circuit)
        };
        let Some(target) = prefer else {
            return false;
        };
        if let CircuitId::Chat(id) = target
            && !self.status.is_dev
        {
            self.select_chat_tab(id);
            if self.active_modal.is_some() {
                return true;
            }
        }
        self.open_next_prompt(Some(target))
    }

    pub fn open_next_prompt(&mut self, prefer: Option<CircuitId>) -> bool {
        if self.active_modal.is_some() {
            return true;
        }
        let pos = prefer
            .and_then(|wanted| self.queued_prompts.iter().position(|q| q.circuit == wanted))
            .or_else(|| (!self.queued_prompts.is_empty()).then_some(0));
        if let Some(idx) = pos
            && let Some(queued) = self.queued_prompts.remove(idx)
        {
            self.active_modal = Some(ActiveModal::from_request(queued.circuit, queued.request));
            self.trigger_mascot_speech(mascot::SpeechTrigger::Asking, Instant::now());
            return true;
        }
        false
    }

    pub(super) fn promote_waiting_modal(&mut self) {
        if self.active_modal.is_some() {
            return;
        }
        if let Some(pos) = self
            .queued_prompts
            .iter()
            .position(|q| q.global || q.request.is_overlay_viewer())
        {
            if let Some(queued) = self.queued_prompts.remove(pos) {
                self.active_modal = Some(ActiveModal::from_request(queued.circuit, queued.request));
                self.trigger_mascot_speech(mascot::SpeechTrigger::Asking, Instant::now());
            }
            return;
        }
        let fg = self.submit_target();
        if self.has_queued_prompt_for(fg) {
            self.open_next_prompt(Some(fg));
            return;
        }
        if self.has_queued_prompt_for(CircuitId::Design) {
            self.open_next_prompt(Some(CircuitId::Design));
            return;
        }
        for circuit in [CircuitId::Plan, CircuitId::Build, CircuitId::Review] {
            if self.is_visible(circuit) && self.has_queued_prompt_for(circuit) {
                self.open_next_prompt(Some(circuit));
                return;
            }
        }
    }

    pub fn cancel_all_prompts(&mut self) {
        if let Some(modal) = self.active_modal.take() {
            modal.cancel();
        }
        while let Some(queued) = self.queued_prompts.pop_front() {
            queued.request.cancel();
        }
    }
}

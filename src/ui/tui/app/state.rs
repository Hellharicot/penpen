use super::super::buffer::CircuitBuffer;
use super::super::event::{ChatTabId, CircuitId, FIRST_CHAT_TAB};
use super::super::input::{EditStyle, InputBox};
use super::grid::ScreenGrid;
use super::types::{ChatTab, DisplayPrefs, LayoutRegions, StatusSnapshot, TuiApp};
use crate::ui::mascot;

use std::collections::VecDeque;
use std::time::Instant;

impl TuiApp {
    pub fn new(edit_style: EditStyle, show_thinking: bool, mouse_enabled: bool) -> Self {
        let now = Instant::now();
        Self {
            buffers: std::array::from_fn(|_| CircuitBuffer::default()),
            chat_tabs: vec![ChatTab::new(FIRST_CHAT_TAB, "Chat", false)],
            active_chat_tab: FIRST_CHAT_TAB,
            active: CircuitId::Chat(FIRST_CHAT_TAB),
            split: false,
            split_pref: false,
            show_progress: true,
            show_thinking,
            fold_tools: false,
            mouse_enabled,
            input: InputBox::new(edit_style),
            active_modal: None,
            queued_prompts: VecDeque::new(),
            reopen_prompt_circuit: None,
            diff_preview: None,
            status: StatusSnapshot::default(),
            regions: LayoutRegions::default(),
            blink: mascot::BlinkSchedule::new(now),
            idle: mascot::IdleSchedule::new(now),
            walk: mascot::WalkSchedule::new(now),
            celebrate_style: mascot::CelebrateStyle::default(),
            mascot_offset: 0,
            speech: None,
            walking_since: None,
            celebrate_since: None,
            wakeup_since: None,
            last_activity: now,
            next_idle_quip_at: None,
            pending_input: None,
            pending_interrupt_requested: false,
            notice: None,
            selection: None,
            last_drag_scroll: None,
            screen_grid: ScreenGrid::default(),
            last_click: None,
            progress_scroll: 0,
            progress_max_scroll: 0,
            plan_overlay_open: false,
            plan_overlay_scroll: 0,
            plan_overlay_max_scroll: 0,
            plan_overlay_page_h: 12,
            quit_requested: false,
            should_quit: false,
            last_view_height: 20,
            extract_at_mentions: std::sync::Arc::new(|_| Vec::new()),
        }
    }

    /// Applies persisted display preferences to the app and all circuit/chat buffers.
    pub fn apply_display_prefs(&mut self, prefs: DisplayPrefs) {
        self.show_thinking = prefs.show_thinking;
        self.fold_tools = !prefs.show_tools;
        let fold = self.fold_tools;
        for buf in &mut self.buffers {
            buf.set_all_tools_folded(fold);
        }
        for tab in &mut self.chat_tabs {
            tab.buffer.set_all_tools_folded(fold);
        }
        self.show_progress = prefs.show_progress;
        self.split_pref = prefs.split;
        if self.status.is_dev {
            self.split = prefs.split;
        }
        self.mouse_enabled = prefs.mouse;
    }

    /// Snapshot of user-toggled display preferences for change detection and persistence.
    pub fn display_prefs(&self) -> DisplayPrefs {
        DisplayPrefs {
            show_thinking: self.show_thinking,
            show_tools: !self.fold_tools,
            show_progress: self.show_progress,
            split: self.split_pref,
            mouse: self.mouse_enabled,
        }
    }

    pub fn has_circuit(&self, circuit: CircuitId) -> bool {
        match circuit {
            CircuitId::Chat(id) => self.chat_tabs.iter().any(|t| t.id == id),
            _ => true,
        }
    }

    pub fn chat_tab(&self, id: ChatTabId) -> Option<&ChatTab> {
        self.chat_tabs.iter().find(|t| t.id == id)
    }

    pub fn chat_tab_mut(&mut self, id: ChatTabId) -> Option<&mut ChatTab> {
        self.chat_tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn chat_tab_display_title(&self, id: ChatTabId) -> String {
        if let Some((idx, tab)) = self.chat_tabs.iter().enumerate().find(|(_, t)| t.id == id) {
            if tab.title != "Chat" {
                return tab.title.clone();
            }
            if self.chat_tabs.len() > 1 {
                return format!("Chat {}", idx + 1);
            }
            return "Chat".to_string();
        }
        "Chat".to_string()
    }

    pub fn circuit_display_label(&self, circuit: CircuitId) -> String {
        match circuit {
            CircuitId::Chat(id) => self.chat_tab_display_title(id),
            other => other.label().to_string(),
        }
    }

    pub fn submit_target(&self) -> CircuitId {
        if self.status.is_dev {
            CircuitId::Design
        } else {
            CircuitId::Chat(self.active_chat_tab)
        }
    }

    pub fn active_pending_input(&self) -> Option<&str> {
        if self.status.is_dev {
            self.pending_input.as_deref()
        } else {
            self.chat_tab(self.active_chat_tab)
                .and_then(|t| t.pending_input.as_deref())
        }
    }

    pub fn active_pending_interrupt_requested(&self) -> bool {
        if self.status.is_dev {
            self.pending_interrupt_requested
        } else {
            self.chat_tab(self.active_chat_tab)
                .is_some_and(|t| t.pending_interrupt_requested)
        }
    }

    pub(super) fn take_active_pending_input(&mut self) -> Option<String> {
        if self.status.is_dev {
            self.pending_interrupt_requested = false;
            self.pending_input.take()
        } else if let Some(tab) = self.chat_tab_mut(self.active_chat_tab) {
            tab.pending_interrupt_requested = false;
            tab.pending_input.take()
        } else {
            None
        }
    }

    pub(super) fn set_active_pending_interrupt(&mut self, value: bool) {
        if self.status.is_dev {
            self.pending_interrupt_requested = value;
        } else if let Some(tab) = self.chat_tab_mut(self.active_chat_tab) {
            tab.pending_interrupt_requested = value;
        }
    }

    pub(super) fn queue_active_pending_input(&mut self, line: String) {
        let (slot, flag) = if self.status.is_dev {
            (
                &mut self.pending_input,
                &mut self.pending_interrupt_requested,
            )
        } else if let Some(tab) = self.chat_tab_mut(self.active_chat_tab) {
            (&mut tab.pending_input, &mut tab.pending_interrupt_requested)
        } else {
            return;
        };
        match slot {
            Some(existing) => {
                existing.push('\n');
                existing.push_str(&line);
            }
            None => *slot = Some(line),
        }
        *flag = false;
    }

    pub fn buffer(&self, circuit: CircuitId) -> &CircuitBuffer {
        match circuit {
            CircuitId::Chat(id) => self
                .chat_tabs
                .iter()
                .find(|t| t.id == id)
                .map(|t| &t.buffer)
                .unwrap_or(&self.chat_tabs[0].buffer),
            _ => &self.buffers[circuit.index()],
        }
    }

    pub fn buffer_mut(&mut self, circuit: CircuitId) -> &mut CircuitBuffer {
        match circuit {
            CircuitId::Chat(id) => {
                let idx = self.chat_tabs.iter().position(|t| t.id == id).unwrap_or(0);
                &mut self.chat_tabs[idx].buffer
            }
            _ => &mut self.buffers[circuit.index()],
        }
    }

    /// The visible CODE-mode tabs in display order (`Spec`, `Plan`, `Build`, and `Review`
    /// when review is enabled).
    pub fn visible_code_tabs(&self) -> Vec<CircuitId> {
        if self.status.reviews_enabled {
            vec![
                CircuitId::Design,
                CircuitId::Plan,
                CircuitId::Build,
                CircuitId::Review,
            ]
        } else {
            vec![CircuitId::Design, CircuitId::Plan, CircuitId::Build]
        }
    }

    /// Which CODE-mode panes are drawn side by side in split mode (`Alt+S`), following
    /// `code.split`, filtering out `Review` when reviews are disabled, and adapting to
    /// narrow terminals while keeping the configured order.
    pub fn split_panes(&self, terminal_width: u16) -> Vec<CircuitId> {
        let mut panes: Vec<CircuitId> = self
            .status
            .code_split
            .iter()
            .copied()
            .map(CircuitId::from)
            .filter(|c| *c != CircuitId::Review || self.status.reviews_enabled)
            .collect();
        if panes.is_empty() {
            panes = vec![CircuitId::Design, CircuitId::Build];
        }
        let max_panes = (terminal_width / 40).max(2) as usize;
        if panes.len() <= max_panes {
            return panes;
        }
        // Keep the first configured pane as anchor and pick the most relevant remaining panes
        // (active > running > queued prompt > configured order), restoring configured order.
        let mut scored: Vec<(usize, u8)> = panes
            .iter()
            .enumerate()
            .skip(1)
            .map(|(idx, &c)| {
                let running = (c == CircuitId::Plan && self.status.plan_running)
                    || (c == CircuitId::Build && self.status.build_running)
                    || (c == CircuitId::Review && self.status.review_running);
                let score = if c == self.active {
                    3
                } else if running {
                    2
                } else if self.queued_prompt_count(c) > 0 {
                    1
                } else {
                    0
                };
                (idx, score)
            })
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut chosen: Vec<usize> = std::iter::once(0)
            .chain(scored.into_iter().take(max_panes - 1).map(|(idx, _)| idx))
            .collect();
        chosen.sort_unstable();
        chosen.into_iter().map(|idx| panes[idx]).collect()
    }

    pub fn is_visible(&self, circuit: CircuitId) -> bool {
        if !self.status.is_dev {
            return circuit == CircuitId::Chat(self.active_chat_tab);
        }
        if circuit.is_chat() {
            return false;
        }
        if !self.split {
            return self.active == circuit;
        }
        let any_drawn = self.regions.pane_rects.iter().any(|r| r.width > 0);
        if any_drawn {
            self.regions.pane_rects[circuit.index()].width > 0
        } else {
            true
        }
    }

    pub fn queued_prompt_count(&self, circuit: CircuitId) -> usize {
        self.queued_prompts
            .iter()
            .filter(|q| q.circuit == circuit)
            .count()
    }

    pub(super) fn has_queued_prompt_for(&self, circuit: CircuitId) -> bool {
        self.queued_prompts.iter().any(|q| q.circuit == circuit)
    }
}

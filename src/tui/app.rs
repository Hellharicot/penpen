//! Pure state machine of the Ratatui UI: circuits, tabs, split view, modals,
//! input box, status bar snapshot, and mouse/keyboard routing.
use super::buffer::CircuitBuffer;
use super::event::{CircuitId, PromptRequest, TuiEvent};
use super::input::{EditStyle, InputAction, InputBox, ViMode};
use super::modal::{ActiveModal, ModalOutcome};
use crate::chat::StateFlags;
use crate::config::settings::{AutoMode, StatusSegment};
use crate::utils::mascot;
use crate::utils::style::Palette;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCommand {
    None,
    Submit(String),
    Complete,
    OpenEditor,
    Abort,
    Quit,
    ToggleMouse(bool),
    SetAutoMode(AutoMode),
    Copy(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotPose {
    Still(mascot::Eye),
    Idle(Duration),
    Asking(mascot::Eye),
    Walking(Duration, mascot::Eye),
    Celebrate(Duration),
}

#[derive(Debug, Clone)]
pub struct DiffPreview {
    pub circuit: CircuitId,
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: usize,
    pub last_page_h: usize,
}

impl DiffPreview {
    pub fn scroll_by(&mut self, delta: isize) {
        let max_scroll = self.lines.len().saturating_sub(self.last_page_h);
        if delta < 0 {
            self.scroll = self.scroll.saturating_sub(delta.unsigned_abs());
        } else {
            self.scroll = (self.scroll + delta as usize).min(max_scroll);
        }
    }
}


/// Mouse drag text selection within a single pane or diff window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub bounds: Rect,
    pub start: (u16, u16),
    pub end: (u16, u16),
    pub active: bool,
    pub dragging: bool,
}

impl TextSelection {
    /// Returns `((start_col, start_row), (end_col, end_row))` in reading order.
    pub fn ordered(&self) -> ((u16, u16), (u16, u16)) {
        if (self.start.1, self.start.0) <= (self.end.1, self.end.0) {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    pub fn contains_cell(&self, col: u16, row: u16) -> bool {
        if !self.active || !contains(self.bounds, col, row) {
            return false;
        }
        let ((sc, sr), (ec, er)) = self.ordered();
        if row < sr || row > er {
            return false;
        }
        let left = if row == sr { sc } else { self.bounds.x };
        let right = if row == er {
            ec
        } else {
            self.bounds.x + self.bounds.width.saturating_sub(1)
        };
        col >= left && col <= right
    }
}

/// Snapshot of the last drawn terminal cells so mouse selection extracts exact visible text.
#[derive(Debug, Default, Clone)]
pub struct ScreenGrid {
    pub width: u16,
    pub height: u16,
    pub cells: Vec<String>,
}

impl ScreenGrid {
    pub fn cell(&self, col: u16, row: u16) -> &str {
        if col >= self.width || row >= self.height {
            return "";
        }
        let idx = (row as usize) * (self.width as usize) + (col as usize);
        self.cells.get(idx).map(String::as_str).unwrap_or("")
    }

    pub fn extract(&self, sel: &TextSelection) -> String {
        if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 {
            return String::new();
        }
        let ((sc, sr), (ec, er)) = sel.ordered();
        let b_left = sel.bounds.x;
        let b_right = sel.bounds.x + sel.bounds.width.saturating_sub(1);
        let b_top = sel.bounds.y;
        let b_bottom = sel.bounds.y + sel.bounds.height.saturating_sub(1);
        let sr = sr.clamp(b_top, b_bottom);
        let er = er.clamp(b_top, b_bottom);
        let mut lines = Vec::with_capacity((er - sr + 1) as usize);
        for row in sr..=er {
            let c0 = if row == sr { sc.clamp(b_left, b_right) } else { b_left };
            let c1 = if row == er { ec.clamp(b_left, b_right) } else { b_right };
            let mut line = String::new();
            for col in c0..=c1 {
                line.push_str(self.cell(col, row));
            }
            lines.push(line.trim_end().to_string());
        }
        lines.join("\n")
    }

    pub fn word_bounds_at(&self, bounds: Rect, col: u16, row: u16) -> Option<(u16, u16)> {
        if !contains(bounds, col, row) {
            return None;
        }
        let is_word = |c: u16| {
            let sym = self.cell(c, row);
            !sym.is_empty() && !sym.chars().all(char::is_whitespace)
        };
        if !is_word(col) {
            return None;
        }
        let min_c = bounds.x;
        let max_c = bounds.x + bounds.width.saturating_sub(1);
        let mut left = col;
        while left > min_c && is_word(left - 1) {
            left -= 1;
        }
        let mut right = col;
        while right < max_c && is_word(right + 1) {
            right += 1;
        }
        Some((left, right))
    }
}

#[derive(Debug, Clone)]
pub struct StatusSnapshot {
    pub segments: Vec<(String, StatusSegment)>,
    pub style: String,
    pub palette: Palette,
    pub color: bool,
    pub flags: StateFlags,
    pub is_dev: bool,
    pub build_running: bool,
    pub auto_mode: AutoMode,
    pub auto_modes: Vec<AutoMode>,
    pub mascot_speech_chance: u8,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            segments: Vec::new(),
            style: "blocks".into(),
            palette: Palette::default(),
            color: true,
            flags: StateFlags::empty(),
            is_dev: false,
            build_running: false,
            auto_mode: AutoMode::Normal,
            auto_modes: AutoMode::DEFAULT_CYCLE.to_vec(),
            mascot_speech_chance: crate::config::settings::DEFAULT_MASCOT_SPEECH_CHANCE,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LayoutRegions {
    pub tab_design: Rect,
    pub tab_build: Rect,
    pub btn_split: Rect,
    pub btn_think: Rect,
    pub btn_tools: Rect,
    pub btn_mouse: Rect,
    pub prompt_banner: Rect,
    pub pending_bar: Rect,
    pub diff_window: Rect,
    pub diff_inner: Rect,
    pub pane_primary: Rect,
    pub pane_primary_inner: Rect,
    pub pane_secondary: Rect,
    pub pane_secondary_inner: Rect,
}

pub struct TuiApp {
    pub buffers: [CircuitBuffer; 2],
    pub active: CircuitId,
    pub split: bool,
    pub show_thinking: bool,
    pub fold_tools: bool,
    pub mouse_enabled: bool,
    pub input: InputBox,
    pub active_modal: Option<ActiveModal>,
    pub queued_prompts: VecDeque<(CircuitId, PromptRequest)>,
    pub diff_preview: Option<DiffPreview>,
    pub status: StatusSnapshot,
    pub regions: LayoutRegions,
    pub blink: mascot::BlinkSchedule,
    pub speech: Option<mascot::SpeechBubble>,
    pub walking_since: Option<Instant>,
    pub celebrate_since: Option<Instant>,
    pub last_activity: Instant,
    pub last_idle_quip: Option<Instant>,
    pub pending_input: Option<String>,
    pub pending_interrupt_requested: bool,
    pub notice: Option<(String, Instant)>,
    pub selection: Option<TextSelection>,
    pub screen_grid: ScreenGrid,
    last_click: Option<(Instant, u16, u16)>,
    pub quit_requested: bool,
    pub should_quit: bool,
    pub last_view_height: usize,
}

impl TuiApp {
    pub fn new(edit_style: EditStyle, show_thinking: bool, mouse_enabled: bool) -> Self {
        let now = Instant::now();
        Self {
            buffers: [CircuitBuffer::default(), CircuitBuffer::default()],
            active: CircuitId::Design,
            split: false,
            show_thinking,
            fold_tools: false,
            mouse_enabled,
            input: InputBox::new(edit_style),
            active_modal: None,
            queued_prompts: VecDeque::new(),
            diff_preview: None,
            status: StatusSnapshot::default(),
            regions: LayoutRegions::default(),
            blink: mascot::BlinkSchedule::new(now),
            speech: None,
            walking_since: None,
            celebrate_since: None,
            last_activity: now,
            last_idle_quip: None,
            pending_input: None,
            pending_interrupt_requested: false,
            notice: None,
            selection: None,
            screen_grid: ScreenGrid::default(),
            last_click: None,
            quit_requested: false,
            should_quit: false,
            last_view_height: 20,
        }
    }

    pub fn buffer(&self, circuit: CircuitId) -> &CircuitBuffer {
        &self.buffers[circuit.index()]
    }

    pub fn buffer_mut(&mut self, circuit: CircuitId) -> &mut CircuitBuffer {
        &mut self.buffers[circuit.index()]
    }

    pub fn is_visible(&self, circuit: CircuitId) -> bool {
        self.split || self.active == circuit
    }

    pub fn is_mascot_walking(&self) -> bool {
        self.buffer(CircuitId::Design).is_active()
            || self.buffer(CircuitId::Build).spinner.is_some()
            || self.status.build_running
    }

    pub fn is_mascot_asking(&self) -> bool {
        self.active_modal.is_some()
            || (!self.queued_prompts.is_empty() && !self.buffer(CircuitId::Design).is_active())
            || (!self.is_mascot_walking() && mascot::mood() == mascot::Eye::Surprised)
    }

    pub fn note_activity(&mut self, now: Instant) {
        self.last_activity = now;
        self.last_idle_quip = None;
    }

    pub fn trigger_mascot_speech(&mut self, trigger: mascot::SpeechTrigger, now: Instant) {
        if let Some(text) = mascot::maybe_pick_speech(trigger, self.status.mascot_speech_chance) {
            self.speech = Some(mascot::SpeechBubble::new(text, now));
        }
    }

    pub fn update_mascot_state(&mut self, now: Instant) -> MascotPose {
        if self.speech.as_ref().is_some_and(|s| s.is_expired(now)) {
            self.speech = None;
        }
        if self.is_mascot_asking() {
            self.celebrate_since = None;
            let eye = self.blink.eye_at(now, mascot::Eye::Open);
            return MascotPose::Asking(eye);
        }
        if self.is_mascot_walking() {
            self.celebrate_since = None;
            let started_walking = self.walking_since.is_none();
            let since = *self.walking_since.get_or_insert(now);
            if started_walking {
                self.trigger_mascot_speech(mascot::SpeechTrigger::Thinking, now);
            }
            let eye = self.blink.eye_at(now, mascot::Eye::Open);
            return MascotPose::Walking(now.saturating_duration_since(since), eye);
        }
        if let Some(since) = self.walking_since.take() {
            let walked = now.saturating_duration_since(since);
            if walked >= Duration::from_millis(150) && mascot::mood() != mascot::Eye::KnockedOut {
                self.celebrate_since = Some(now);
                self.trigger_mascot_speech(mascot::SpeechTrigger::Celebrate, now);
            }
        }
        if let Some(since) = self.celebrate_since {
            let elapsed = now.saturating_duration_since(since);
            if elapsed < mascot::CELEBRATE_DURATION {
                return MascotPose::Celebrate(elapsed);
            }
            self.celebrate_since = None;
        }
        let idle_elapsed = now.saturating_duration_since(self.last_activity);
        if idle_elapsed >= mascot::IDLE_FIRST_DELAY {
            let due_quip = self.speech.is_none()
                && self
                    .last_idle_quip
                    .is_none_or(|last| now.saturating_duration_since(last) >= mascot::IDLE_QUIP_INTERVAL);
            if due_quip {
                self.last_idle_quip = Some(now);
                self.trigger_mascot_speech(mascot::SpeechTrigger::Idle, now);
            }
            return MascotPose::Idle(idle_elapsed);
        }
        let mood = mascot::mood();
        let eye = self.blink.eye_at(now, mood);
        MascotPose::Still(eye)
    }

    fn record_submitted_entry(&mut self, line: &str) {
        self.speech = None;
        self.active = CircuitId::Design;
        if line.trim_start().starts_with(':') {
            self.buffer_mut(CircuitId::Design).push_command(line.to_string());
        } else {
            self.buffer_mut(CircuitId::Design).push_user(line.to_string());
        }
    }

    /// Dispatches any queued prompt once the Design turn finishes.
    pub fn take_ready_pending_input(&mut self) -> Option<String> {
        if self.buffer(CircuitId::Design).is_active() {
            return None;
        }
        let line = self.pending_input.take()?;
        self.pending_interrupt_requested = false;
        self.record_submitted_entry(&line);
        self.buffer_mut(CircuitId::Design).busy = true;
        Some(line)
    }

    pub fn select_circuit(&mut self, circuit: CircuitId) {
        self.active = circuit;
        self.buffers[circuit.index()].mark_read();
        if self.active_modal.is_none() && self.has_queued_prompt_for(circuit) {
            self.open_next_prompt(Some(circuit));
        }
    }

    pub fn toggle_split(&mut self) {
        self.split = !self.split;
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
        self.notice.as_ref().and_then(|(text, at)| {
            (at.elapsed() < Duration::from_secs(4)).then_some(text.as_str())
        })
    }

    pub fn queued_prompt_count(&self, circuit: CircuitId) -> usize {
        self.queued_prompts
            .iter()
            .filter(|(c, _)| *c == circuit)
            .count()
    }

    pub fn first_queued_build_title(&self) -> Option<&str> {
        self.queued_prompts
            .iter()
            .find(|(c, _)| *c == CircuitId::Build)
            .map(|(_, req)| req.title())
    }

    fn has_queued_prompt_for(&self, circuit: CircuitId) -> bool {
        self.queued_prompts.iter().any(|(c, _)| *c == circuit)
    }

    pub fn open_next_prompt(&mut self, prefer: Option<CircuitId>) -> bool {
        if self.active_modal.is_some() {
            return true;
        }
        let pos = prefer
            .and_then(|wanted| self.queued_prompts.iter().position(|(c, _)| *c == wanted))
            .or_else(|| (!self.queued_prompts.is_empty()).then_some(0));
        if let Some(idx) = pos
            && let Some((circuit, request)) = self.queued_prompts.remove(idx)
        {
            self.active_modal = Some(ActiveModal::from_request(circuit, request));
            self.trigger_mascot_speech(mascot::SpeechTrigger::Asking, Instant::now());
            return true;
        }
        false
    }

    pub fn apply_event(&mut self, event: TuiEvent) {
        self.note_activity(Instant::now());
        match event {
            TuiEvent::UserMessage { circuit, text } => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_user(text);
                buf.bump_unread(visible);
            }
            TuiEvent::Busy { circuit, busy } => {
                let buf = self.buffer_mut(circuit);
                buf.busy = busy;
                if !busy {
                    buf.spinner = None;
                    buf.stream_end();
                }
            }
            TuiEvent::Show { circuit, message } => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_message(message);
                buf.bump_unread(visible);
            }
            TuiEvent::StyledLines { circuit, lines } => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_styled(lines);
                buf.bump_unread(visible);
            }
            TuiEvent::StreamStart { circuit } => {
                self.buffer_mut(circuit).stream_start();
            }
            TuiEvent::StreamChunk { circuit, chunk } => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.stream_chunk(chunk);
                buf.bump_unread(visible);
            }
            TuiEvent::StreamEnd { circuit } => {
                self.buffer_mut(circuit).stream_end();
            }
            TuiEvent::Spinner { circuit, message } => {
                self.buffer_mut(circuit).set_spinner(message);
            }
            TuiEvent::Step { circuit, text } => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_step(text);
                buf.bump_unread(visible);
            }
            TuiEvent::StartLine { circuit } => {
                self.buffer_mut(circuit).start_line();
            }
            TuiEvent::Error { circuit, text } => {
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_error(text);
                buf.bump_unread(visible);
                self.trigger_mascot_speech(mascot::SpeechTrigger::Error, Instant::now());
            }
            TuiEvent::Prompt { circuit, request } => {
                let immediate = self.active_modal.is_none()
                    && (circuit == CircuitId::Design || self.is_visible(circuit));
                if immediate {
                    self.active_modal = Some(ActiveModal::from_request(circuit, request));
                    self.trigger_mascot_speech(mascot::SpeechTrigger::Asking, Instant::now());
                } else {
                    self.queued_prompts.push_back((circuit, request));
                }
            }
            TuiEvent::CancelPrompts { circuit } => {
                if self
                    .active_modal
                    .as_ref()
                    .is_some_and(|m| m.circuit == circuit)
                    && let Some(modal) = self.active_modal.take()
                {
                    modal.cancel();
                }
                let mut kept = VecDeque::new();
                while let Some((c, req)) = self.queued_prompts.pop_front() {
                    if c == circuit {
                        req.cancel();
                    } else {
                        kept.push_back((c, req));
                    }
                }
                self.queued_prompts = kept;
                self.promote_waiting_modal();
            }
            TuiEvent::DiffPreview { circuit, preview } => {
                self.diff_preview = preview.map(|(title, lines)| DiffPreview {
                    circuit,
                    title,
                    lines,
                    scroll: 0,
                    last_page_h: 16,
                });
            }
            TuiEvent::OpenBuildPrompt => {
                if !self.open_next_prompt(Some(CircuitId::Build)) {
                    self.set_notice("The build asks nothing.");
                }
            }
            TuiEvent::Shutdown => {
                self.should_quit = true;
            }
            TuiEvent::Suspend { .. } => {
                // Handled directly by the terminal runner loop before dispatch.
            }
        }
    }

    fn promote_waiting_modal(&mut self) {
        if self.active_modal.is_some() {
            return;
        }
        if self.has_queued_prompt_for(CircuitId::Design) {
            self.open_next_prompt(Some(CircuitId::Design));
        } else if self.is_visible(CircuitId::Build) && self.has_queued_prompt_for(CircuitId::Build)
        {
            self.open_next_prompt(Some(CircuitId::Build));
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> AppCommand {
        self.note_activity(Instant::now());
        self.selection = None;
        if let Some(modal) = &mut self.active_modal {
            if modal.is_inline() {
                // Keep conversation / diff preview scrollable while an inline prompt is open.
                match (key.code, key.modifiers) {
                    (KeyCode::PageUp, _) => {
                        if let Some(diff) = &mut self.diff_preview {
                            let step = diff.last_page_h.saturating_sub(2).max(4) as isize;
                            diff.scroll_by(-step);
                        } else {
                            let step = self.last_view_height.saturating_sub(2).max(3);
                            self.buffer_mut(self.active).scroll_up(step);
                        }
                        return AppCommand::None;
                    }
                    (KeyCode::PageDown, _) => {
                        if let Some(diff) = &mut self.diff_preview {
                            let step = diff.last_page_h.saturating_sub(2).max(4) as isize;
                            diff.scroll_by(step);
                        } else {
                            let step = self.last_view_height.saturating_sub(2).max(3);
                            self.buffer_mut(self.active).scroll_down(step);
                        }
                        return AppCommand::None;
                    }
                    (KeyCode::Up, KeyModifiers::SHIFT) => {
                        if let Some(diff) = &mut self.diff_preview {
                            diff.scroll_by(-3);
                        } else {
                            self.buffer_mut(self.active).scroll_up(3);
                        }
                        return AppCommand::None;
                    }
                    (KeyCode::Down, KeyModifiers::SHIFT) => {
                        if let Some(diff) = &mut self.diff_preview {
                            diff.scroll_by(3);
                        } else {
                            self.buffer_mut(self.active).scroll_down(3);
                        }
                        return AppCommand::None;
                    }
                    _ => {}
                }
            }
            if modal.handle_key(key) == ModalOutcome::Finished {
                self.active_modal = None;
                self.promote_waiting_modal();
            }
            return AppCommand::None;
        }

        // Global navigation & view shortcuts
        if self.input.completion.is_none() && key.code == KeyCode::BackTab {
            let next = self.status.auto_mode.next_in(&self.status.auto_modes);
            self.status.auto_mode = next;
            self.set_notice(format!("{} — {}", next.badge(), next.short_description()));
            self.trigger_mascot_speech(mascot::SpeechTrigger::ModeChange, Instant::now());
            return AppCommand::SetAutoMode(next);
        }
        match (key.code, key.modifiers) {
            (KeyCode::Char('1'), KeyModifiers::ALT) | (KeyCode::F(1), _) => {
                self.select_circuit(CircuitId::Design);
                return AppCommand::None;
            }
            (KeyCode::Char('2'), KeyModifiers::ALT) | (KeyCode::F(2), _) => {
                self.select_circuit(CircuitId::Build);
                return AppCommand::None;
            }
            (KeyCode::Tab, KeyModifiers::ALT) | (KeyCode::Tab, KeyModifiers::CONTROL) => {
                let next = match self.active {
                    CircuitId::Design => CircuitId::Build,
                    CircuitId::Build => CircuitId::Design,
                };
                self.select_circuit(next);
                return AppCommand::None;
            }
            (KeyCode::Char('s'), KeyModifiers::ALT) => {
                self.toggle_split();
                return AppCommand::None;
            }
            (KeyCode::Char('t'), KeyModifiers::CONTROL)
            | (KeyCode::Char('t'), KeyModifiers::ALT) => {
                self.show_thinking = !self.show_thinking;
                for buf in &mut self.buffers {
                    buf.clear_thinking_fold_overrides();
                }
                let state = if self.show_thinking { "shown" } else { "folded" };
                self.set_notice(format!("Reasoning {state}"));
                return AppCommand::None;
            }
            (KeyCode::Char('z'), KeyModifiers::ALT) => {
                self.fold_tools = !self.fold_tools;
                for buf in &mut self.buffers {
                    buf.set_all_tools_folded(self.fold_tools);
                }
                let state = if self.fold_tools { "folded" } else { "expanded" };
                self.set_notice(format!("Tools {state}"));
                return AppCommand::None;
            }
            (KeyCode::Char('a'), KeyModifiers::ALT) => {
                if !self.open_next_prompt(Some(CircuitId::Build)) {
                    self.set_notice("No pending build prompt");
                }
                return AppCommand::None;
            }
            (KeyCode::Char('m'), KeyModifiers::ALT) => {
                self.mouse_enabled = !self.mouse_enabled;
                let msg = if self.mouse_enabled {
                    "Mouse capture ON"
                } else {
                    "Mouse capture OFF (terminal text selection enabled)"
                };
                self.set_notice(msg);
                return AppCommand::ToggleMouse(self.mouse_enabled);
            }
            (KeyCode::PageUp, _) => {
                let step = self.last_view_height.saturating_sub(2).max(3);
                self.buffer_mut(self.active).scroll_up(step);
                return AppCommand::None;
            }
            (KeyCode::PageDown, _) => {
                let step = self.last_view_height.saturating_sub(2).max(3);
                self.buffer_mut(self.active).scroll_down(step);
                return AppCommand::None;
            }
            (KeyCode::Up, KeyModifiers::SHIFT) => {
                self.buffer_mut(self.active).scroll_up(3);
                return AppCommand::None;
            }
            (KeyCode::Down, KeyModifiers::SHIFT) => {
                self.buffer_mut(self.active).scroll_down(3);
                return AppCommand::None;
            }
            (KeyCode::End, KeyModifiers::ALT) => {
                self.buffer_mut(self.active).scroll_to_bottom();
                return AppCommand::None;
            }
            (KeyCode::Home, KeyModifiers::ALT) => {
                self.buffer_mut(self.active).scroll_up(usize::MAX / 4);
                return AppCommand::None;
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                if self.buffer(CircuitId::Design).is_active() {
                    if let Some(queued) = self.pending_input.take()
                        && self.input.is_empty()
                    {
                        self.input.load_text(&queued);
                    }
                    self.pending_interrupt_requested = false;
                    self.set_notice("Aborting current turn...");
                    return AppCommand::Abort;
                }
                if !self.input.is_empty() {
                    self.input.clear();
                    self.set_notice("Input cleared");
                    return AppCommand::None;
                }
                self.set_notice("Press Ctrl+D or type :exit to quit");
                return AppCommand::None;
            }
            _ => {}
        }

        // While a prompt is queued during an active reply, Enter on empty input interrupts
        // the current turn so the queued prompt runs immediately; Esc restores it for editing.
        if self.pending_input.is_some()
            && self.input.is_empty()
            && self.input.completion.is_none()
        {
            if key.code == KeyCode::Enter && key.modifiers == KeyModifiers::NONE {
                if self.buffer(CircuitId::Design).is_active() {
                    self.pending_interrupt_requested = true;
                    self.set_notice("Interrupting reply to send queued prompt...");
                    return AppCommand::Abort;
                }
                if let Some(line) = self.take_ready_pending_input() {
                    return AppCommand::Submit(line);
                }
            }
            if key.code == KeyCode::Esc
                && (self.input.style == EditStyle::Emacs || self.input.vi_mode == ViMode::Normal)
                && let Some(queued) = self.pending_input.take()
            {
                self.pending_interrupt_requested = false;
                self.input.load_text(&queued);
                if self.input.style == EditStyle::Vi {
                    self.input.vi_mode = ViMode::Insert;
                }
                self.set_notice("Queued prompt moved back to input");
                return AppCommand::None;
            }
        }

        match self.input.handle_key(key, self.status.flags) {
            InputAction::None => AppCommand::None,
            InputAction::RequestCompletion => AppCommand::Complete,
            InputAction::OpenEditor => AppCommand::OpenEditor,
            InputAction::Quit => {
                if self.quit_requested {
                    AppCommand::None
                } else {
                    self.quit_requested = true;
                    AppCommand::Quit
                }
            }
            InputAction::Submit(line) => {
                if line.trim() == ":answer" {
                    if !self.open_next_prompt(Some(CircuitId::Build)) {
                        self.set_notice("The build asks nothing.");
                    }
                    return AppCommand::None;
                }
                if self.buffer(CircuitId::Design).is_active() {
                    match &mut self.pending_input {
                        Some(existing) => {
                            existing.push('\n');
                            existing.push_str(&line);
                        }
                        None => {
                            self.pending_input = Some(line);
                        }
                    }
                    self.pending_interrupt_requested = false;
                    return AppCommand::None;
                }
                self.record_submitted_entry(&line);
                self.buffer_mut(CircuitId::Design).busy = true;
                AppCommand::Submit(line)
            }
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

    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> AppCommand {
        if !matches!(mouse.kind, MouseEventKind::Moved) {
            self.note_activity(Instant::now());
        }
        let (col, row) = (mouse.column, mouse.row);

        // Ongoing drag selection completes cleanly regardless of overlays.
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = &mut self.selection
                    && sel.dragging
                {
                    let cx = col.clamp(
                        sel.bounds.x,
                        sel.bounds.x + sel.bounds.width.saturating_sub(1),
                    );
                    let cy = row.clamp(
                        sel.bounds.y,
                        sel.bounds.y + sel.bounds.height.saturating_sub(1),
                    );
                    sel.end = (cx, cy);
                    if sel.end != sel.start {
                        sel.active = true;
                    }
                    return AppCommand::None;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(mut sel) = self.selection
                    && sel.dragging
                {
                    sel.dragging = false;
                    if sel.active {
                        self.selection = Some(sel);
                        return self.copy_selection(&sel);
                    }
                    self.selection = None;
                    if self.try_toggle_fold_at(col, row) {
                        self.last_click = None;
                    }
                    return AppCommand::None;
                }
            }
            _ => {}
        }

        if let Some(modal) = &mut self.active_modal {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.selection = None;
                    if !modal.is_inline() {
                        modal.handle_scroll(-3);
                    } else if contains(self.regions.diff_window, col, row)
                        && let Some(diff) = &mut self.diff_preview
                    {
                        diff.scroll_by(-3);
                    } else if let Some(target) = self.circuit_at(col, row) {
                        self.buffer_mut(target).scroll_up(3);
                    }
                }
                MouseEventKind::ScrollDown => {
                    self.selection = None;
                    if !modal.is_inline() {
                        modal.handle_scroll(3);
                    } else if contains(self.regions.diff_window, col, row)
                        && let Some(diff) = &mut self.diff_preview
                    {
                        diff.scroll_by(3);
                    } else if let Some(target) = self.circuit_at(col, row) {
                        self.buffer_mut(target).scroll_down(3);
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if modal.is_diff() {
                        if let Some(bounds) = modal.diff_inner_rect()
                            && contains(bounds, col, row)
                        {
                            return self.begin_selection(bounds, col, row);
                        }
                        self.selection = None;
                        return AppCommand::None;
                    }
                    if modal.contains_list_point(col, row) {
                        self.selection = None;
                        if modal.handle_click(col, row) == ModalOutcome::Finished {
                            self.active_modal = None;
                            self.promote_waiting_modal();
                        }
                    } else if modal.is_inline()
                        && let Some(bounds) = self.selectable_bounds_at(col, row)
                    {
                        return self.begin_selection(bounds, col, row);
                    } else {
                        self.selection = None;
                    }
                }
                _ => {}
            }
            return AppCommand::None;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.selection = None;
                if contains(self.regions.diff_window, col, row)
                    && let Some(diff) = &mut self.diff_preview
                {
                    diff.scroll_by(-3);
                } else {
                    let target = self.circuit_at(col, row).unwrap_or(self.active);
                    self.buffer_mut(target).scroll_up(3);
                }
            }
            MouseEventKind::ScrollDown => {
                self.selection = None;
                if contains(self.regions.diff_window, col, row)
                    && let Some(diff) = &mut self.diff_preview
                {
                    diff.scroll_by(3);
                } else {
                    let target = self.circuit_at(col, row).unwrap_or(self.active);
                    self.buffer_mut(target).scroll_down(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if contains(self.regions.tab_design, col, row) {
                    self.selection = None;
                    self.select_circuit(CircuitId::Design);
                } else if contains(self.regions.tab_build, col, row) {
                    self.selection = None;
                    self.select_circuit(CircuitId::Build);
                } else if contains(self.regions.btn_split, col, row) {
                    self.selection = None;
                    self.toggle_split();
                } else if contains(self.regions.btn_think, col, row) {
                    self.selection = None;
                    self.show_thinking = !self.show_thinking;
                    for buf in &mut self.buffers {
                        buf.clear_thinking_fold_overrides();
                    }
                } else if contains(self.regions.btn_tools, col, row) {
                    self.selection = None;
                    self.fold_tools = !self.fold_tools;
                    for buf in &mut self.buffers {
                        buf.set_all_tools_folded(self.fold_tools);
                    }
                } else if contains(self.regions.btn_mouse, col, row) {
                    self.selection = None;
                    self.mouse_enabled = !self.mouse_enabled;
                    return AppCommand::ToggleMouse(self.mouse_enabled);
                } else if contains(self.regions.prompt_banner, col, row) {
                    self.selection = None;
                    self.open_next_prompt(Some(CircuitId::Build));
                } else if self.pending_input.is_some()
                    && contains(self.regions.pending_bar, col, row)
                {
                    self.selection = None;
                    if self.buffer(CircuitId::Design).is_active() {
                        self.pending_interrupt_requested = true;
                        self.set_notice("Interrupting reply to send queued prompt...");
                        return AppCommand::Abort;
                    }
                    if let Some(line) = self.take_ready_pending_input() {
                        return AppCommand::Submit(line);
                    }
                } else if let Some(bounds) = self.selectable_bounds_at(col, row) {
                    if !contains(self.regions.diff_inner, col, row)
                        && let Some(target) = self.circuit_at(col, row)
                    {
                        self.active = target;
                        self.buffer_mut(target).mark_read();
                    }
                    return self.begin_selection(bounds, col, row);
                } else {
                    self.selection = None;
                    if let Some(target) = self.circuit_at(col, row) {
                        self.active = target;
                        self.buffer_mut(target).mark_read();
                    }
                }
            }
            _ => {}
        }
        AppCommand::None
    }

    fn selectable_bounds_at(&self, col: u16, row: u16) -> Option<Rect> {
        if self.diff_preview.is_some() && contains(self.regions.diff_inner, col, row) {
            return Some(self.regions.diff_inner);
        }
        if contains(self.regions.pane_primary_inner, col, row) {
            return Some(self.regions.pane_primary_inner);
        }
        if self.split && contains(self.regions.pane_secondary_inner, col, row) {
            return Some(self.regions.pane_secondary_inner);
        }
        None
    }

    fn begin_selection(&mut self, bounds: Rect, col: u16, row: u16) -> AppCommand {
        let now = Instant::now();
        let is_double_click = self
            .last_click
            .is_some_and(|(at, lc, lr)| lc == col && lr == row && now.saturating_duration_since(at) < Duration::from_millis(400));
        if is_double_click
            && let Some((w_start, w_end)) = self.screen_grid.word_bounds_at(bounds, col, row)
        {
            self.last_click = None;
            let sel = TextSelection {
                bounds,
                start: (w_start, row),
                end: (w_end, row),
                active: true,
                dragging: false,
            };
            self.selection = Some(sel);
            return self.copy_selection(&sel);
        }
        self.last_click = Some((now, col, row));
        self.selection = Some(TextSelection {
            bounds,
            start: (col, row),
            end: (col, row),
            active: false,
            dragging: true,
        });
        AppCommand::None
    }

    fn copy_selection(&mut self, sel: &TextSelection) -> AppCommand {
        let text = self.screen_grid.extract(sel);
        if text.trim().is_empty() {
            self.selection = None;
            return AppCommand::None;
        }
        let line_count = text.lines().count();
        let char_count = text.chars().count();
        if line_count > 1 {
            self.set_notice(format!("Copied {line_count} lines"));
        } else {
            self.set_notice(format!("Copied {char_count} chars"));
        }
        AppCommand::Copy(text)
    }

    fn try_toggle_fold_at(&mut self, col: u16, row: u16) -> bool {
        if self.diff_preview.is_some() && contains(self.regions.diff_window, col, row) {
            return false;
        }
        let target = if contains(self.regions.pane_primary_inner, col, row) {
            let circuit = if self.split { CircuitId::Design } else { self.active };
            Some((circuit, self.regions.pane_primary_inner))
        } else if self.split && contains(self.regions.pane_secondary_inner, col, row) {
            Some((CircuitId::Build, self.regions.pane_secondary_inner))
        } else {
            None
        };
        let Some((circuit, inner)) = target else {
            return false;
        };
        let visual_line = self.buffer(circuit).last_scroll_top + (row - inner.y) as usize;
        let show_thinking = self.show_thinking;
        self.buffer_mut(circuit)
            .toggle_fold_at_visual_line(visual_line, show_thinking)
    }

    fn circuit_at(&self, col: u16, row: u16) -> Option<CircuitId> {
        if self.split {
            if contains(self.regions.pane_primary, col, row) {
                return Some(CircuitId::Design);
            }
            if contains(self.regions.pane_secondary, col, row) {
                return Some(CircuitId::Build);
            }
            None
        } else if contains(self.regions.pane_primary, col, row) {
            Some(self.active)
        } else {
            None
        }
    }

    pub fn cancel_all_prompts(&mut self) {
        if let Some(modal) = self.active_modal.take() {
            modal.cancel();
        }
        while let Some((_, req)) = self.queued_prompts.pop_front() {
            req.cancel();
        }
    }
}

fn contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && col >= rect.x
        && col < rect.x + rect.width
        && row >= rect.y
        && row < rect.y + rect.height
}

#[cfg(test)]
mod tests {
    use super::{AppCommand, TuiApp};
    use crate::tui::event::{CircuitId, PromptRequest, TuiEvent};
    use crate::tui::input::EditStyle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    #[test]
    fn build_prompt_queues_while_on_design_and_opens_on_alt_a() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let (tx, rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Confirm {
                prompt: "Commit T-1?".into(),
                default_yes: true,
                reply: tx,
            },
        });
        assert!(app.active_modal.is_none());
        assert_eq!(app.queued_prompt_count(CircuitId::Build), 1);
        assert_eq!(app.first_queued_build_title(), Some("Commit T-1?"));

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
        assert!(app.active_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.active_modal.is_none());
        assert_eq!(rx.recv().unwrap(), Some(true));
    }

    #[test]
    fn cancel_prompts_only_cancels_target_circuit() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let (tx_b, rx_b) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Confirm {
                prompt: "Build?".into(),
                default_yes: true,
                reply: tx_b,
            },
        });
        app.apply_event(TuiEvent::CancelPrompts {
            circuit: CircuitId::Build,
        });
        assert_eq!(app.queued_prompt_count(CircuitId::Build), 0);
        assert_eq!(rx_b.recv().unwrap(), None);
    }

    #[test]
    fn toggle_split_thinking_and_mouse() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT));
        assert!(app.split);
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(!app.show_thinking);
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
        assert_eq!(cmd, AppCommand::ToggleMouse(false));
        assert!(!app.mouse_enabled);
    }

    #[test]
    fn queues_prompt_during_reply_and_interrupts_on_enter() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Design,
            busy: true,
        });
        for c in "follow up".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::None);
        assert_eq!(app.pending_input.as_deref(), Some("follow up"));

        // Pressing Enter again on empty input interrupts the model.
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::Abort);
        assert!(app.pending_interrupt_requested);

        // Once the current turn ends, the queued prompt flushes cleanly.
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Design,
            busy: false,
        });
        assert_eq!(app.take_ready_pending_input().as_deref(), Some("follow up"));
        assert!(app.pending_input.is_none());
    }

    #[test]
    fn mascot_celebrates_after_walking_then_rests() {
        use super::MascotPose;
        use std::time::{Duration, Instant};

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let t0 = Instant::now();
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Design,
            busy: true,
        });
        assert!(matches!(app.update_mascot_state(t0), MascotPose::Walking(..)));

        let t1 = t0 + Duration::from_millis(400);
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Design,
            busy: false,
        });
        assert!(matches!(app.update_mascot_state(t1), MascotPose::Celebrate(_)));

        let t2 = t1 + Duration::from_millis(900);
        assert!(matches!(app.update_mascot_state(t2), MascotPose::Still(_)));
    }

    #[test]
    fn mascot_shows_asking_pose_for_modals_and_queued_prompts() {
        use super::MascotPose;
        use std::time::Instant;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let now = Instant::now();
        let (tx, _rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Confirm {
                prompt: "Commit T-1?".into(),
                default_yes: true,
                reply: tx,
            },
        });
        assert!(matches!(app.update_mascot_state(now), MascotPose::Asking(_)));

        app.open_next_prompt(Some(CircuitId::Build));
        assert!(matches!(app.update_mascot_state(now), MascotPose::Asking(_)));

        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(matches!(app.update_mascot_state(now), MascotPose::Still(_)));
    }

    #[test]
    fn speech_bubble_respects_probability_and_clears_on_submit() {
        use crate::utils::mascot::SpeechTrigger;
        use std::time::Instant;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let now = Instant::now();
        app.status.mascot_speech_chance = 0;
        app.trigger_mascot_speech(SpeechTrigger::Startup, now);
        assert!(app.speech.is_none());

        app.status.mascot_speech_chance = 100;
        app.trigger_mascot_speech(SpeechTrigger::Startup, now);
        assert!(app.speech.is_some());

        for c in "hi".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::Submit("hi".into())
        );
        assert!(app.speech.is_none());
    }

    #[test]
    fn ctrl_c_aborts_and_restores_queued_input_and_ctrl_o_opens_editor() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            AppCommand::OpenEditor
        );

        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Design,
            busy: true,
        });
        for c in "next".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::None
        );
        assert_eq!(app.pending_input.as_deref(), Some("next"));

        // Ctrl+C while busy aborts and returns the queued text to the input box.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            AppCommand::Abort
        );
        assert!(app.pending_input.is_none());
        assert_eq!(app.input.text(), "next");

        // Ctrl+C while idle clears the input box.
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Design,
            busy: false,
        });
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            AppCommand::None
        );
        assert!(app.input.is_empty());
    }

    #[test]
    fn diff_preview_scrolls_while_inline_modal_is_open_and_circuits_stream_independently() {
        use crate::tui::event::StreamChunk;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.toggle_split();
        app.apply_event(TuiEvent::StreamChunk {
            circuit: CircuitId::Design,
            chunk: StreamChunk::Text("design text".into()),
        });
        app.apply_event(TuiEvent::StreamChunk {
            circuit: CircuitId::Build,
            chunk: StreamChunk::Text("build text".into()),
        });
        assert!(app.buffer(CircuitId::Design).is_streaming());
        assert!(app.buffer(CircuitId::Build).is_streaming());
        assert_eq!(app.buffer(CircuitId::Design).unread, 0);
        assert_eq!(app.buffer(CircuitId::Build).unread, 0);

        let diff_lines: Vec<String> = (0..60).map(|i| format!("+line {i}")).collect();
        app.apply_event(TuiEvent::DiffPreview {
            circuit: CircuitId::Build,
            preview: Some(("Proposed change".into(), diff_lines)),
        });
        let (tx, _rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Choose {
                title: "Write this change?".into(),
                options: vec!["Refuse".into(), "Write it".into()],
                reply: tx,
            },
        });
        assert!(app.active_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert!(app.diff_preview.as_ref().unwrap().scroll > 0);
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
        assert_eq!(app.diff_preview.as_ref().unwrap().scroll, 0);
    }
    #[test]
    fn shift_tab_cycles_configured_auto_modes_excluding_yolo_by_default() {
        use crate::config::settings::AutoMode;

        let mut app = TuiApp::new(EditStyle::Vi, true, true);
        assert_eq!(app.status.auto_mode, AutoMode::Normal);
        assert_eq!(app.status.auto_modes, vec![AutoMode::Normal, AutoMode::Test, AutoMode::YesMan]);

        let backtab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.handle_key(backtab), AppCommand::SetAutoMode(AutoMode::Test));
        assert_eq!(app.handle_key(backtab), AppCommand::SetAutoMode(AutoMode::YesMan));
        assert_eq!(app.handle_key(backtab), AppCommand::SetAutoMode(AutoMode::Normal));

        // If set to YOLO externally (via `:auto yolo`), Shift+Tab returns to first configured mode.
        app.status.auto_mode = AutoMode::Yolo;
        assert_eq!(app.handle_key(backtab), AppCommand::SetAutoMode(AutoMode::Normal));
    }

    #[test]
    fn mouse_drag_selects_without_shift_and_auto_copies_on_release() {
        use crate::tui::view::draw;
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Design,
            message: crate::utils::ui::Message::Text("Hello selectable world".into()),
        });
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        let inner = app.regions.pane_primary_inner;
        let down = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        };
        let drag = MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: inner.x + 15,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        };
        let up = MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: inner.x + 15,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        };

        assert_eq!(app.handle_mouse(down), AppCommand::None);
        assert_eq!(app.handle_mouse(drag), AppCommand::None);
        assert!(app.selection.as_ref().is_some_and(|s| s.active));
        assert_eq!(
            app.handle_mouse(up),
            AppCommand::Copy("Hello selectable".into())
        );

        // Next key press clears the highlight cleanly.
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(app.selection.is_none());
    }

    #[test]
    fn alt_z_and_alt_t_toggle_tool_and_thinking_folds() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Design,
            message: crate::utils::ui::Message::ToolCall {
                name: "run_read".into(),
                detail: "line 1\nline 2".into(),
            },
        });
        assert!(!app.fold_tools);
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT));
        assert!(app.fold_tools);
        assert!(app.buffer(CircuitId::Design).default_fold_tools);
        let palette = crate::utils::style::Palette::default();
        let folded: Vec<String> = app
            .buffer_mut(CircuitId::Design)
            .render_lines(80, 60, &palette, false, true)
            .into_iter()
            .map(|l| l.to_string())
            .collect();
        assert!(folded.iter().any(|l| l.contains("2 lines")), "{folded:?}");

        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT));
        assert!(!app.fold_tools);

        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
        assert!(!app.show_thinking);
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
        assert!(app.show_thinking);
    }

    #[test]
    fn mascot_enters_idle_pose_and_wakes_on_activity() {
        use super::MascotPose;
        use std::time::Duration;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.mascot_speech_chance = 100;
        let t0 = app.last_activity;
        assert!(matches!(app.update_mascot_state(t0 + Duration::from_secs(10)), MascotPose::Still(_)));

        let t_idle = t0 + crate::utils::mascot::IDLE_FIRST_DELAY + Duration::from_secs(2);
        assert!(matches!(app.update_mascot_state(t_idle), MascotPose::Idle(_)));
        assert!(app.speech.is_some(), "expected idle speech bubble at 100% chance");

        // Any user key press wakes PenPen immediately.
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        let now = app.last_activity;
        assert!(matches!(app.update_mascot_state(now), MascotPose::Still(_)));
    }
}

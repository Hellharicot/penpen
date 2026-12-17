//! Pure state machine of the Ratatui UI: circuits, tabs, split view, modals,
//! input box, status bar snapshot, and mouse/keyboard routing.
use super::buffer::CircuitBuffer;
use super::event::{CircuitId, PromptRequest, TuiEvent};
use super::input::{EditStyle, InputAction, InputBox, ViMode};
use super::modal::{ActiveModal, ModalOutcome};
use crate::chat::StateFlags;
use crate::config::settings::{AutoMode, StatusSegment};
use crate::harness::progress::HarnessProgress;
use crate::utils::mascot;
use crate::utils::style::Palette;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// User-toggled display preferences persisted across sessions and restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayPrefs {
    pub show_thinking: bool,
    pub show_tools: bool,
    pub show_progress: bool,
    pub split: bool,
    pub mouse: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCommand {
    None,
    Submit(String),
    Complete,
    LiveComplete,
    OpenFiles,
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
    WakeUp(Duration),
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


/// Which scrollable document a mouse text selection is anchored inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionTarget {
    Circuit(CircuitId),
    DiffPreview,
    DiffModal,
}

/// Mouse drag text selection in document coordinates (`(col, doc_row)`), so dragging
/// past the viewport edge or scrolling with the mouse wheel extends selection smoothly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub target: SelectionTarget,
    pub bounds: Rect,
    /// Document-relative `(col, row)` where drag started (`col` is relative to `bounds.x`).
    pub start: (usize, usize),
    /// Document-relative `(col, row)` of the active drag end.
    pub end: (usize, usize),
    pub active: bool,
    pub dragging: bool,
    /// `-1` while dragging above top edge, `+1` below bottom edge, `0` inside bounds.
    pub drag_edge_dir: i8,
    pub last_drag_col: usize,
}

impl TextSelection {
    /// Returns `((start_col, start_row), (end_col, end_row))` in reading order.
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if (self.start.1, self.start.0) <= (self.end.1, self.end.0) {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    pub fn contains_doc_cell(&self, doc_col: usize, doc_row: usize) -> bool {
        if !self.active || self.bounds.width == 0 || self.bounds.height == 0 {
            return false;
        }
        let ((sc, sr), (ec, er)) = self.ordered();
        if doc_row < sr || doc_row > er {
            return false;
        }
        let max_col = (self.bounds.width as usize).saturating_sub(1);
        let left = if doc_row == sr { sc } else { 0 };
        let right = if doc_row == er { ec } else { max_col };
        doc_col >= left && doc_col <= right
    }
}

/// Slices a line by terminal display columns `[col_start, col_end_inclusive]`.
fn slice_display_cols(line: &str, col_start: usize, col_end_inclusive: usize) -> String {
    if col_start > col_end_inclusive {
        return String::new();
    }
    let mut out = String::new();
    let mut col = 0usize;
    for ch in line.chars() {
        let w = ch.width().unwrap_or(0);
        let char_end = if w == 0 { col } else { col + w - 1 };
        if char_end >= col_start && col <= col_end_inclusive {
            out.push(ch);
        }
        col += w;
        if col > col_end_inclusive {
            break;
        }
    }
    out.trim_end().to_string()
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

    pub fn extract_visible(&self, sel: &TextSelection, scroll_top: usize) -> String {
        if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 {
            return String::new();
        }
        let ((sc, sr), (ec, er)) = sel.ordered();
        let b_left = sel.bounds.x;
        let max_rel_c = (sel.bounds.width as usize).saturating_sub(1);
        let max_rel_r = (sel.bounds.height as usize).saturating_sub(1);
        let vis_top = scroll_top;
        let vis_bot = scroll_top + max_rel_r;
        let from_r = sr.max(vis_top);
        let to_r = er.min(vis_bot);
        if from_r > to_r {
            return String::new();
        }
        let mut lines = Vec::with_capacity(to_r - from_r + 1);
        for doc_r in from_r..=to_r {
            let screen_r = sel.bounds.y + (doc_r - vis_top) as u16;
            let c0 = if doc_r == sr { sc.min(max_rel_c) } else { 0 };
            let c1 = if doc_r == er { ec.min(max_rel_c) } else { max_rel_c };
            let mut line = String::new();
            for rel_c in c0..=c1 {
                line.push_str(self.cell(b_left + rel_c as u16, screen_r));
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
    pub separator: String,
    pub palette: Palette,
    pub color: bool,
    pub flags: StateFlags,
    pub is_dev: bool,
    pub plan_running: bool,
    pub build_running: bool,
    pub progress: Option<HarnessProgress>,
    pub auto_mode: AutoMode,
    pub auto_modes: Vec<AutoMode>,
    pub mascot_speech_chance: u8,
    pub attachments: Vec<String>,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            segments: Vec::new(),
            style: "blocks".into(),
            separator: "·".into(),
            palette: Palette::default(),
            color: true,
            flags: StateFlags::empty(),
            is_dev: false,
            plan_running: false,
            build_running: false,
            progress: None,
            auto_mode: AutoMode::Normal,
            auto_modes: AutoMode::DEFAULT_CYCLE.to_vec(),
            mascot_speech_chance: crate::config::settings::DEFAULT_MASCOT_SPEECH_CHANCE,
            attachments: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LayoutRegions {
    pub tab_design: Rect,
    pub tab_plan: Rect,
    pub tab_build: Rect,
    pub btn_split: Rect,
    pub btn_think: Rect,
    pub btn_tools: Rect,
    pub btn_mouse: Rect,
    pub prompt_banner: Rect,
    pub pending_bar: Rect,
    pub diff_window: Rect,
    pub diff_inner: Rect,
    pub plan_window: Rect,
    pub plan_inner: Rect,
    pub sidebar: Rect,
    pub pane_rects: [Rect; CircuitId::COUNT],
    pub pane_inner_rects: [Rect; CircuitId::COUNT],
}

pub struct TuiApp {
    pub buffers: [CircuitBuffer; CircuitId::COUNT],
    pub active: CircuitId,
    pub split: bool,
    /// Remembered CODE-mode split preference while CHAT mode temporarily forces `split = false`.
    pub split_pref: bool,
    pub show_progress: bool,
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
    pub wakeup_since: Option<Instant>,
    pub last_activity: Instant,
    pub last_idle_quip: Option<Instant>,
    pub pending_input: Option<String>,
    pub pending_interrupt_requested: bool,
    pub notice: Option<(String, Instant)>,
    pub selection: Option<TextSelection>,
    last_drag_scroll: Option<Instant>,
    pub screen_grid: ScreenGrid,
    last_click: Option<(Instant, u16, u16)>,
    pub progress_scroll: usize,
    pub progress_max_scroll: usize,
    pub plan_overlay_open: bool,
    pub plan_overlay_scroll: usize,
    pub plan_overlay_max_scroll: usize,
    pub plan_overlay_page_h: usize,
    pub quit_requested: bool,
    pub should_quit: bool,
    pub last_view_height: usize,
}

impl TuiApp {
    pub fn new(edit_style: EditStyle, show_thinking: bool, mouse_enabled: bool) -> Self {
        let now = Instant::now();
        Self {
            buffers: [
                CircuitBuffer::default(),
                CircuitBuffer::default(),
                CircuitBuffer::default(),
            ],
            active: CircuitId::Design,
            split: false,
            split_pref: false,
            show_progress: true,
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
            wakeup_since: None,
            last_activity: now,
            last_idle_quip: None,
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
        }
    }

    /// Applies persisted display preferences to the app and all circuit buffers.
    pub fn apply_display_prefs(&mut self, prefs: DisplayPrefs) {
        self.show_thinking = prefs.show_thinking;
        self.fold_tools = !prefs.show_tools;
        for buf in &mut self.buffers {
            buf.set_all_tools_folded(self.fold_tools);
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

    pub fn buffer(&self, circuit: CircuitId) -> &CircuitBuffer {
        &self.buffers[circuit.index()]
    }

    pub fn buffer_mut(&mut self, circuit: CircuitId) -> &mut CircuitBuffer {
        &mut self.buffers[circuit.index()]
    }

    /// Which secondary background circuit is paired with `Design` in 2-pane split mode
    /// (on terminals narrower than 120 columns).
    pub fn split_secondary(&self) -> CircuitId {
        match self.active {
            CircuitId::Plan => CircuitId::Plan,
            CircuitId::Build => CircuitId::Build,
            CircuitId::Design => {
                if self.status.plan_running && !self.status.build_running {
                    CircuitId::Plan
                } else {
                    CircuitId::Build
                }
            }
        }
    }

    pub fn is_visible(&self, circuit: CircuitId) -> bool {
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

    pub fn is_mascot_walking(&self) -> bool {
        self.buffer(CircuitId::Design).is_active()
            || self.buffer(CircuitId::Plan).spinner.is_some()
            || self.buffer(CircuitId::Build).spinner.is_some()
            || self.status.plan_running
            || self.status.build_running
    }

    pub fn is_mascot_asking(&self) -> bool {
        self.active_modal.is_some()
            || (!self.queued_prompts.is_empty() && !self.buffer(CircuitId::Design).is_active())
            || (!self.is_mascot_walking() && mascot::mood() == mascot::Eye::Surprised)
    }

    pub fn note_activity(&mut self, now: Instant) {
        let was_idle =
            now.saturating_duration_since(self.last_activity) >= mascot::IDLE_FIRST_DELAY;
        self.last_activity = now;
        self.last_idle_quip = None;
        if was_idle {
            // Waking up from idle triggers PenPen's hop and resets any lingering mood to normal.
            mascot::set_mood(mascot::Eye::Open);
            self.wakeup_since = Some(now);
        }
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
            self.wakeup_since = None;
            let eye = self.blink.eye_at(now, mascot::Eye::Open);
            return MascotPose::Asking(eye);
        }
        if self.is_mascot_walking() {
            self.celebrate_since = None;
            self.wakeup_since = None;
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
        if let Some(since) = self.wakeup_since {
            let elapsed = now.saturating_duration_since(since);
            if elapsed < mascot::WAKEUP_DURATION {
                return MascotPose::WakeUp(elapsed);
            }
            self.wakeup_since = None;
        }
        let idle_elapsed = now.saturating_duration_since(self.last_activity);
        if idle_elapsed >= mascot::IDLE_FIRST_DELAY {
            // Once PenPen settles into idle, clear any prior rest tint so waking returns to normal.
            if mascot::mood() != mascot::Eye::Open {
                mascot::set_mood(mascot::Eye::Open);
            }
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

    /// Updates the status snapshot, restoring split preference when entering CODE mode
    /// and disabling split view while in CHAT mode.
    pub fn set_status(&mut self, snapshot: StatusSnapshot) {
        let was_dev = self.status.is_dev;
        let is_dev = snapshot.is_dev;
        self.status = snapshot;
        if !is_dev {
            self.active = CircuitId::Design;
            self.split = false;
        } else if !was_dev {
            self.split = self.split_pref;
        }
    }

    pub fn select_circuit(&mut self, circuit: CircuitId) {
        if !self.status.is_dev && circuit != CircuitId::Design {
            return;
        }
        self.active = circuit;
        self.buffers[circuit.index()].mark_read();
        if self.active_modal.is_none() && self.has_queued_prompt_for(circuit) {
            self.open_next_prompt(Some(circuit));
        }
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

    pub fn first_queued_background_prompt(&self) -> Option<(CircuitId, &str)> {
        self.queued_prompts
            .iter()
            .find(|(c, _)| c.is_background())
            .map(|(c, req)| (*c, req.title()))
    }

    pub fn open_next_background_prompt(&mut self) -> bool {
        let prefer = if self.active.is_background() && self.has_queued_prompt_for(self.active) {
            Some(self.active)
        } else {
            self.queued_prompts
                .iter()
                .find(|(c, _)| c.is_background())
                .map(|(c, _)| *c)
        };
        let Some(target) = prefer else {
            return false;
        };
        self.open_next_prompt(Some(target))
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
                    buf.finish_active_tools();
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
            TuiEvent::ToolEnd { circuit } => {
                self.buffer_mut(circuit).tool_end();
            }
            TuiEvent::SelectCircuit { circuit } => {
                self.select_circuit(circuit);
            }
            TuiEvent::Clear { circuit } => {
                self.buffer_mut(circuit).clear();
            }
            TuiEvent::OpenBuildPrompt => {
                if !self.open_next_background_prompt() {
                    self.set_notice("Neither plan nor build asks anything.");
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
            return;
        }
        for circuit in [CircuitId::Plan, CircuitId::Build] {
            if self.is_visible(circuit) && self.has_queued_prompt_for(circuit) {
                self.open_next_prompt(Some(circuit));
                return;
            }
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

        if self.status.is_dev && self.plan_overlay_open {
            let page = self.plan_overlay_page_h.saturating_sub(2).max(4);
            match (key.code, key.modifiers) {
                (KeyCode::Esc, _)
                | (KeyCode::Char('q'), KeyModifiers::NONE)
                | (KeyCode::Enter, KeyModifiers::NONE)
                | (KeyCode::Char('b'), KeyModifiers::ALT)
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
                self.select_circuit(CircuitId::Plan);
                return AppCommand::None;
            }
            (KeyCode::Char('3'), KeyModifiers::ALT) | (KeyCode::F(3), _) => {
                self.select_circuit(CircuitId::Build);
                return AppCommand::None;
            }
            (KeyCode::Tab, KeyModifiers::ALT) | (KeyCode::Tab, KeyModifiers::CONTROL) => {
                if self.status.is_dev {
                    let next = match self.active {
                        CircuitId::Design => CircuitId::Plan,
                        CircuitId::Plan => CircuitId::Build,
                        CircuitId::Build => CircuitId::Design,
                    };
                    self.select_circuit(next);
                }
                return AppCommand::None;
            }
            (KeyCode::Char('s'), KeyModifiers::ALT) => {
                self.toggle_split();
                return AppCommand::None;
            }
            (KeyCode::Char('p'), KeyModifiers::ALT) => {
                if self.status.is_dev {
                    self.show_progress = !self.show_progress;
                    let state = if self.show_progress { "shown" } else { "hidden" };
                    self.set_notice(format!("Progress panel {state}"));
                }
                return AppCommand::None;
            }
            (KeyCode::Char('b'), KeyModifiers::ALT) => {
                if self.status.is_dev {
                    self.toggle_plan_overlay();
                }
                return AppCommand::None;
            }
            (KeyCode::Char('r'), KeyModifiers::ALT)
            | (KeyCode::Char('t'), KeyModifiers::CONTROL) => {
                self.show_thinking = !self.show_thinking;
                for buf in &mut self.buffers {
                    buf.clear_thinking_fold_overrides();
                }
                let state = if self.show_thinking { "shown" } else { "folded" };
                self.set_notice(format!("Reasoning {state}"));
                return AppCommand::None;
            }
            (KeyCode::Char('t'), KeyModifiers::ALT)
            | (KeyCode::Char('z'), KeyModifiers::ALT) => {
                self.fold_tools = !self.fold_tools;
                for buf in &mut self.buffers {
                    buf.set_all_tools_folded(self.fold_tools);
                }
                let state = if self.fold_tools { "folded" } else { "expanded" };
                self.set_notice(format!("Tools {state}"));
                return AppCommand::None;
            }
            (KeyCode::Char('f'), KeyModifiers::ALT) => {
                return AppCommand::OpenFiles;
            }
            (KeyCode::Char('a'), KeyModifiers::ALT) => {
                if !self.open_next_background_prompt() {
                    self.set_notice("No pending plan or build prompt");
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
                if self.input.is_vi_command() {
                    self.input.cancel_vi_command();
                    return AppCommand::None;
                }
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
            InputAction::LiveComplete => AppCommand::LiveComplete,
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
                    if !self.open_next_background_prompt() {
                        self.set_notice("Neither plan nor build asks anything.");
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

        // Ongoing drag selection (including edge-drag auto-scroll and wheel-while-dragging)
        // completes cleanly regardless of overlays.
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = self.selection
                    && sel.dragging
                {
                    let b = sel.bounds;
                    let cx = col.clamp(b.x, b.x + b.width.saturating_sub(1));
                    let doc_col = (cx - b.x) as usize;
                    let (edge_dir, scroll_delta, rel_row) = if row < b.y {
                        let dist = (b.y - row).clamp(1, 3) as isize;
                        (-1i8, -dist, 0usize)
                    } else if row >= b.y + b.height {
                        let dist = (row - (b.y + b.height) + 1).clamp(1, 3) as isize;
                        (1i8, dist, (b.height as usize).saturating_sub(1))
                    } else {
                        (0i8, 0isize, (row - b.y) as usize)
                    };
                    if scroll_delta != 0 {
                        self.scroll_selection_target(sel.target, scroll_delta);
                        self.last_drag_scroll = Some(Instant::now());
                    } else {
                        self.last_drag_scroll = None;
                    }
                    let scroll_top = self.selection_scroll_top(sel.target);
                    let max_doc_row = self
                        .selection_line_count(sel.target)
                        .saturating_sub(1);
                    let doc_row = (scroll_top + rel_row).min(max_doc_row);
                    if let Some(sel) = &mut self.selection {
                        sel.end = (doc_col, doc_row);
                        sel.drag_edge_dir = edge_dir;
                        sel.last_drag_col = doc_col;
                        if sel.end != sel.start || scroll_delta != 0 {
                            sel.active = true;
                        }
                    }
                    return AppCommand::None;
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if self.selection.is_some_and(|s| s.dragging) =>
            {
                let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                    -3isize
                } else {
                    3isize
                };
                if let Some(sel) = self.selection {
                    self.scroll_selection_target(sel.target, delta);
                    let b = sel.bounds;
                    let cx = col.clamp(b.x, b.x + b.width.saturating_sub(1));
                    let cy = row.clamp(b.y, b.y + b.height.saturating_sub(1));
                    let doc_col = (cx - b.x) as usize;
                    let rel_row = (cy - b.y) as usize;
                    let scroll_top = self.selection_scroll_top(sel.target);
                    let max_doc_row = self
                        .selection_line_count(sel.target)
                        .saturating_sub(1);
                    let doc_row = (scroll_top + rel_row).min(max_doc_row);
                    if let Some(sel) = &mut self.selection {
                        sel.end = (doc_col, doc_row);
                        sel.last_drag_col = doc_col;
                        sel.active = true;
                    }
                }
                return AppCommand::None;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(mut sel) = self.selection
                    && sel.dragging
                {
                    sel.dragging = false;
                    sel.drag_edge_dir = 0;
                    self.last_drag_scroll = None;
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
                    if !modal.is_inline() || modal.contains_list_point(col, row) {
                        modal.handle_scroll(-3);
                    } else if contains(self.regions.diff_window, col, row)
                        && let Some(diff) = &mut self.diff_preview
                    {
                        diff.scroll_by(-3);
                    } else if contains(self.regions.sidebar, col, row) {
                        self.progress_scroll = self.progress_scroll.saturating_sub(3);
                    } else if let Some(target) = self.circuit_at(col, row) {
                        self.buffer_mut(target).scroll_up(3);
                    }
                }
                MouseEventKind::ScrollDown => {
                    self.selection = None;
                    if !modal.is_inline() || modal.contains_list_point(col, row) {
                        modal.handle_scroll(3);
                    } else if contains(self.regions.diff_window, col, row)
                        && let Some(diff) = &mut self.diff_preview
                    {
                        diff.scroll_by(3);
                    } else if contains(self.regions.sidebar, col, row) {
                        self.progress_scroll =
                            (self.progress_scroll + 3).min(self.progress_max_scroll);
                    } else if let Some(target) = self.circuit_at(col, row) {
                        self.buffer_mut(target).scroll_down(3);
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if modal.is_diff() {
                        if let Some(bounds) = modal.diff_inner_rect()
                            && contains(bounds, col, row)
                        {
                            return self.begin_selection(
                                SelectionTarget::DiffModal,
                                bounds,
                                col,
                                row,
                            );
                        }
                        self.selection = None;
                        if !modal.contains_list_point(col, row) {
                            if let Some(m) = self.active_modal.take() {
                                m.cancel();
                            }
                            self.promote_waiting_modal();
                        }
                        return AppCommand::None;
                    }
                    if modal.contains_list_point(col, row) {
                        self.selection = None;
                        if modal.handle_click(col, row) == ModalOutcome::Finished {
                            self.active_modal = None;
                            self.promote_waiting_modal();
                        }
                    } else if modal.is_inline()
                        && let Some((target, bounds)) = self.selectable_target_at(col, row)
                    {
                        return self.begin_selection(target, bounds, col, row);
                    } else {
                        self.selection = None;
                    }
                }
                _ => {}
            }
            return AppCommand::None;
        }

        if self.status.is_dev && self.plan_overlay_open {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.selection = None;
                    self.plan_overlay_scroll = self.plan_overlay_scroll.saturating_sub(3);
                }
                MouseEventKind::ScrollDown => {
                    self.selection = None;
                    self.plan_overlay_scroll =
                        (self.plan_overlay_scroll + 3).min(self.plan_overlay_max_scroll);
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    self.selection = None;
                    if !contains(self.regions.plan_window, col, row) {
                        self.close_plan_overlay();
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
                } else if contains(self.regions.sidebar, col, row) {
                    self.progress_scroll = self.progress_scroll.saturating_sub(3);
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
                } else if contains(self.regions.sidebar, col, row) {
                    self.progress_scroll =
                        (self.progress_scroll + 3).min(self.progress_max_scroll);
                } else {
                    let target = self.circuit_at(col, row).unwrap_or(self.active);
                    self.buffer_mut(target).scroll_down(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if contains(self.regions.tab_design, col, row) {
                    self.selection = None;
                    self.select_circuit(CircuitId::Design);
                } else if contains(self.regions.tab_plan, col, row) {
                    self.selection = None;
                    self.select_circuit(CircuitId::Plan);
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
                    self.open_next_background_prompt();
                } else if self.status.is_dev && contains(self.regions.sidebar, col, row) {
                    self.selection = None;
                    self.open_plan_overlay();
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
                } else if let Some((sel_target, bounds)) = self.selectable_target_at(col, row) {
                    if let SelectionTarget::Circuit(target) = sel_target {
                        self.active = target;
                        self.buffer_mut(target).mark_read();
                    }
                    return self.begin_selection(sel_target, bounds, col, row);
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

    /// Advances auto-scrolling when the user holds a mouse drag past the top or bottom edge.
    pub fn tick_drag_scroll(&mut self, now: Instant) {
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.dragging || sel.drag_edge_dir == 0 {
            return;
        }
        if self
            .last_drag_scroll
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(55))
        {
            return;
        }
        self.last_drag_scroll = Some(now);
        let dir = sel.drag_edge_dir as isize;
        self.scroll_selection_target(sel.target, dir);
        let scroll_top = self.selection_scroll_top(sel.target);
        let rel_row = if dir < 0 {
            0
        } else {
            (sel.bounds.height as usize).saturating_sub(1)
        };
        let max_doc_row = self
            .selection_line_count(sel.target)
            .saturating_sub(1);
        let doc_row = (scroll_top + rel_row).min(max_doc_row);
        if let Some(sel) = &mut self.selection {
            sel.end = (sel.last_drag_col, doc_row);
            sel.active = true;
        }
    }

    pub fn selection_scroll_top(&self, target: SelectionTarget) -> usize {
        match target {
            SelectionTarget::Circuit(c) => {
                let buf = self.buffer(c);
                let h = self.regions.pane_inner_rects[c.index()].height as usize;
                let total = buf.last_rendered_lines.len().max(buf.last_total_lines);
                let max_scroll = total.saturating_sub(h);
                max_scroll.saturating_sub(buf.scroll_from_bottom.min(max_scroll))
            }
            SelectionTarget::DiffPreview => {
                self.diff_preview.as_ref().map_or(0, |d| d.scroll)
            }
            SelectionTarget::DiffModal => self
                .active_modal
                .as_ref()
                .and_then(|m| m.diff_scroll())
                .unwrap_or(0),
        }
    }

    fn selection_line_count(&self, target: SelectionTarget) -> usize {
        match target {
            SelectionTarget::Circuit(c) => {
                let buf = self.buffer(c);
                buf.last_rendered_lines.len().max(buf.last_total_lines)
            }
            SelectionTarget::DiffPreview => {
                self.diff_preview.as_ref().map_or(0, |d| d.lines.len())
            }
            SelectionTarget::DiffModal => self
                .active_modal
                .as_ref()
                .and_then(|m| m.diff_lines())
                .map_or(0, |l| l.len()),
        }
    }

    fn scroll_selection_target(&mut self, target: SelectionTarget, delta: isize) {
        match target {
            SelectionTarget::Circuit(c) => {
                let h = self.regions.pane_inner_rects[c.index()].height as usize;
                let buf = self.buffer_mut(c);
                let total = buf.last_rendered_lines.len().max(buf.last_total_lines);
                let max_scroll = total.saturating_sub(h);
                if delta < 0 {
                    buf.scroll_from_bottom =
                        buf.scroll_from_bottom.saturating_add(delta.unsigned_abs()).min(max_scroll);
                } else {
                    buf.scroll_from_bottom =
                        buf.scroll_from_bottom.saturating_sub(delta as usize);
                }
                buf.last_scroll_top = max_scroll.saturating_sub(buf.scroll_from_bottom);
            }
            SelectionTarget::DiffPreview => {
                if let Some(diff) = &mut self.diff_preview {
                    diff.scroll_by(delta);
                }
            }
            SelectionTarget::DiffModal => {
                if let Some(modal) = &mut self.active_modal {
                    modal.handle_scroll(delta);
                }
            }
        }
    }

    fn selectable_target_at(&self, col: u16, row: u16) -> Option<(SelectionTarget, Rect)> {
        if self.diff_preview.is_some() && contains(self.regions.diff_inner, col, row) {
            return Some((SelectionTarget::DiffPreview, self.regions.diff_inner));
        }
        for circuit in CircuitId::ALL {
            let inner = self.regions.pane_inner_rects[circuit.index()];
            if contains(inner, col, row) {
                return Some((SelectionTarget::Circuit(circuit), inner));
            }
        }
        None
    }

    fn begin_selection(
        &mut self,
        target: SelectionTarget,
        bounds: Rect,
        col: u16,
        row: u16,
    ) -> AppCommand {
        let now = Instant::now();
        let scroll_top = self.selection_scroll_top(target);
        let doc_col = col.saturating_sub(bounds.x) as usize;
        let doc_row = scroll_top + row.saturating_sub(bounds.y) as usize;

        let is_double_click = self.last_click.is_some_and(|(at, lc, lr)| {
            lc == col && lr == row && now.saturating_duration_since(at) < Duration::from_millis(400)
        });
        if is_double_click
            && let Some((w_start, w_end)) = self.screen_grid.word_bounds_at(bounds, col, row)
        {
            self.last_click = None;
            let sel = TextSelection {
                target,
                bounds,
                start: (w_start.saturating_sub(bounds.x) as usize, doc_row),
                end: (w_end.saturating_sub(bounds.x) as usize, doc_row),
                active: true,
                dragging: false,
                drag_edge_dir: 0,
                last_drag_col: doc_col,
            };
            self.selection = Some(sel);
            return self.copy_selection(&sel);
        }
        self.last_click = Some((now, col, row));
        self.last_drag_scroll = None;
        self.selection = Some(TextSelection {
            target,
            bounds,
            start: (doc_col, doc_row),
            end: (doc_col, doc_row),
            active: false,
            dragging: true,
            drag_edge_dir: 0,
            last_drag_col: doc_col,
        });
        AppCommand::None
    }

    fn extract_selection(&self, sel: &TextSelection) -> String {
        if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 {
            return String::new();
        }
        let ((sc, sr), (ec, er)) = sel.ordered();
        let max_col = (sel.bounds.width as usize).saturating_sub(1);
        let doc_lines: Option<&[String]> = match sel.target {
            SelectionTarget::Circuit(c) => {
                let lines = &self.buffer(c).last_rendered_lines;
                (!lines.is_empty()).then_some(lines.as_slice())
            }
            SelectionTarget::DiffPreview => {
                self.diff_preview.as_ref().map(|d| d.lines.as_slice())
            }
            SelectionTarget::DiffModal => {
                self.active_modal.as_ref().and_then(|m| m.diff_lines())
            }
        };
        let Some(lines) = doc_lines else {
            let scroll_top = self.selection_scroll_top(sel.target);
            return self.screen_grid.extract_visible(sel, scroll_top);
        };
        if lines.is_empty() || sr >= lines.len() {
            return String::new();
        }
        let end_r = er.min(lines.len() - 1);
        let mut out = Vec::with_capacity(end_r - sr + 1);
        for (idx, line) in lines.iter().enumerate().take(end_r + 1).skip(sr) {
            let c0 = if idx == sr { sc.min(max_col) } else { 0 };
            let c1 = if idx == end_r {
                ec.min(max_col)
            } else {
                usize::MAX / 2
            };
            out.push(slice_display_cols(line, c0, c1));
        }
        out.join("\n")
    }

    fn copy_selection(&mut self, sel: &TextSelection) -> AppCommand {
        let text = self.extract_selection(sel);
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
        let target = CircuitId::ALL.into_iter().find_map(|circuit| {
            let inner = self.regions.pane_inner_rects[circuit.index()];
            contains(inner, col, row).then_some((circuit, inner))
        });
        let Some((circuit, inner)) = target else {
            return false;
        };
        let visual_line = self.buffer(circuit).last_scroll_top + (row - inner.y) as usize;
        let show_thinking = self.show_thinking;
        self.buffer_mut(circuit)
            .toggle_fold_at_visual_line(visual_line, show_thinking)
    }

    fn circuit_at(&self, col: u16, row: u16) -> Option<CircuitId> {
        CircuitId::ALL
            .into_iter()
            .find(|circuit| contains(self.regions.pane_rects[circuit.index()], col, row))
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
        assert_eq!(
            app.first_queued_background_prompt(),
            Some((CircuitId::Build, "Commit T-1?"))
        );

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
        app.status.is_dev = true;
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
        app.status.is_dev = true;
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

        let inner = app.regions.pane_inner_rects[CircuitId::Design.index()];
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
    fn alt_t_and_alt_r_toggle_tool_and_reasoning_folds() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Design,
            message: crate::utils::ui::Message::ToolCall {
                name: "run_read".into(),
                detail: "line 1\nline 2".into(),
            },
        });
        assert!(!app.fold_tools);
        // Alt+T folds tools (and Alt+Z stays as an alias).
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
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

        // Alt+R toggles reasoning (and Ctrl+T stays as an alias).
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
        assert!(!app.show_thinking);
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
        assert!(app.show_thinking);
    }

    #[test]
    fn mascot_enters_idle_pose_hops_on_wakeup_and_returns_to_normal_mood() {
        use super::MascotPose;
        use crate::utils::mascot::{self, Eye};
        use std::time::Duration;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.mascot_speech_chance = 100;
        mascot::set_mood(Eye::Happy);
        let t0 = app.last_activity;
        assert!(matches!(app.update_mascot_state(t0 + Duration::from_secs(10)), MascotPose::Still(_)));

        let t_idle = t0 + mascot::IDLE_FIRST_DELAY + Duration::from_secs(2);
        assert!(matches!(app.update_mascot_state(t_idle), MascotPose::Idle(_)));
        assert!(app.speech.is_some(), "expected idle speech bubble at 100% chance");
        assert_eq!(mascot::mood(), Eye::Open, "idle must reset lingering happy mood");

        // Waking up triggers the startled wake-up hop, then settles into normal Still(Open).
        let wake_at = t_idle + Duration::from_secs(1);
        app.note_activity(wake_at);
        assert!(matches!(app.update_mascot_state(wake_at), MascotPose::WakeUp(_)));
        let after_hop = wake_at + mascot::WAKEUP_DURATION + Duration::from_millis(10);
        assert!(matches!(
            app.update_mascot_state(after_hop),
            MascotPose::Still(Eye::Open | Eye::Closed)
        ));
    }

    #[test]
    fn mouse_drag_can_scroll_to_select_offscreen_lines() {
        use crate::tui::view::draw;
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let body = (0..40)
            .map(|i| format!("row-{i:02} content"))
            .collect::<Vec<_>>()
            .join("\n");
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Design,
            message: crate::utils::ui::Message::Text(body),
        });
        let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        let inner = app.regions.pane_inner_rects[CircuitId::Design.index()];
        let bottom_row = inner.y + inner.height - 1;
        // Start dragging near the bottom row.
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inner.x + 14,
                row: bottom_row,
                modifiers: KeyModifiers::NONE,
            }),
            AppCommand::None
        );
        // Scroll up while holding left button -> selection stays active and scrolls upward!
        for _ in 0..5 {
            assert_eq!(
                app.handle_mouse(MouseEvent {
                    kind: MouseEventKind::ScrollUp,
                    column: inner.x,
                    row: inner.y,
                    modifiers: KeyModifiers::NONE,
                }),
                AppCommand::None
            );
        }
        // Dragging above the top border also scrolls upward further.
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: inner.x,
                row: inner.y.saturating_sub(1),
                modifiers: KeyModifiers::NONE,
            }),
            AppCommand::None
        );
        // Releasing copies MORE lines than fit in the viewport!
        let cmd = app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: inner.x,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        });
        match cmd {
            AppCommand::Copy(text) => {
                let count = text.lines().count();
                assert!(
                    count > inner.height as usize,
                    "expected multi-page selection > {} lines, got {count}: {text:?}",
                    inner.height
                );
                assert!(text.contains("row-39"), "{text}");
            }
            other => panic!("expected AppCommand::Copy, got {other:?}"),
        }
    }

    #[test]
    fn plan_circuit_navigation_and_queued_prompt_work_alongside_design_and_build() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        assert_eq!(app.active, CircuitId::Design);

        // Alt+2 selects Plan, Alt+3 selects Build, Alt+Tab cycles Design -> Plan -> Build -> Design.
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Plan);
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Build);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Design);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Plan);

        // Return to Design, then queue prompts from Plan and Build.
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT));
        let (tx_p, rx_p) = sync_channel(1);
        let (tx_b, rx_b) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Plan,
            request: PromptRequest::Confirm {
                prompt: "Audit GO — proceed to Plan?".into(),
                default_yes: true,
                reply: tx_p,
            },
        });
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Confirm {
                prompt: "Commit T-1?".into(),
                default_yes: true,
                reply: tx_b,
            },
        });
        assert_eq!(
            app.first_queued_background_prompt(),
            Some((CircuitId::Plan, "Audit GO — proceed to Plan?"))
        );
        // Cancelling Plan prompts leaves Build prompt intact.
        app.apply_event(TuiEvent::CancelPrompts {
            circuit: CircuitId::Plan,
        });
        assert_eq!(rx_p.recv().unwrap(), None);
        assert_eq!(
            app.first_queued_background_prompt(),
            Some((CircuitId::Build, "Commit T-1?"))
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
        assert!(app.active_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert_eq!(rx_b.recv().unwrap(), Some(true));
    }

    #[test]
    fn chat_mode_locks_to_single_tab_and_select_circuit_returns_to_design() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        // In CHAT mode (is_dev = false), Plan/Build/Split shortcuts are ignored.
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Design);
        assert!(!app.split);

        // In CODE mode, switching to Build works, and SelectCircuit(Design) returns to Design.
        app.status.is_dev = true;
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Build);
        app.apply_event(TuiEvent::SelectCircuit {
            circuit: CircuitId::Design,
        });
        assert_eq!(app.active, CircuitId::Design);

        // Returning to CHAT mode resets active tab and split state.
        app.active = CircuitId::Build;
        app.split = true;
        let mut chat_snap = super::StatusSnapshot::default();
        chat_snap.is_dev = false;
        app.set_status(chat_snap);
        assert_eq!(app.active, CircuitId::Design);
        assert!(!app.split);
    }

    #[test]
    fn plan_overlay_opens_via_alt_b_or_sidebar_click_scrolls_and_closes() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::layout::Rect;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.regions.sidebar = Rect::new(80, 1, 34, 20);
        app.regions.plan_window = Rect::new(5, 2, 100, 20);
        app.plan_overlay_max_scroll = 25;
        app.plan_overlay_page_h = 10;

        // Alt+B toggles overlay on.
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
        assert!(app.plan_overlay_open);

        // Scrolling keys work while overlay is open.
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.plan_overlay_scroll, 1);
        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert_eq!(app.plan_overlay_scroll, 9);
        app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        assert_eq!(app.plan_overlay_scroll, 25);
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.plan_overlay_scroll, 0);

        // Mouse wheel scrolls overlay, click inside keeps it open, click outside closes it.
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.plan_overlay_scroll, 3);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.plan_overlay_open);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!app.plan_overlay_open);

        // Clicking sidebar opens the full plan overlay.
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 85,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.plan_overlay_open);

        // Esc closes it.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.plan_overlay_open);
    }

    #[test]
    fn apply_display_prefs_initializes_all_buffers_and_preserves_split_across_mode_switches() {
        use super::DisplayPrefs;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_display_prefs(DisplayPrefs {
            show_thinking: false,
            show_tools: false,
            show_progress: false,
            split: true,
            mouse: false,
        });

        assert!(!app.show_thinking);
        assert!(app.fold_tools);
        assert!(!app.show_progress);
        assert!(!app.mouse_enabled);
        // Still in CHAT mode: split view is inactive, but split_pref is remembered.
        assert!(!app.split);
        assert!(app.split_pref);
        for circuit in CircuitId::ALL {
            assert!(
                app.buffer(circuit).default_fold_tools,
                "circuit {circuit:?} must fold new tools by default"
            );
        }

        // Entering CODE mode restores the persisted split preference.
        let mut dev_snap = super::StatusSnapshot::default();
        dev_snap.is_dev = true;
        app.set_status(dev_snap);
        assert!(app.split);

        // Returning to CHAT mode hides split view while keeping split_pref.
        let mut chat_snap = super::StatusSnapshot::default();
        chat_snap.is_dev = false;
        app.set_status(chat_snap);
        assert!(!app.split);
        assert!(app.split_pref);
    }
}

//! Pure state machine of the Ratatui UI: circuits, tabs, split view, modals,
//! input box, status bar snapshot, and mouse/keyboard routing.
use super::buffer::{CircuitBuffer, CopyLine};
use super::event::{ChatTabId, CircuitId, FIRST_CHAT_TAB, PromptRequest, TuiEvent};
use super::input::{EditStyle, InputAction, InputBox, ViMode};
use super::modal::{ActiveModal, ModalOutcome};
use crate::chat::StateFlags;
use crate::config::settings::{AutoMode, CodePane, StatusSegment};
use crate::harness::progress::HarnessProgress;
use crate::render::WrapJoin;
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
    /// A `:command` intended for PenPen's UI/controller (never sent or queued as a chat message).
    Command(String),
    Complete,
    LiveComplete,
    OpenFiles,
    OpenEditor,
    Abort,
    Quit,
    ToggleMouse(bool),
    SetAutoMode(AutoMode),
    Copy(String),
    /// Open a new chat tab (optionally loading a named session or switching to an open one).
    NewChatTab(Option<String>),
    /// Close the given chat tab.
    CloseChatTab(ChatTabId),
    /// Active chat tab changed (triggers an immediate status snapshot refresh).
    SelectChatTab(ChatTabId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotPose {
    Still(mascot::Eye),
    Idle(mascot::IdleFrame),
    WakeUp(Duration),
    Asking(mascot::Eye),
    Walking(mascot::WalkFrame),
    Celebrate(Duration),
}

#[derive(Debug, Clone)]
pub struct DiffPreview {
    pub circuit: CircuitId,
    pub title: String,
    pub lines: Vec<String>,
    pub copy_lines: Vec<CopyLine>,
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

/// Slices a line by terminal display columns `[col_start, col_end_inclusive]` without trimming.
fn slice_display_cols_raw(line: &str, col_start: usize, col_end_inclusive: usize) -> String {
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
    out
}

/// Extracts clean text from `CopyLine`s under `sel`: skips `chrome_only` lines, clips each line
/// to `[content_start, content_end)`, preserves internal blank lines without leading/trailing
/// bogus newlines, and rejoins soft-wrapped continuations via `WrapJoin`.
fn extract_copy_lines(lines: &[CopyLine], sel: &TextSelection) -> String {
    if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 || lines.is_empty() {
        return String::new();
    }
    let ((sc, sr), (ec, er)) = sel.ordered();
    if sr >= lines.len() {
        return String::new();
    }
    let max_col = (sel.bounds.width as usize).saturating_sub(1);
    let end_r = er.min(lines.len() - 1);

    let mut out = String::new();
    let mut has_emitted = false;
    let mut prev_reached_content_end = false;
    let mut pending_blank_lines = 0usize;

    for idx in sr..=end_r {
        let line = &lines[idx];
        if line.chrome_only {
            continue;
        }
        let sel_start = if idx == sr { sc.min(max_col) } else { 0 };
        let sel_end_excl = if idx == end_r {
            ec.min(max_col).saturating_add(1)
        } else {
            usize::MAX / 2
        };

        let is_blank_content = line.content_start >= line.content_end;
        if is_blank_content {
            if has_emitted {
                pending_blank_lines += 1;
                prev_reached_content_end = false;
            }
            continue;
        }

        let eff_start = sel_start.max(line.content_start);
        let eff_end_excl = sel_end_excl.min(line.content_end);
        if eff_start >= eff_end_excl {
            continue;
        }

        // Preserve trailing spaces when the next selected visual line continues directly
        // (`WrapJoin::Direct`), e.g. code wrapped right after a space.
        let next_joins_direct = idx < end_r
            && eff_end_excl >= line.content_end
            && lines
                .get(idx + 1)
                .is_some_and(|n| !n.chrome_only && n.wrap_join == WrapJoin::Direct);

        let raw_slice = slice_display_cols_raw(&line.text, eff_start, eff_end_excl - 1);
        let piece = if next_joins_direct {
            raw_slice
        } else {
            raw_slice.trim_end().to_string()
        };

        if has_emitted {
            if pending_blank_lines > 0 {
                for _ in 0..=pending_blank_lines {
                    out.push('\n');
                }
                pending_blank_lines = 0;
            } else {
                let continuous = prev_reached_content_end && eff_start == line.content_start;
                let join = if continuous {
                    line.wrap_join
                } else {
                    WrapJoin::Newline
                };
                match join {
                    WrapJoin::Newline => out.push('\n'),
                    WrapJoin::Space => {
                        if !out.ends_with(char::is_whitespace)
                            && !piece.starts_with(char::is_whitespace)
                        {
                            out.push(' ');
                        }
                    }
                    WrapJoin::Direct => {}
                }
            }
        }

        out.push_str(&piece);
        has_emitted = true;
        prev_reached_content_end = eff_end_excl >= line.content_end;
    }

    out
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
            let c1 = if doc_r == er {
                ec.min(max_rel_c)
            } else {
                max_rel_c
            };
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
    pub review_running: bool,
    pub reviews_enabled: bool,
    pub code_split: Vec<CodePane>,
    pub progress: Option<HarnessProgress>,
    pub auto_mode: AutoMode,
    pub auto_modes: Vec<AutoMode>,
    pub mascot_speech_chance: u8,
    pub attachments: Vec<String>,
    /// Live `(id, title)` list for open CHAT mode tabs, refreshed from each tab's conversation.
    pub chat_tab_titles: Vec<(ChatTabId, String)>,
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
            review_running: false,
            reviews_enabled: true,
            code_split: CodePane::DEFAULT_SPLIT.to_vec(),
            progress: None,
            auto_mode: AutoMode::Normal,
            auto_modes: AutoMode::DEFAULT_CYCLE.to_vec(),
            mascot_speech_chance: crate::config::settings::DEFAULT_MASCOT_SPEECH_CHANCE,
            attachments: Vec::new(),
            chat_tab_titles: Vec::new(),
        }
    }
}

/// One independent chat tab in CHAT mode, with its own conversation buffer, queued follow-up,
/// and unsent input draft.
#[derive(Debug)]
pub struct ChatTab {
    pub id: ChatTabId,
    pub title: String,
    pub buffer: CircuitBuffer,
    pub pending_input: Option<String>,
    pub pending_interrupt_requested: bool,
    pub input_draft: String,
}

impl ChatTab {
    pub fn new(id: ChatTabId, title: impl Into<String>, fold_tools: bool) -> Self {
        let mut buffer = CircuitBuffer::default();
        buffer.set_all_tools_folded(fold_tools);
        Self {
            id,
            title: title.into(),
            buffer,
            pending_input: None,
            pending_interrupt_requested: false,
            input_draft: String::new(),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct LayoutRegions {
    pub code_tabs: [Rect; CircuitId::COUNT],
    pub chat_tabs: Vec<(ChatTabId, Rect)>,
    pub btn_new_tab: Rect,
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
    pub chat_pane_rect: Rect,
    pub chat_pane_inner_rect: Rect,
}

/// A prompt waiting to open once the current modal finishes or its tab is selected.
#[derive(Debug)]
pub struct QueuedPrompt {
    pub circuit: CircuitId,
    pub request: PromptRequest,
    pub global: bool,
}

pub struct TuiApp {
    pub buffers: [CircuitBuffer; CircuitId::COUNT],
    pub chat_tabs: Vec<ChatTab>,
    pub active_chat_tab: ChatTabId,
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
    pub queued_prompts: VecDeque<QueuedPrompt>,
    /// Circuit whose floating viewer (`Diff`/`Viewer`) just closed, so its immediate
    /// follow-up menu (e.g. returning from `Show diff` to `Commit these changes?`)
    /// reopens right where the user is instead of queueing behind a tab banner.
    reopen_prompt_circuit: Option<CircuitId>,
    pub diff_preview: Option<DiffPreview>,
    pub status: StatusSnapshot,
    pub regions: LayoutRegions,
    pub blink: mascot::BlinkSchedule,
    pub idle: mascot::IdleSchedule,
    pub walk: mascot::WalkSchedule,
    pub celebrate_style: mascot::CelebrateStyle,
    pub mascot_offset: i8,
    pub speech: Option<mascot::SpeechBubble>,
    pub walking_since: Option<Instant>,
    pub celebrate_since: Option<Instant>,
    pub wakeup_since: Option<Instant>,
    pub last_activity: Instant,
    pub next_idle_quip_at: Option<Instant>,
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

    fn take_active_pending_input(&mut self) -> Option<String> {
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

    fn set_active_pending_interrupt(&mut self, value: bool) {
        if self.status.is_dev {
            self.pending_interrupt_requested = value;
        } else if let Some(tab) = self.chat_tab_mut(self.active_chat_tab) {
            tab.pending_interrupt_requested = value;
        }
    }

    fn queue_active_pending_input(&mut self, line: String) {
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

    /// The visible CODE-mode tabs in display order (`Spec`, `Plan`, `Exec`, and `Review`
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

    pub fn is_mascot_walking(&self) -> bool {
        if self.status.is_dev {
            self.buffer(CircuitId::Design).is_active()
                || self.buffer(CircuitId::Plan).spinner.is_some()
                || self.buffer(CircuitId::Build).spinner.is_some()
                || self.buffer(CircuitId::Review).spinner.is_some()
                || self.status.plan_running
                || self.status.build_running
                || self.status.review_running
        } else {
            self.chat_tabs.iter().any(|t| t.buffer.is_active())
        }
    }

    pub fn is_mascot_asking(&self) -> bool {
        let fg_active = self.buffer(self.submit_target()).is_active();
        self.active_modal.is_some()
            || (!self.queued_prompts.is_empty() && !fg_active)
            || (!self.is_mascot_walking() && mascot::mood() == mascot::Eye::Surprised)
    }

    pub fn note_activity(&mut self, now: Instant) {
        let was_idle =
            now.saturating_duration_since(self.last_activity) >= mascot::IDLE_FIRST_DELAY;
        self.last_activity = now;
        self.next_idle_quip_at = None;
        self.idle.reset_at(self.mascot_offset);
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
                self.walk.reset_at(now, self.mascot_offset);
                self.trigger_mascot_speech(mascot::SpeechTrigger::Thinking, now);
            }
            let walk_eye = match mascot::mood() {
                mascot::Eye::PokerFace => mascot::Eye::PokerFace,
                _ => self.blink.eye_at(now, mascot::Eye::Open),
            };
            let walked = now.saturating_duration_since(since);
            let frame = self.walk.frame_at(now, walked, walk_eye);
            self.mascot_offset = frame.pos_offset();
            return MascotPose::Walking(frame);
        }
        if let Some(since) = self.walking_since.take() {
            let walked = now.saturating_duration_since(since);
            let mood = mascot::mood();
            if walked >= Duration::from_millis(150)
                && !matches!(
                    mood,
                    mascot::Eye::KnockedOut | mascot::Eye::PokerFace | mascot::Eye::Annoyed
                )
            {
                self.celebrate_style = mascot::CelebrateStyle::random();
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
            self.idle.sync_offset(self.mascot_offset);
            let blink_eye = self.blink.eye_at(now, mascot::Eye::Open);
            let frame = self.idle.frame_at(now, idle_elapsed, blink_eye);
            self.mascot_offset = frame.pos_offset;
            if frame.action == mascot::IdleAction::Sleep {
                self.speech = None;
                return MascotPose::Idle(frame);
            }
            let due_quip =
                self.speech.is_none() && self.next_idle_quip_at.is_none_or(|due| now >= due);
            if due_quip {
                self.next_idle_quip_at = Some(now + mascot::random_idle_quip_delay());
                self.trigger_mascot_speech(mascot::SpeechTrigger::Idle, now);
            }
            return MascotPose::Idle(frame);
        }
        let mood = mascot::mood();
        let eye = self.blink.eye_at(now, mood);
        MascotPose::Still(eye)
    }

    fn record_submitted_entry(&mut self, target: CircuitId, line: &str) {
        self.speech = None;
        if !line.trim_start().starts_with(':') {
            mascot::set_mood(mascot::Eye::Open);
        }
        if self.status.is_dev && target == CircuitId::Design {
            self.active = CircuitId::Design;
        }
        if line.trim_start().starts_with(':') {
            self.buffer_mut(target).push_command(line.to_string());
        } else {
            self.buffer_mut(target).push_user(line.to_string());
        }
    }

    /// Dispatches any queued prompt on the active foreground target once its turn finishes.
    pub fn take_ready_pending_input(&mut self) -> Option<String> {
        let target = self.submit_target();
        if self.buffer(target).is_active() {
            return None;
        }
        let line = self.take_active_pending_input()?;
        self.record_submitted_entry(target, &line);
        self.buffer_mut(target).busy = true;
        Some(line)
    }

    /// Dispatches queued prompts for any idle circuit or chat tab (including background chat tabs).
    pub fn take_ready_pending_inputs(&mut self) -> Vec<(CircuitId, String)> {
        let mut ready = Vec::new();
        if !self.buffers[CircuitId::Design.index()].is_active()
            && let Some(line) = self.pending_input.take()
        {
            self.pending_interrupt_requested = false;
            self.record_submitted_entry(CircuitId::Design, &line);
            self.buffers[CircuitId::Design.index()].busy = true;
            ready.push((CircuitId::Design, line));
        }
        let chat_ready: Vec<(ChatTabId, String)> = self
            .chat_tabs
            .iter_mut()
            .filter_map(|tab| {
                if tab.buffer.is_active() {
                    return None;
                }
                let line = tab.pending_input.take()?;
                tab.pending_interrupt_requested = false;
                Some((tab.id, line))
            })
            .collect();
        for (id, line) in chat_ready {
            let target = CircuitId::Chat(id);
            self.record_submitted_entry(target, &line);
            self.buffer_mut(target).busy = true;
            ready.push((target, line));
        }
        ready
    }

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

    fn cancel_prompts_for(&mut self, circuit: CircuitId) {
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

    pub fn queued_prompt_count(&self, circuit: CircuitId) -> usize {
        self.queued_prompts
            .iter()
            .filter(|q| q.circuit == circuit)
            .count()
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

    fn has_queued_prompt_for(&self, circuit: CircuitId) -> bool {
        self.queued_prompts.iter().any(|q| q.circuit == circuit)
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

    pub fn apply_event(&mut self, event: TuiEvent) {
        self.note_activity(Instant::now());
        match event {
            TuiEvent::UserMessage { circuit, text } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_user(text);
                buf.bump_unread(visible);
            }
            TuiEvent::Busy { circuit, busy } => {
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
            TuiEvent::Show { circuit, message } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                match &message {
                    crate::utils::ui::Message::Note(crate::utils::ui::Kind::Warning, _) => {
                        if mascot::mood() != mascot::Eye::KnockedOut {
                            mascot::set_mood(mascot::Eye::PokerFace);
                        }
                        self.trigger_mascot_speech(mascot::SpeechTrigger::Warning, Instant::now());
                    }
                    crate::utils::ui::Message::Note(crate::utils::ui::Kind::Failed, _) => {
                        if mascot::mood() != mascot::Eye::KnockedOut {
                            mascot::set_mood(mascot::Eye::PokerFace);
                        }
                        self.trigger_mascot_speech(mascot::SpeechTrigger::Error, Instant::now());
                    }
                    crate::utils::ui::Message::Note(crate::utils::ui::Kind::Dim, text)
                        if text.trim() == "Interrupted." =>
                    {
                        if mascot::mood() != mascot::Eye::KnockedOut {
                            mascot::set_mood(mascot::Eye::Annoyed);
                        }
                        self.trigger_mascot_speech(
                            mascot::SpeechTrigger::Interrupted,
                            Instant::now(),
                        );
                    }
                    _ => {}
                }
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_message(message);
                buf.bump_unread(visible);
            }
            TuiEvent::StyledLines { circuit, lines } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_styled(lines);
                buf.bump_unread(visible);
            }
            TuiEvent::StreamStart { circuit } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                self.buffer_mut(circuit).stream_start();
            }
            TuiEvent::StreamChunk { circuit, chunk } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.stream_chunk(chunk);
                buf.bump_unread(visible);
            }
            TuiEvent::StreamEnd { circuit } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                self.buffer_mut(circuit).stream_end();
            }
            TuiEvent::Spinner { circuit, message } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                self.buffer_mut(circuit).set_spinner(message);
            }
            TuiEvent::Step { circuit, text } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                let visible = self.is_visible(circuit);
                let buf = self.buffer_mut(circuit);
                buf.push_step(text);
                buf.bump_unread(visible);
            }
            TuiEvent::StartLine { circuit } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                self.buffer_mut(circuit).start_line();
            }
            TuiEvent::Error { circuit, text } => {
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
            TuiEvent::Prompt {
                circuit,
                request,
                global,
            } => {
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
            TuiEvent::CancelPrompts { circuit } => {
                self.cancel_prompts_for(circuit);
            }
            TuiEvent::DiffPreview { circuit, preview } => {
                self.diff_preview = preview.map(|(title, lines)| {
                    let copy_lines = lines.iter().cloned().map(CopyLine::plain).collect();
                    DiffPreview {
                        circuit,
                        title,
                        lines,
                        copy_lines,
                        scroll: 0,
                        last_page_h: 16,
                    }
                });
            }
            TuiEvent::ToolEnd { circuit } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                self.buffer_mut(circuit).tool_end();
            }
            TuiEvent::SelectCircuit { circuit } => {
                self.select_circuit(circuit);
            }
            TuiEvent::Clear { circuit } => {
                if !self.has_circuit(circuit) {
                    return;
                }
                self.buffer_mut(circuit).clear();
            }
            TuiEvent::AddChatTab { id, title, select } => {
                self.add_chat_tab(id, title, select);
            }
            TuiEvent::RemoveChatTab { id } => {
                self.remove_chat_tab(id);
            }
            TuiEvent::SelectChatTab { id } => {
                self.select_chat_tab(id);
            }
            TuiEvent::Notice(text) => {
                if text.starts_with("Error:") {
                    if mascot::mood() != mascot::Eye::KnockedOut {
                        mascot::set_mood(mascot::Eye::PokerFace);
                    }
                    self.trigger_mascot_speech(mascot::SpeechTrigger::Error, Instant::now());
                }
                self.set_notice(text);
            }
            TuiEvent::OpenBuildPrompt => {
                if !self.open_next_background_prompt() {
                    self.set_notice("No pending prompt.");
                }
            }
            TuiEvent::Shutdown => {
                self.should_quit = true;
            }
            TuiEvent::ResetQuitRequest => {
                self.quit_requested = false;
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
        let rest = match crate::repl::canonical_command(cmd) {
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
                let finished_viewer = modal.is_diff().then_some(modal.circuit);
                self.active_modal = None;
                self.reopen_prompt_circuit = finished_viewer;
                self.promote_waiting_modal();
            }
            return AppCommand::None;
        }

        self.reopen_prompt_circuit = None;

        if self.status.is_dev && self.plan_overlay_open {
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
        match (key.code, key.modifiers) {
            (KeyCode::Char(d @ '1'..='9'), KeyModifiers::ALT) => {
                let idx = (d as u8 - b'1') as usize;
                if self.status.is_dev {
                    if let Some(&circuit) = self.visible_code_tabs().get(idx) {
                        self.select_circuit(circuit);
                    }
                    return AppCommand::None;
                }
                if let Some(id) = self.select_chat_tab_by_index(idx) {
                    return AppCommand::SelectChatTab(id);
                }
                return AppCommand::None;
            }
            (KeyCode::F(n @ 1..=9), _) => {
                let idx = (n - 1) as usize;
                if self.status.is_dev {
                    if let Some(&circuit) = self.visible_code_tabs().get(idx) {
                        self.select_circuit(circuit);
                    }
                    return AppCommand::None;
                }
                if let Some(id) = self.select_chat_tab_by_index(idx) {
                    return AppCommand::SelectChatTab(id);
                }
                return AppCommand::None;
            }
            (KeyCode::Tab, KeyModifiers::ALT)
            | (KeyCode::Tab, KeyModifiers::CONTROL)
            | (KeyCode::Char(']'), KeyModifiers::ALT)
            | (KeyCode::PageDown, KeyModifiers::CONTROL) => {
                if self.status.is_dev {
                    let tabs = self.visible_code_tabs();
                    let cur = tabs.iter().position(|&c| c == self.active).unwrap_or(0);
                    let next = tabs[(cur + 1) % tabs.len()];
                    self.select_circuit(next);
                    return AppCommand::None;
                }
                if let Some(id) = self.cycle_chat_tab(1) {
                    return AppCommand::SelectChatTab(id);
                }
                return AppCommand::None;
            }
            (KeyCode::BackTab, KeyModifiers::ALT)
            | (KeyCode::Char('['), KeyModifiers::ALT)
            | (KeyCode::PageUp, KeyModifiers::CONTROL) => {
                if self.status.is_dev {
                    let tabs = self.visible_code_tabs();
                    let cur = tabs.iter().position(|&c| c == self.active).unwrap_or(0);
                    let prev = tabs[(cur + tabs.len() - 1) % tabs.len()];
                    self.select_circuit(prev);
                    return AppCommand::None;
                }
                if let Some(id) = self.cycle_chat_tab(-1) {
                    return AppCommand::SelectChatTab(id);
                }
                return AppCommand::None;
            }
            (KeyCode::Char('n'), KeyModifiers::ALT) => {
                if !self.status.is_dev {
                    return AppCommand::NewChatTab(None);
                }
                return AppCommand::None;
            }
            (KeyCode::Char('w'), KeyModifiers::ALT) => {
                if !self.status.is_dev {
                    if self.chat_tabs.len() <= 1 {
                        self.set_notice("Last chat tab — use :new to reset or :exit to quit");
                        return AppCommand::None;
                    }
                    return AppCommand::CloseChatTab(self.active_chat_tab);
                }
                return AppCommand::None;
            }
            (KeyCode::Char('s'), KeyModifiers::ALT) => {
                self.toggle_split();
                return AppCommand::None;
            }
            (KeyCode::Char('p'), KeyModifiers::ALT) => {
                if self.status.is_dev {
                    self.toggle_plan_overlay();
                }
                return AppCommand::None;
            }
            (KeyCode::Char('b'), KeyModifiers::ALT) => {
                if self.status.is_dev {
                    self.show_progress = !self.show_progress;
                    let state = if self.show_progress {
                        "shown"
                    } else {
                        "hidden"
                    };
                    self.set_notice(format!("Progress panel {state}"));
                }
                return AppCommand::None;
            }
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
                return AppCommand::None;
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
                return AppCommand::None;
            }
            (KeyCode::Char('f'), KeyModifiers::ALT) => {
                return AppCommand::OpenFiles;
            }
            (KeyCode::Char('a'), KeyModifiers::ALT) => {
                let prev_tab = self.active_chat_tab;
                if !self.open_next_background_prompt() {
                    let msg = if self.status.is_dev {
                        "No pending plan or build prompt"
                    } else {
                        "No pending background prompt"
                    };
                    self.set_notice(msg);
                    return AppCommand::None;
                }
                if !self.status.is_dev && self.active_chat_tab != prev_tab {
                    return AppCommand::SelectChatTab(self.active_chat_tab);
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
                return AppCommand::None;
            }
            _ => {}
        }

        // While a prompt is queued during an active reply, Enter on empty input interrupts
        // the current turn so the queued prompt runs immediately; Esc restores it for editing.
        // Never intercept while typing a Vi `:command`.
        if self.active_pending_input().is_some()
            && self.input.is_empty()
            && self.input.completion.is_none()
            && !self.input.is_vi_command()
        {
            let target = self.submit_target();
            if key.code == KeyCode::Enter && key.modifiers == KeyModifiers::NONE {
                if self.buffer(target).is_active() {
                    self.set_active_pending_interrupt(true);
                    self.set_notice("Interrupting reply to send queued prompt...");
                    return AppCommand::Abort;
                }
                if let Some(line) = self.take_ready_pending_input() {
                    return AppCommand::Submit(line);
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
                if let Some(cmd) = self.try_handle_tab_command(&line) {
                    return cmd;
                }
                if line.trim() == ":answer" {
                    let prev_tab = self.active_chat_tab;
                    if !self.open_next_background_prompt() {
                        self.set_notice("No pending background prompt.");
                        return AppCommand::None;
                    }
                    if !self.status.is_dev && self.active_chat_tab != prev_tab {
                        return AppCommand::SelectChatTab(self.active_chat_tab);
                    }
                    return AppCommand::None;
                }
                // `:commands` control the UI/session — never send or queue them as chat messages.
                if crate::repl::parse_command(&line).is_some() {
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
                    let max_doc_row = self.selection_line_count(sel.target).saturating_sub(1);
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
                    let max_doc_row = self.selection_line_count(sel.target).saturating_sub(1);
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
                            let finished_viewer = Some(modal.circuit);
                            if let Some(m) = self.active_modal.take() {
                                m.cancel();
                            }
                            self.reopen_prompt_circuit = finished_viewer;
                            self.promote_waiting_modal();
                        }
                        return AppCommand::None;
                    }
                    if modal.contains_list_point(col, row) {
                        self.selection = None;
                        if modal.handle_click(col, row) == ModalOutcome::Finished {
                            let finished_viewer = modal.is_diff().then_some(modal.circuit);
                            self.active_modal = None;
                            self.reopen_prompt_circuit = finished_viewer;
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
                    self.progress_scroll = (self.progress_scroll + 3).min(self.progress_max_scroll);
                } else {
                    let target = self.circuit_at(col, row).unwrap_or(self.active);
                    self.buffer_mut(target).scroll_down(3);
                }
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                if !self.status.is_dev
                    && let Some(&(id, _)) = self
                        .regions
                        .chat_tabs
                        .iter()
                        .find(|(_, rect)| contains(*rect, col, row))
                {
                    self.selection = None;
                    if self.chat_tabs.len() <= 1 {
                        self.set_notice("Last chat tab — use :new to reset or :exit to quit");
                        return AppCommand::None;
                    }
                    return AppCommand::CloseChatTab(id);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !self.status.is_dev
                    && let Some(&(id, _)) = self
                        .regions
                        .chat_tabs
                        .iter()
                        .find(|(_, rect)| contains(*rect, col, row))
                {
                    self.selection = None;
                    if self.select_chat_tab(id) {
                        return AppCommand::SelectChatTab(id);
                    }
                } else if !self.status.is_dev && contains(self.regions.btn_new_tab, col, row) {
                    self.selection = None;
                    return AppCommand::NewChatTab(None);
                } else if let Some(circuit) = self
                    .visible_code_tabs()
                    .into_iter()
                    .find(|c| contains(self.regions.code_tabs[c.index()], col, row))
                {
                    self.selection = None;
                    self.select_circuit(circuit);
                } else if contains(self.regions.btn_split, col, row) {
                    self.selection = None;
                    self.toggle_split();
                } else if contains(self.regions.btn_think, col, row) {
                    self.selection = None;
                    self.show_thinking = !self.show_thinking;
                    for buf in &mut self.buffers {
                        buf.clear_thinking_fold_overrides();
                    }
                    for tab in &mut self.chat_tabs {
                        tab.buffer.clear_thinking_fold_overrides();
                    }
                } else if contains(self.regions.btn_tools, col, row) {
                    self.selection = None;
                    self.fold_tools = !self.fold_tools;
                    let fold = self.fold_tools;
                    for buf in &mut self.buffers {
                        buf.set_all_tools_folded(fold);
                    }
                    for tab in &mut self.chat_tabs {
                        tab.buffer.set_all_tools_folded(fold);
                    }
                } else if contains(self.regions.btn_mouse, col, row) {
                    self.selection = None;
                    self.mouse_enabled = !self.mouse_enabled;
                    return AppCommand::ToggleMouse(self.mouse_enabled);
                } else if contains(self.regions.prompt_banner, col, row) {
                    self.selection = None;
                    let prev_tab = self.active_chat_tab;
                    if self.open_next_background_prompt()
                        && !self.status.is_dev
                        && self.active_chat_tab != prev_tab
                    {
                        return AppCommand::SelectChatTab(self.active_chat_tab);
                    }
                } else if self.status.is_dev && contains(self.regions.sidebar, col, row) {
                    self.selection = None;
                    self.open_plan_overlay();
                } else if self.active_pending_input().is_some()
                    && contains(self.regions.pending_bar, col, row)
                {
                    self.selection = None;
                    let target = self.submit_target();
                    if self.buffer(target).is_active() {
                        self.set_active_pending_interrupt(true);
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
        let max_doc_row = self.selection_line_count(sel.target).saturating_sub(1);
        let doc_row = (scroll_top + rel_row).min(max_doc_row);
        if let Some(sel) = &mut self.selection {
            sel.end = (sel.last_drag_col, doc_row);
            sel.active = true;
        }
    }

    fn pane_inner_rect_for(&self, circuit: CircuitId) -> Rect {
        if circuit.is_chat() {
            self.regions.chat_pane_inner_rect
        } else {
            self.regions.pane_inner_rects[circuit.index()]
        }
    }

    pub fn selection_copy_lines(&self, target: SelectionTarget) -> Option<&[CopyLine]> {
        match target {
            SelectionTarget::Circuit(c) => {
                let lines = &self.buffer(c).last_copy_lines;
                (!lines.is_empty()).then_some(lines.as_slice())
            }
            SelectionTarget::DiffPreview => {
                self.diff_preview.as_ref().map(|d| d.copy_lines.as_slice())
            }
            SelectionTarget::DiffModal => {
                self.active_modal.as_ref().and_then(|m| m.diff_copy_lines())
            }
        }
    }

    pub fn selection_scroll_top(&self, target: SelectionTarget) -> usize {
        match target {
            SelectionTarget::Circuit(c) => {
                let buf = self.buffer(c);
                let h = self.pane_inner_rect_for(c).height as usize;
                let total = buf.last_copy_lines.len().max(buf.last_total_lines);
                let max_scroll = total.saturating_sub(h);
                max_scroll.saturating_sub(buf.scroll_from_bottom.min(max_scroll))
            }
            SelectionTarget::DiffPreview => self.diff_preview.as_ref().map_or(0, |d| d.scroll),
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
                buf.last_copy_lines.len().max(buf.last_total_lines)
            }
            SelectionTarget::DiffPreview => {
                self.diff_preview.as_ref().map_or(0, |d| d.copy_lines.len())
            }
            SelectionTarget::DiffModal => self
                .active_modal
                .as_ref()
                .and_then(|m| m.diff_copy_lines())
                .map_or(0, |l| l.len()),
        }
    }

    fn scroll_selection_target(&mut self, target: SelectionTarget, delta: isize) {
        match target {
            SelectionTarget::Circuit(c) => {
                let h = self.pane_inner_rect_for(c).height as usize;
                let buf = self.buffer_mut(c);
                let total = buf.last_copy_lines.len().max(buf.last_total_lines);
                let max_scroll = total.saturating_sub(h);
                if delta < 0 {
                    buf.scroll_from_bottom = buf
                        .scroll_from_bottom
                        .saturating_add(delta.unsigned_abs())
                        .min(max_scroll);
                } else {
                    buf.scroll_from_bottom = buf.scroll_from_bottom.saturating_sub(delta as usize);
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
        if !self.status.is_dev {
            let inner = self.regions.chat_pane_inner_rect;
            if contains(inner, col, row) {
                return Some((
                    SelectionTarget::Circuit(CircuitId::Chat(self.active_chat_tab)),
                    inner,
                ));
            }
            return None;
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
            let mut s_col = w_start.saturating_sub(bounds.x) as usize;
            let mut e_col = w_end.saturating_sub(bounds.x) as usize;
            let mut valid = true;
            if let Some(meta) = self
                .selection_copy_lines(target)
                .and_then(|lines| lines.get(doc_row))
            {
                if meta.chrome_only
                    || meta.content_start >= meta.content_end
                    || doc_col < meta.content_start
                    || doc_col >= meta.content_end
                {
                    valid = false;
                } else {
                    s_col = s_col.max(meta.content_start);
                    e_col = e_col.min(meta.content_end - 1);
                    if s_col > e_col {
                        valid = false;
                    }
                }
            }
            self.last_click = None;
            if valid {
                let sel = TextSelection {
                    target,
                    bounds,
                    start: (s_col, doc_row),
                    end: (e_col, doc_row),
                    active: true,
                    dragging: false,
                    drag_edge_dir: 0,
                    last_drag_col: doc_col,
                };
                self.selection = Some(sel);
                return self.copy_selection(&sel);
            }
            self.selection = None;
            return AppCommand::None;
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
        let Some(lines) = self.selection_copy_lines(sel.target) else {
            let scroll_top = self.selection_scroll_top(sel.target);
            return self.screen_grid.extract_visible(sel, scroll_top);
        };
        extract_copy_lines(lines, sel)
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
        let target = if !self.status.is_dev {
            let inner = self.regions.chat_pane_inner_rect;
            contains(inner, col, row).then_some((CircuitId::Chat(self.active_chat_tab), inner))
        } else {
            CircuitId::ALL.into_iter().find_map(|circuit| {
                let inner = self.regions.pane_inner_rects[circuit.index()];
                contains(inner, col, row).then_some((circuit, inner))
            })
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
        if !self.status.is_dev {
            return contains(self.regions.chat_pane_rect, col, row)
                .then_some(CircuitId::Chat(self.active_chat_tab));
        }
        CircuitId::ALL
            .into_iter()
            .find(|circuit| contains(self.regions.pane_rects[circuit.index()], col, row))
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
    use crate::tui::event::{CircuitId, FIRST_CHAT_TAB, PromptRequest, TuiEvent};
    use crate::tui::input::EditStyle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    #[test]
    fn global_prompt_opens_immediately_on_any_tab_and_promotes_after_active_modal() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.active = CircuitId::Design;

        // Global prompt from Build opens immediately even while viewing Spec (no background banner).
        let (tx, rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Choose {
                title: "Work finished".into(),
                options: vec!["Merge".into(), "Discard and quit".into()],
                reply: tx,
            },
            global: true,
        });
        assert!(app.active_modal.is_some());
        assert!(app.first_queued_background_prompt().is_none());

        // A second global prompt while a modal is already open waits, then auto-opens on close.
        let (tx2, rx2) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Confirm {
                prompt: "Delete branch?".into(),
                default_yes: false,
                reply: tx2,
            },
            global: true,
        });
        assert_eq!(app.queued_prompt_count(CircuitId::Build), 1);

        // Answer first modal -> second global modal opens immediately on Spec.
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        assert_eq!(rx.recv().unwrap(), Some(1));
        assert!(app.active_modal.is_some());

        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert_eq!(rx2.recv().unwrap(), Some(true));
        assert!(app.active_modal.is_none());
    }

    #[test]
    fn show_diff_overlay_opens_immediately_on_current_tab_and_reopens_parent_menu() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.active = CircuitId::Design;

        // Floating Diff viewer from Build opens immediately even while user is on Spec.
        let (tx_diff, rx_diff) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Diff {
                title: "Feature diff".into(),
                lines: vec!["@@ -1 +1 @@".into(), "-old".into(), "+new".into()],
                reply: tx_diff,
            },
            global: false,
        });
        assert!(app.active_modal.as_ref().is_some_and(|m| m.is_diff()));
        assert!(app.first_queued_background_prompt().is_none());

        // Closing the diff window remembers the circuit so its returning menu opens right here.
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(rx_diff.recv().unwrap(), Some(()));
        assert!(app.active_modal.is_none());

        let (tx_menu, rx_menu) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Choose {
                title: "Commit these changes?".into(),
                options: vec!["Show the diff".into(), "Commit".into()],
                reply: tx_menu,
            },
            global: false,
        });
        assert!(app.active_modal.is_some());
        assert!(app.first_queued_background_prompt().is_none());

        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        assert_eq!(rx_menu.recv().unwrap(), Some(1));
    }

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
            global: false,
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
            global: false,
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
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
        assert!(!app.show_thinking);
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
        assert_eq!(cmd, AppCommand::ToggleMouse(false));
        assert!(!app.mouse_enabled);
    }

    #[test]
    fn queues_prompt_during_reply_and_interrupts_on_enter() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: true,
        });
        for c in "follow up".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::None);
        assert_eq!(app.active_pending_input(), Some("follow up"));

        // Pressing Enter again on empty input interrupts the model.
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::Abort);
        assert!(app.active_pending_interrupt_requested());

        // Once the current turn ends, the queued prompt flushes cleanly.
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: false,
        });
        assert_eq!(app.take_ready_pending_input().as_deref(), Some("follow up"));
        assert!(app.active_pending_input().is_none());
    }

    #[test]
    fn mascot_celebrates_after_walking_then_rests() {
        use super::MascotPose;
        use std::time::{Duration, Instant};

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        let t0 = Instant::now();
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: true,
        });
        assert!(matches!(
            app.update_mascot_state(t0),
            MascotPose::Walking(..)
        ));

        let t1 = t0 + Duration::from_millis(400);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: false,
        });
        assert!(matches!(
            app.update_mascot_state(t1),
            MascotPose::Celebrate(_)
        ));

        let t2 = t1 + Duration::from_millis(900);
        assert!(matches!(app.update_mascot_state(t2), MascotPose::Still(_)));
    }

    #[test]
    fn mascot_shows_pokerface_on_warning_or_failure_and_annoyed_on_interrupt() {
        use super::MascotPose;
        use crate::utils::mascot::{self, Eye};
        use crate::utils::ui::{Kind, Message};
        use std::time::{Duration, Instant};

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        let t0 = Instant::now();
        mascot::set_mood(Eye::Open);

        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: true,
        });
        assert!(matches!(
            app.update_mascot_state(t0),
            MascotPose::Walking(..)
        ));

        // Warning during a turn gives PenPen a pokerface and suppresses celebration at turn end.
        app.apply_event(TuiEvent::Show {
            circuit: chat,
            message: Message::Note(Kind::Warning, "careful".into()),
        });
        assert_eq!(mascot::mood(), Eye::PokerFace);

        let t1 = t0 + Duration::from_millis(400);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: false,
        });
        assert!(matches!(
            app.update_mascot_state(t1),
            MascotPose::Still(Eye::PokerFace)
        ));

        // Interrupting mid-turn makes PenPen look annoyed `( = >` instead of celebrating.
        mascot::set_mood(Eye::Open);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: true,
        });
        let _ = app.update_mascot_state(t1);
        app.apply_event(TuiEvent::Show {
            circuit: chat,
            message: Message::Note(Kind::Dim, "Interrupted.".into()),
        });
        assert_eq!(mascot::mood(), Eye::Annoyed);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: false,
        });
        assert!(matches!(
            app.update_mascot_state(t1 + Duration::from_millis(400)),
            MascotPose::Still(Eye::Annoyed)
        ));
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
            global: false,
        });
        assert!(matches!(
            app.update_mascot_state(now),
            MascotPose::Asking(_)
        ));

        app.open_next_prompt(Some(CircuitId::Build));
        assert!(matches!(
            app.update_mascot_state(now),
            MascotPose::Asking(_)
        ));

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

        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: true,
        });
        for c in "next".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::None
        );
        assert_eq!(app.active_pending_input(), Some("next"));

        // Ctrl+C while busy aborts and returns the queued text to the input box.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            AppCommand::Abort
        );
        assert!(app.active_pending_input().is_none());
        assert_eq!(app.input.text(), "next");

        // Ctrl+C while idle clears the input box.
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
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
            global: false,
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
        assert_eq!(
            app.status.auto_modes,
            vec![AutoMode::Normal, AutoMode::Test, AutoMode::YesMan]
        );

        let backtab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(
            app.handle_key(backtab),
            AppCommand::SetAutoMode(AutoMode::Test)
        );
        assert_eq!(
            app.handle_key(backtab),
            AppCommand::SetAutoMode(AutoMode::YesMan)
        );
        assert_eq!(
            app.handle_key(backtab),
            AppCommand::SetAutoMode(AutoMode::Normal)
        );

        // If set to YOLO externally (via `:auto yolo`), Shift+Tab returns to first configured mode.
        app.status.auto_mode = AutoMode::Yolo;
        assert_eq!(
            app.handle_key(backtab),
            AppCommand::SetAutoMode(AutoMode::Normal)
        );
    }

    #[test]
    fn mouse_drag_selects_without_shift_and_auto_copies_on_release() {
        use crate::tui::view::draw;
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Chat(FIRST_CHAT_TAB),
            message: crate::utils::ui::Message::Text("Hello selectable world".into()),
        });
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        let inner = app.regions.chat_pane_inner_rect;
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
        // Alt+T folds tools.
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

        // Alt+R toggles reasoning.
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
        assert!(!app.show_thinking);
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
        assert!(app.show_thinking);
    }

    #[test]
    fn mascot_keeps_horizontal_position_across_pose_transitions() {
        use super::MascotPose;
        use crate::utils::mascot::{self, Eye};
        use std::time::{Duration, Instant};

        let head_col = |rows: &[mascot::SceneRow; 4]| -> usize {
            let line: String = rows[1].iter().map(|(s, _)| s.as_str()).collect();
            line.chars()
                .position(|c| c == '(' || c == '<')
                .expect("expected head in row 1")
        };

        mascot::set_mood(Eye::Open);
        let mut app = TuiApp::new(EditStyle::Emacs, false, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        let t0 = Instant::now();
        app.last_activity = t0;
        let MascotPose::Still(e0) = app.update_mascot_state(t0) else {
            panic!("expected Still");
        };
        let mut prev_col = head_col(&mascot::still_scene_at(20, e0, app.mascot_offset));

        // Start walking: must start from current position without teleporting.
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: true,
        });
        for i in 0..40 {
            let now = t0 + Duration::from_millis(i * 150);
            let MascotPose::Walking(wf) = app.update_mascot_state(now) else {
                panic!("expected Walking");
            };
            let col = head_col(&mascot::walking_frame_scene(20, wf));
            assert!(
                col.abs_diff(prev_col) <= 1,
                "walk jumped {prev_col} -> {col}"
            );
            prev_col = col;
        }

        // Stop walking: Celebrate / Still stay right where PenPen stopped.
        let t_stop = t0 + Duration::from_millis(40 * 150);
        app.apply_event(TuiEvent::Busy {
            circuit: chat,
            busy: false,
        });
        let stop_col = match app.update_mascot_state(t_stop) {
            MascotPose::Celebrate(ce) => head_col(
                &mascot::celebrate_scene_with_at(20, ce, app.celebrate_style, app.mascot_offset).0,
            ),
            MascotPose::Still(se) => head_col(&mascot::still_scene_at(20, se, app.mascot_offset)),
            other => panic!("expected Celebrate or Still, got {other:?}"),
        };
        assert_eq!(
            stop_col, prev_col,
            "stop pose must not teleport back to center"
        );

        let t_still = t_stop + mascot::CELEBRATE_DURATION + Duration::from_millis(20);
        let MascotPose::Still(se) = app.update_mascot_state(t_still) else {
            panic!("expected Still");
        };
        let still_col = head_col(&mascot::still_scene_at(20, se, app.mascot_offset));
        assert_eq!(still_col, prev_col, "still must stay where PenPen stopped");

        // Enter Idle and WakeUp: position stays continuous across Idle and WakeUp -> Still.
        app.last_activity = t_still;
        let t_idle = t_still + mascot::IDLE_FIRST_DELAY + Duration::from_millis(100);
        let MascotPose::Idle(iframe) = app.update_mascot_state(t_idle) else {
            panic!("expected Idle");
        };
        let idle_col = head_col(&mascot::idle_scene(20, iframe));
        assert_eq!(idle_col, still_col, "idle must start where Still was");

        let t_wake = t_idle + Duration::from_millis(50);
        app.note_activity(t_wake);
        let MascotPose::WakeUp(we) = app.update_mascot_state(t_wake) else {
            panic!("expected WakeUp");
        };
        let wake_col = head_col(&mascot::wakeup_scene_at(20, we, app.mascot_offset).0);
        assert_eq!(wake_col, idle_col, "wakeup must hop in place");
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
        assert!(matches!(
            app.update_mascot_state(t0 + Duration::from_secs(10)),
            MascotPose::Still(_)
        ));

        let t_idle = t0 + mascot::IDLE_FIRST_DELAY + Duration::from_secs(2);
        assert!(matches!(
            app.update_mascot_state(t_idle),
            MascotPose::Idle(_)
        ));
        assert!(
            app.speech.is_some(),
            "expected idle speech bubble at 100% chance"
        );
        assert_eq!(
            mascot::mood(),
            Eye::Open,
            "idle must reset lingering happy mood"
        );

        // Waking up triggers the startled wake-up hop, then settles into normal Still(Open).
        let wake_at = t_idle + Duration::from_secs(1);
        app.note_activity(wake_at);
        assert!(matches!(
            app.update_mascot_state(wake_at),
            MascotPose::WakeUp(_)
        ));
        let after_hop = wake_at + mascot::WAKEUP_DURATION + Duration::from_millis(10);
        assert!(matches!(
            app.update_mascot_state(after_hop),
            MascotPose::Still(Eye::Open | Eye::Closed)
        ));
    }

    #[test]
    fn sleeping_speech_suppresses_new_bubble() {
        use super::MascotPose;
        use crate::utils::mascot::{self, Eye};

        let mut sleeping = TuiApp::new(EditStyle::Emacs, true, true);
        sleeping.status.mascot_speech_chance = 100;
        sleeping.speech = None;
        sleeping.next_idle_quip_at = None;
        mascot::set_mood(Eye::Open);

        let sleep_at = sleeping.last_activity + mascot::IDLE_SLEEP_DELAY;
        let MascotPose::Idle(frame) = sleeping.update_mascot_state(sleep_at) else {
            panic!("expected Idle");
        };
        assert_eq!(frame.action, mascot::IdleAction::Sleep);
        assert!(sleeping.speech.is_none());
        assert!(sleeping.next_idle_quip_at.is_none());

        let mut awake = TuiApp::new(EditStyle::Emacs, true, true);
        awake.status.mascot_speech_chance = 100;
        awake.speech = None;
        awake.next_idle_quip_at = None;
        mascot::set_mood(Eye::Open);

        let idle_at = awake.last_activity + mascot::IDLE_FIRST_DELAY;
        let MascotPose::Idle(frame) = awake.update_mascot_state(idle_at) else {
            panic!("expected Idle");
        };
        assert_ne!(frame.action, mascot::IdleAction::Sleep);
        assert!(
            awake.speech.is_some(),
            "expected pre-sleep idle speech bubble at 100% chance"
        );
    }

    #[test]
    fn sleeping_speech_removes_existing_bubble() {
        use super::MascotPose;
        use crate::utils::mascot::{self, Eye};
        use std::time::Duration;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.mascot_speech_chance = 100;
        app.next_idle_quip_at = None;
        mascot::set_mood(Eye::Open);

        let sleep_at = app.last_activity + mascot::IDLE_SLEEP_DELAY;
        app.speech = Some(mascot::SpeechBubble::new("Still visible", sleep_at));

        let MascotPose::Idle(frame) = app.update_mascot_state(sleep_at) else {
            panic!("expected Idle");
        };
        assert_eq!(frame.action, mascot::IdleAction::Sleep);
        assert!(app.speech.is_none());

        for offset in [Duration::from_millis(10), Duration::from_millis(20)] {
            let MascotPose::Idle(frame) = app.update_mascot_state(sleep_at + offset) else {
                panic!("expected Idle");
            };
            assert_eq!(frame.action, mascot::IdleAction::Sleep);
            assert!(app.speech.is_none());
        }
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
            circuit: CircuitId::Chat(FIRST_CHAT_TAB),
            message: crate::utils::ui::Message::Text(body),
        });
        let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        let inner = app.regions.chat_pane_inner_rect;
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
        let mut dev_snap = super::StatusSnapshot::default();
        dev_snap.is_dev = true;
        app.set_status(dev_snap);
        assert_eq!(app.active, CircuitId::Design);

        // Alt+2 selects Plan, Alt+3 selects Exec, Alt+4 selects Review, Alt+Tab cycles all 4.
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Plan);
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Build);
        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Review);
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
            global: false,
        });
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Build,
            request: PromptRequest::Confirm {
                prompt: "Commit T-1?".into(),
                default_yes: true,
                reply: tx_b,
            },
            global: false,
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
        // With only 1 chat tab open in CHAT mode, Alt+2/3/Tab/Split keep focus on Chat(1).
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Chat(FIRST_CHAT_TAB));
        assert!(!app.split);

        // In CODE mode, switching to Build works, and SelectCircuit(Design) returns to Design.
        let mut dev_snap = super::StatusSnapshot::default();
        dev_snap.is_dev = true;
        app.set_status(dev_snap);
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Build);
        app.apply_event(TuiEvent::SelectCircuit {
            circuit: CircuitId::Design,
        });
        assert_eq!(app.active, CircuitId::Design);

        // Returning to CHAT mode restores the active chat tab and disables split view.
        app.active = CircuitId::Build;
        app.split = true;
        let mut chat_snap = super::StatusSnapshot::default();
        chat_snap.is_dev = false;
        app.set_status(chat_snap);
        assert_eq!(app.active, CircuitId::Chat(FIRST_CHAT_TAB));
        assert!(!app.split);
    }

    #[test]
    fn chat_tabs_open_switch_cycle_preserve_drafts_and_close() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        assert_eq!(app.active, CircuitId::Chat(1));

        // Closing the only tab is refused cleanly.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT)),
            AppCommand::None
        );
        assert!(app.active_notice().unwrap().contains("Last chat tab"));

        // Alt+N requests a new tab.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT)),
            AppCommand::NewChatTab(None)
        );

        // Type a draft in tab 1, then add tabs 2 and 3.
        app.input.load_text("draft one");
        app.apply_event(TuiEvent::AddChatTab {
            id: 2,
            title: "work".into(),
            select: true,
        });
        assert_eq!(app.active, CircuitId::Chat(2));
        assert_eq!(app.input.text(), "");
        app.input.load_text("draft two");

        app.apply_event(TuiEvent::AddChatTab {
            id: 3,
            title: "@coder".into(),
            select: false,
        });
        assert_eq!(app.active, CircuitId::Chat(2));

        // Direct Alt+1..3 switching preserves drafts per tab.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT)),
            AppCommand::SelectChatTab(1)
        );
        assert_eq!(app.active, CircuitId::Chat(1));
        assert_eq!(app.input.text(), "draft one");

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT)),
            AppCommand::SelectChatTab(2)
        );
        assert_eq!(app.input.text(), "draft two");

        // Alt+Tab / Alt+] cycles forward and Alt+[ / Alt+Shift+Tab cycles backward.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT)),
            AppCommand::SelectChatTab(3)
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT)),
            AppCommand::SelectChatTab(1)
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::ALT)),
            AppCommand::SelectChatTab(3)
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::ALT)),
            AppCommand::SelectChatTab(2)
        );

        // Switch to tab 3 (empty draft), keeping tab 2's "draft two" saved.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT)),
            AppCommand::SelectChatTab(3)
        );
        assert_eq!(app.input.text(), "");

        // `:tab ...` commands execute immediately even while the active tab is busy.
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Chat(3),
            busy: true,
        });
        app.input.load_text(":tab work");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::NewChatTab(Some("work".into()))
        );
        app.input.load_text(":tab close");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::CloseChatTab(3)
        );

        // Removing active tab 3 focuses neighbor tab 2 and restores tab 2's draft.
        app.apply_event(TuiEvent::RemoveChatTab { id: 3 });
        assert_eq!(app.active, CircuitId::Chat(2));
        assert_eq!(app.chat_tabs.len(), 2);
        assert_eq!(app.input.text(), "draft two");

        // `:tab prev` / `:tab next` and short aliases (`:t`, `:to`, `:tc`, `:tn`, `:tp`) work too.
        app.input.load_text(":tab prev");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::SelectChatTab(1)
        );
        assert_eq!(app.active, CircuitId::Chat(1));
        app.input.load_text(":tn");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::SelectChatTab(2)
        );
        assert_eq!(app.active, CircuitId::Chat(2));
        app.input.load_text(":tp");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::SelectChatTab(1)
        );
        app.input.load_text(":to");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::NewChatTab(None)
        );
        app.input.load_text(":t review");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::NewChatTab(Some("review".into()))
        );
        app.input.load_text(":tc");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::CloseChatTab(1)
        );
        app.select_chat_tab(2);

        // Alt+W requests closing active tab 2.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT)),
            AppCommand::CloseChatTab(2)
        );
    }

    #[test]
    fn background_chat_tab_queues_prompts_tracks_unread_and_flushes_pending_independently() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::AddChatTab {
            id: 2,
            title: "second".into(),
            select: false,
        });

        // Queue a follow-up on busy tab 1, then switch to tab 2.
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Chat(1),
            busy: true,
        });
        app.input.load_text("tab 1 followup");
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            AppCommand::None
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT)),
            AppCommand::SelectChatTab(2)
        );
        assert!(app.active_pending_input().is_none());

        // Background tab 1 receives text (unread++) and asks for approval (queued).
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Chat(1),
            message: crate::utils::ui::Message::Text("done in tab 1".into()),
        });
        assert_eq!(app.buffer(CircuitId::Chat(1)).unread, 1);

        let (tx, rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Chat(1),
            request: PromptRequest::Confirm {
                prompt: "Run cargo test?".into(),
                default_yes: true,
                reply: tx,
            },
            global: false,
        });
        assert!(app.active_modal.is_none());
        assert_eq!(
            app.first_queued_background_prompt(),
            Some((CircuitId::Chat(1), "Run cargo test?"))
        );

        // When tab 1 finishes, its queued follow-up flushes even while tab 2 is active.
        app.apply_event(TuiEvent::Busy {
            circuit: CircuitId::Chat(1),
            busy: false,
        });
        assert_eq!(
            app.take_ready_pending_inputs(),
            vec![(CircuitId::Chat(1), "tab 1 followup".into())]
        );

        // Alt+A switches to tab 1 and opens its queued prompt modal.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT)),
            AppCommand::SelectChatTab(1)
        );
        assert_eq!(app.active, CircuitId::Chat(1));
        assert_eq!(app.buffer(CircuitId::Chat(1)).unread, 0);
        assert!(app.active_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert_eq!(rx.recv().unwrap(), Some(true));

        // Round-tripping through CODE mode preserves both chat tabs and active tab 2.
        app.select_chat_tab(2);
        let mut dev_snap = super::StatusSnapshot::default();
        dev_snap.is_dev = true;
        app.set_status(dev_snap);
        assert_eq!(app.active, CircuitId::Design);
        let mut chat_snap = super::StatusSnapshot::default();
        chat_snap.is_dev = false;
        chat_snap.chat_tab_titles = vec![(1, "renamed".into()), (2, "second".into())];
        app.set_status(chat_snap);
        assert_eq!(app.active, CircuitId::Chat(2));
        assert_eq!(app.chat_tab(1).unwrap().title, "renamed");
    }

    #[test]
    fn mouse_clicks_chat_tabs_new_tab_button_and_middle_click_close() {
        use crate::tui::view::draw;
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::AddChatTab {
            id: 2,
            title: "work".into(),
            select: false,
        });
        let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        assert_eq!(app.regions.chat_tabs.len(), 2);
        let (tab2_id, tab2_rect) = app.regions.chat_tabs[1];
        assert_eq!(tab2_id, 2);
        assert!(tab2_rect.width > 0);
        assert!(app.regions.btn_new_tab.width > 0);

        // Left-click on tab 2 switches to it.
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: tab2_rect.x + 1,
                row: tab2_rect.y,
                modifiers: KeyModifiers::NONE,
            }),
            AppCommand::SelectChatTab(2)
        );
        assert_eq!(app.active, CircuitId::Chat(2));

        // Left-click on [+] requests a new tab.
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: app.regions.btn_new_tab.x + 1,
                row: app.regions.btn_new_tab.y,
                modifiers: KeyModifiers::NONE,
            }),
            AppCommand::NewChatTab(None)
        );

        // Middle-click on tab 2 requests closing it.
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Middle),
                column: tab2_rect.x + 1,
                row: tab2_rect.y,
                modifiers: KeyModifiers::NONE,
            }),
            AppCommand::CloseChatTab(2)
        );
    }

    #[test]
    fn plan_overlay_opens_via_alt_p_or_sidebar_click_scrolls_and_closes() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::layout::Rect;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.regions.sidebar = Rect::new(80, 1, 34, 20);
        app.regions.plan_window = Rect::new(5, 2, 100, 20);
        app.plan_overlay_max_scroll = 25;
        app.plan_overlay_page_h = 10;

        // Alt+P toggles overlay on.
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT));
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

        // Alt+B toggles the synthetic Plan & Backlog sidebar.
        assert!(app.show_progress);
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
        assert!(!app.show_progress);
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

    #[test]
    fn review_tab_hides_when_disabled_and_code_split_filters_it() {
        use crate::config::settings::CodePane;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let mut snap = super::StatusSnapshot::default();
        snap.is_dev = true;
        snap.reviews_enabled = true;
        snap.code_split = vec![CodePane::Plan, CodePane::Exec, CodePane::Review];
        app.set_status(snap.clone());

        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Review);
        assert_eq!(
            app.split_panes(130),
            vec![CircuitId::Plan, CircuitId::Build, CircuitId::Review]
        );

        // Disabling reviews hides the Review tab, falls active focus back to Design,
        // ignores Alt+4, cycles across 3 tabs only, and filters Review out of split_panes.
        snap.reviews_enabled = false;
        app.set_status(snap);
        assert_eq!(app.active, CircuitId::Design);
        assert_eq!(
            app.visible_code_tabs(),
            vec![CircuitId::Design, CircuitId::Plan, CircuitId::Build]
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Design);
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
        assert_eq!(app.active, CircuitId::Design);
        assert_eq!(
            app.split_panes(130),
            vec![CircuitId::Plan, CircuitId::Build]
        );
    }

    #[test]
    fn selection_copy_strips_code_box_borders_padding_and_rejoins_wrapped_code() {
        use super::{SelectionTarget, TextSelection};
        use crate::tui::event::StreamChunk;
        use crate::utils::style::Palette;
        use ratatui::layout::Rect;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        let buf = app.buffer_mut(chat);
        buf.stream_start();
        // Width 26 => code box inner_w = 22.
        // Line 3 wraps right after the space in `let msg = "hello world";`
        buf.stream_chunk(StreamChunk::Text(
            "```rust\nfn alpha() {}\n\nlet value = 1234567890 + 42;\n```".into(),
        ));
        buf.stream_end();
        let _ = buf.render_lines(26, 20, &Palette::default(), true, true);
        let total = app.buffer(chat).last_copy_lines.len();
        assert!(total >= 5);

        let sel = TextSelection {
            target: SelectionTarget::Circuit(chat),
            bounds: Rect::new(1, 1, 26, 20),
            start: (0, 0),
            end: (25, total - 1),
            active: true,
            dragging: false,
            drag_edge_dir: 0,
            last_drag_col: 25,
        };
        let copied = app.extract_selection(&sel);
        assert_eq!(
            copied, "fn alpha() {}\n\nlet value = 1234567890 + 42;",
            "copied text must omit borders/padding and preserve blank line & spaces across wrap"
        );
    }

    #[test]
    fn selection_copy_strips_ui_chrome_keeps_markdown_tables_and_tool_timer() {
        use super::{SelectionTarget, TextSelection};
        use crate::tui::event::StreamChunk;
        use crate::utils::style::Palette;
        use crate::utils::ui::Message;
        use ratatui::layout::Rect;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        {
            let buf = app.buffer_mut(chat);
            buf.push_user("hello from a wrapped user bubble message".into());
            buf.stream_start();
            buf.stream_chunk(StreamChunk::Thinking("internal thought".into()));
            buf.stream_chunk(StreamChunk::Text(
                "> quoted line that wraps cleanly\n---\n| Col | Val |\n| --- | --- |\n| foo | bar |".into(),
            ));
            buf.stream_end();
            buf.push_message(Message::ToolCall {
                name: "bash".into(),
                detail: "echo hi".into(),
            });
            buf.tool_end();
            buf.push_message(Message::HistoryAssistant {
                thinking: String::new(),
                answer: "old archived reply".into(),
                compressed: true,
            });
            let _ = buf.render_lines(28, 22, &Palette::default(), true, true);
        }

        let total = app.buffer(chat).last_copy_lines.len();
        let sel = TextSelection {
            target: SelectionTarget::Circuit(chat),
            bounds: Rect::new(1, 1, 28, 40),
            start: (0, 0),
            end: (27, total - 1),
            active: true,
            dragging: false,
            drag_edge_dir: 0,
            last_drag_col: 27,
        };
        let copied = app.extract_selection(&sel);
        assert!(
            copied.contains("hello from a wrapped user bubble message"),
            "{copied:?}"
        );
        assert!(
            !copied.contains('▎'),
            "user bubble border leaked: {copied:?}"
        );
        assert!(copied.contains("internal thought"), "{copied:?}");
        assert!(
            !copied.contains("Reasoning ("),
            "reasoning header leaked: {copied:?}"
        );
        assert!(
            copied.contains("quoted line that wraps cleanly"),
            "{copied:?}"
        );
        assert!(
            !copied.contains("│ quoted"),
            "blockquote border leaked: {copied:?}"
        );
        // Markdown table stays intact (borders included as part of table content).
        assert!(
            copied.contains("Col │ Val"),
            "table header missing: {copied:?}"
        );
        assert!(
            copied.contains("────┼────"),
            "table divider missing: {copied:?}"
        );
        assert!(
            copied.contains("foo │ bar"),
            "table row missing: {copied:?}"
        );
        // Tool call keeps name + timer, skips UI arrow/icon and detail gutter.
        assert!(
            copied.contains("bash (0.0s)"),
            "tool call + timer missing: {copied:?}"
        );
        assert!(!copied.contains("▾ "), "tool fold arrow leaked: {copied:?}");
        assert!(copied.contains("echo hi"), "{copied:?}");
        assert!(
            !copied.contains("  │ echo"),
            "tool detail gutter leaked: {copied:?}"
        );
        // Compressed history gutter stripped.
        assert!(copied.contains("old archived reply"), "{copied:?}");
        assert!(
            !copied.contains('┆'),
            "compressed gutter leaked: {copied:?}"
        );
    }

    #[test]
    fn viewer_modal_selection_aligns_with_left_margin_and_rejoins_wrapped_lines() {
        use super::{SelectionTarget, TextSelection};
        use crate::utils::style::Palette;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let (tx, _rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Chat(FIRST_CHAT_TAB),
            request: PromptRequest::Viewer {
                title: "Help".into(),
                lines: vec![
                    "alpha beta gamma delta epsilon zeta eta theta".into(),
                    "second line".into(),
                ],
                reply: tx,
            },
            global: true,
        });

        let mut terminal = Terminal::new(TestBackend::new(40, 14)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                if let Some(m) = &mut app.active_modal {
                    m.render_overlay(frame, area, &Palette::default(), true);
                }
            })
            .unwrap();

        let modal = app.active_modal.as_ref().unwrap();
        let inner = modal.diff_inner_rect().unwrap();
        let copy_lines = modal.diff_copy_lines().unwrap();
        assert!(
            copy_lines.len() >= 3,
            "first line must wrap: {copy_lines:?}"
        );
        // Cell at (inner.x, inner.y) must be the first letter 'a' of "alpha", not the left margin space.
        assert_eq!(
            terminal.backend().buffer()[(inner.x, inner.y)].symbol(),
            "a"
        );

        let sel = TextSelection {
            target: SelectionTarget::DiffModal,
            bounds: Rect::new(inner.x, inner.y, inner.width, inner.height),
            start: (0, 0),
            end: (inner.width as usize - 1, copy_lines.len() - 1),
            active: true,
            dragging: false,
            drag_edge_dir: 0,
            last_drag_col: 0,
        };
        assert_eq!(
            app.extract_selection(&sel),
            "alpha beta gamma delta epsilon zeta eta theta\nsecond line"
        );
    }

    #[test]
    fn vi_normal_colon_command_runs_immediately_even_while_busy_with_pending_input() {
        let mut app = TuiApp::new(EditStyle::Vi, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        // Simulate an active streaming LLM reply plus an already-queued chat follow-up.
        app.buffer_mut(chat).busy = true;
        app.buffer_mut(chat).stream_start();
        app.queue_active_pending_input("queued chat message".into());
        let palette = crate::utils::style::Palette::default();
        let lines_before: Vec<String> = app
            .buffer_mut(chat)
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();

        // Switch from Vi Insert to Vi Normal via Esc (leaves pending_input intact).
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.input.vi_mode, super::ViMode::Normal);
        assert_eq!(app.active_pending_input(), Some("queued chat message"));

        // Type `:help` + Enter from Vi Normal mode.
        for ch in [':', 'h', 'e', 'l', 'p'] {
            let cmd = app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            assert_eq!(cmd, AppCommand::None);
        }
        assert!(app.input.is_vi_command());
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::Command(":help".into()));
        // Pending chat input must remain untouched, and no `:help` entry was pushed to chat.
        assert_eq!(app.active_pending_input(), Some("queued chat message"));
        let lines_after: Vec<String> = app
            .buffer_mut(chat)
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(lines_after, lines_before);

        // Esc while typing `:info` cancels only Vi command mode, leaving pending_input intact.
        app.handle_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        assert!(app.input.is_vi_command());
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::None);
        assert!(!app.input.is_vi_command());
        assert_eq!(app.active_pending_input(), Some("queued chat message"));
    }

    #[test]
    fn selection_highlight_skips_code_box_borders_and_padding() {
        use super::{SelectionTarget, TextSelection};
        use crate::tui::event::StreamChunk;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Modifier;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        let buf = app.buffer_mut(chat);
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Text("```rust\nlet x = 1;\n```".into()));
        buf.stream_end();

        let mut terminal = Terminal::new(TestBackend::new(60, 18)).unwrap();
        terminal
            .draw(|frame| crate::tui::view::draw(frame, &mut app))
            .unwrap();

        let inner = app.regions.chat_pane_inner_rect;
        let total = app.buffer(chat).last_copy_lines.len();
        app.selection = Some(TextSelection {
            target: SelectionTarget::Circuit(chat),
            bounds: inner,
            start: (0, 0),
            end: (inner.width as usize - 1, total - 1),
            active: true,
            dragging: false,
            drag_edge_dir: 0,
            last_drag_col: 0,
        });

        terminal
            .draw(|frame| crate::tui::view::draw(frame, &mut app))
            .unwrap();

        let screen = terminal.backend().buffer();
        // Top border row (`╭─ rust ──╮`): no cell should be REVERSED.
        for x in inner.x..inner.x + inner.width {
            assert!(
                !screen[(x, inner.y)].modifier.contains(Modifier::REVERSED),
                "top code border cell at x={x} must not be highlighted"
            );
        }
        // Code row (`│ let x = 1;   │`): left `│ ` and trailing padding / right ` │` not REVERSED,
        // while `let x = 1;` IS REVERSED.
        let code_y = inner.y + 1;
        assert!(
            !screen[(inner.x, code_y)]
                .modifier
                .contains(Modifier::REVERSED)
        );
        assert!(
            !screen[(inner.x + 1, code_y)]
                .modifier
                .contains(Modifier::REVERSED)
        );
        assert!(
            screen[(inner.x + 2, code_y)]
                .modifier
                .contains(Modifier::REVERSED)
        );
        assert!(
            !screen[(inner.x + 12, code_y)]
                .modifier
                .contains(Modifier::REVERSED)
        );
        // Bottom border row (`╰────╯`): no cell should be REVERSED.
        let bot_y = inner.y + 2;
        for x in inner.x..inner.x + inner.width {
            assert!(
                !screen[(x, bot_y)].modifier.contains(Modifier::REVERSED),
                "bottom code border cell at x={x} must not be highlighted"
            );
        }
    }
}

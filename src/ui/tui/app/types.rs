use super::super::buffer::{CircuitBuffer, CopyLine};
use super::super::event::{ChatTabId, CircuitId, PromptRequest};
use super::super::input::InputBox;
use super::super::modal::ActiveModal;
use super::grid::{ScreenGrid, TextSelection};
use crate::base::style::Palette;
use crate::domain::config::settings::{AutoMode, CodePane, StatusSegment};
use crate::domain::conversation::state_flags::StateFlags;
use crate::domain::harness::progress::HarnessProgress;
use crate::ui::mascot;

use ratatui::layout::Rect;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// User-toggled display preferences persisted across sessions and restarts.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent TUI display preference toggles"
)]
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

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent live status bar indicators"
)]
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
            mascot_speech_chance: crate::domain::config::settings::DEFAULT_MASCOT_SPEECH_CHANCE,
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

pub type AtMentionExtractor = std::sync::Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent interactive TUI view toggles"
)]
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
    pub(super) reopen_prompt_circuit: Option<CircuitId>,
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
    pub(super) last_drag_scroll: Option<Instant>,
    pub screen_grid: ScreenGrid,
    pub(super) last_click: Option<(Instant, u16, u16)>,
    pub progress_scroll: usize,
    pub progress_max_scroll: usize,
    pub plan_overlay_open: bool,
    pub plan_overlay_scroll: usize,
    pub plan_overlay_max_scroll: usize,
    pub plan_overlay_page_h: usize,
    pub quit_requested: bool,
    pub should_quit: bool,
    pub last_view_height: usize,
    pub extract_at_mentions: AtMentionExtractor,
}

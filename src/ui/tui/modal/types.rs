use super::super::buffer::CopyLine;
use super::super::event::{CircuitId, PromptRequest};
use super::wrap::{choose_prefix, strip_ansi, wrap_option_text, wrapped_line_count};
use crate::domain::ui_port::Pick;

use ratatui::layout::Rect;

use std::collections::BTreeSet;
use std::sync::mpsc::SyncSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalOutcome {
    Continue,
    Finished,
}

pub(super) enum ModalState {
    Choose {
        title: String,
        options: Vec<String>,
        selected: usize,
        reply: Option<SyncSender<Option<usize>>>,
    },
    ChooseMany {
        title: String,
        options: Vec<String>,
        selected: usize,
        chosen: BTreeSet<usize>,
        help: String,
        reply: Option<SyncSender<Option<Vec<usize>>>>,
    },
    Confirm {
        prompt: String,
        selected_yes: bool,
        reply: Option<SyncSender<Option<bool>>>,
    },
    Pick {
        pick: Pick,
        filter: String,
        filtered: Vec<usize>,
        selected: usize,
        reply: Option<SyncSender<Option<usize>>>,
    },
    Text {
        prompt: String,
        help: String,
        value: String,
        masked: bool,
        reply: Option<SyncSender<Option<String>>>,
    },
    Diff {
        title: String,
        lines: Vec<String>,
        copy_lines: Vec<CopyLine>,
        scroll: usize,
        last_page_h: usize,
        reply: Option<SyncSender<Option<()>>>,
    },
    Viewer {
        title: String,
        raw_lines: Vec<String>,
        wrapped_lines: Vec<String>,
        wrapped_copy: Vec<CopyLine>,
        wrapped_width: usize,
        scroll: usize,
        last_page_h: usize,
        reply: Option<SyncSender<Option<()>>>,
    },
}

pub struct ActiveModal {
    pub circuit: CircuitId,
    pub(super) state: ModalState,
    pub(super) last_list_area: Rect,
    /// Maps each rendered screen row inside `last_list_area` to its option index
    /// so clicking any wrapped continuation line still selects the right option.
    pub(super) last_row_options: Vec<usize>,
}

fn build_diff_modal_state(
    title: String,
    lines: Vec<String>,
    reply: SyncSender<Option<()>>,
) -> ModalState {
    let copy_lines = lines.iter().cloned().map(CopyLine::plain).collect();
    ModalState::Diff {
        title,
        lines,
        copy_lines,
        scroll: 0,
        last_page_h: 20,
        reply: Some(reply),
    }
}

fn build_viewer_modal_state(
    title: String,
    lines: Vec<String>,
    reply: SyncSender<Option<()>>,
) -> ModalState {
    let wrapped_copy: Vec<CopyLine> = lines
        .iter()
        .map(|l| CopyLine::plain(strip_ansi(l)))
        .collect();
    ModalState::Viewer {
        title,
        raw_lines: lines.clone(),
        wrapped_lines: lines,
        wrapped_copy,
        wrapped_width: 0,
        scroll: 0,
        last_page_h: 20,
        reply: Some(reply),
    }
}

impl ActiveModal {
    pub fn from_request(circuit: CircuitId, request: PromptRequest) -> Self {
        let state = match request {
            PromptRequest::Choose {
                title,
                options,
                reply,
            } => ModalState::Choose {
                title,
                options,
                selected: 0,
                reply: Some(reply),
            },
            PromptRequest::ChooseMany {
                title,
                options,
                chosen,
                help,
                reply,
            } => ModalState::ChooseMany {
                title,
                options,
                selected: 0,
                chosen: chosen.into_iter().collect(),
                help,
                reply: Some(reply),
            },
            PromptRequest::Confirm {
                prompt,
                default_yes,
                reply,
            } => ModalState::Confirm {
                prompt,
                selected_yes: default_yes,
                reply: Some(reply),
            },
            PromptRequest::Pick { pick, reply } => {
                let filtered: Vec<usize> = (0..pick.items.len()).collect();
                let selected = pick.start.min(filtered.len().saturating_sub(1));
                ModalState::Pick {
                    pick,
                    filter: String::new(),
                    filtered,
                    selected,
                    reply: Some(reply),
                }
            }
            PromptRequest::Secret {
                prompt,
                help,
                reply,
            } => ModalState::Text {
                prompt,
                help,
                value: String::new(),
                masked: true,
                reply: Some(reply),
            },
            PromptRequest::EditText {
                prompt,
                initial,
                reply,
            } => ModalState::Text {
                prompt,
                help: "Enter: confirm · Esc: cancel".into(),
                value: initial,
                masked: false,
                reply: Some(reply),
            },
            PromptRequest::Answer { prompt, reply } => ModalState::Text {
                prompt,
                help: "Enter: confirm · Esc: cancel".into(),
                value: String::new(),
                masked: false,
                reply: Some(reply),
            },
            PromptRequest::Diff {
                title,
                lines,
                reply,
            } => build_diff_modal_state(title, lines, reply),
            PromptRequest::Viewer {
                title,
                lines,
                reply,
            } => build_viewer_modal_state(title, lines, reply),
        };
        Self {
            circuit,
            state,
            last_list_area: Rect::default(),
            last_row_options: Vec::new(),
        }
    }

    /// Choice menus, confirmations, and short text answers render inline in the input box;
    /// large filterable pickers and diff viewers open as dedicated floating windows.
    pub fn is_inline(&self) -> bool {
        matches!(
            self.state,
            ModalState::Choose { .. }
                | ModalState::ChooseMany { .. }
                | ModalState::Confirm { .. }
                | ModalState::Text { .. }
        )
    }

    pub fn is_diff(&self) -> bool {
        matches!(
            self.state,
            ModalState::Diff { .. } | ModalState::Viewer { .. }
        )
    }

    pub fn diff_scroll(&self) -> Option<usize> {
        match &self.state {
            ModalState::Diff { scroll, .. } | ModalState::Viewer { scroll, .. } => Some(*scroll),
            _ => None,
        }
    }

    pub fn diff_copy_lines(&self) -> Option<&[CopyLine]> {
        match &self.state {
            ModalState::Diff { copy_lines, .. } => Some(copy_lines.as_slice()),
            ModalState::Viewer { wrapped_copy, .. } => Some(wrapped_copy.as_slice()),
            _ => None,
        }
    }

    /// Inner selectable text area of an open `Diff` or `Viewer` modal (excluding border,
    /// left text margin in `Viewer`, and scrollbar).
    pub fn diff_inner_rect(&self) -> Option<Rect> {
        let area = self.last_list_area;
        match &self.state {
            ModalState::Diff { .. } => {
                if area.width <= 3 || area.height <= 2 {
                    return None;
                }
                Some(Rect::new(
                    area.x + 1,
                    area.y + 1,
                    area.width.saturating_sub(3),
                    area.height.saturating_sub(2),
                ))
            }
            ModalState::Viewer { .. } => {
                // `render_text_window` prepends a 1-cell left margin inside the border.
                if area.width <= 4 || area.height <= 2 {
                    return None;
                }
                Some(Rect::new(
                    area.x + 2,
                    area.y + 1,
                    area.width.saturating_sub(4),
                    area.height.saturating_sub(2),
                ))
            }
            _ => None,
        }
    }

    pub fn contains_list_point(&self, col: u16, row: u16) -> bool {
        let a = self.last_list_area;
        a.width > 0
            && a.height > 0
            && col >= a.x
            && col < a.x + a.width
            && row >= a.y
            && row < a.y + a.height
    }

    /// Desired total height (including borders) when rendered inline in the bottom input row,
    /// accounting for word-wrapped titles and option labels at `area_width`.
    pub fn desired_height(&self, total_height: u16, area_width: u16) -> u16 {
        let screen_cap = total_height.saturating_sub(6).max(5) as usize;
        let max_h = ((total_height as usize * 60) / 100).max(6).min(screen_cap) as u16;
        let inner_w = area_width.saturating_sub(2).max(12) as usize;
        let opts_w = inner_w.saturating_sub(1).max(10);
        let needed = match &self.state {
            ModalState::Choose { title, options, .. } => {
                let title_h = wrapped_line_count(title, inner_w).clamp(1, 6) as u16;
                let opts_h: usize = options
                    .iter()
                    .enumerate()
                    .map(|(i, opt)| {
                        let prefix = choose_prefix(i, false);
                        wrap_option_text(&prefix, opt, opts_w).len()
                    })
                    .sum();
                2 + title_h + (opts_h.max(1) as u16)
            }
            ModalState::ChooseMany { title, options, .. } => {
                let title_h = wrapped_line_count(title, inner_w).clamp(1, 6) as u16;
                let opts_h: usize = options
                    .iter()
                    .map(|opt| wrap_option_text("  [ ] ", opt, opts_w).len())
                    .sum();
                2 + title_h + (opts_h.max(1) as u16)
            }
            ModalState::Confirm { prompt, .. } | ModalState::Text { prompt, .. } => {
                let prompt_h = wrapped_line_count(prompt, inner_w).clamp(1, 6) as u16;
                2 + prompt_h + 2
            }
            ModalState::Pick { .. } | ModalState::Diff { .. } | ModalState::Viewer { .. } => 5,
        };
        needed.min(max_h).max(5)
    }

    pub fn cancel(mut self) {
        self.send_none();
    }

    pub(super) fn send_none(&mut self) {
        match &mut self.state {
            ModalState::Choose { reply, .. } | ModalState::Pick { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::ChooseMany { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::Confirm { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::Text { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
            ModalState::Diff { reply, .. } | ModalState::Viewer { reply, .. } => {
                if let Some(tx) = reply.take() {
                    let _ = tx.send(None);
                }
            }
        }
    }
}

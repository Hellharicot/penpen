use super::super::buffer::CopyLine;
use super::super::event::CircuitId;
use super::grid::{SelectionTarget, TextSelection, contains, extract_copy_lines};
use super::types::{AppCommand, TuiApp};

use ratatui::layout::Rect;

use std::time::{Duration, Instant};

impl TuiApp {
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

    pub(super) fn selection_line_count(&self, target: SelectionTarget) -> usize {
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

    pub(super) fn scroll_selection_target(&mut self, target: SelectionTarget, delta: isize) {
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

    pub(super) fn selectable_target_at(
        &self,
        col: u16,
        row: u16,
    ) -> Option<(SelectionTarget, Rect)> {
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

    fn clamp_selection_to_content(
        &self,
        target: SelectionTarget,
        doc_row: usize,
        doc_col: usize,
        s_col: &mut usize,
        e_col: &mut usize,
    ) -> bool {
        let Some(meta) = self
            .selection_copy_lines(target)
            .and_then(|lines| lines.get(doc_row))
        else {
            return true;
        };
        if meta.chrome_only
            || meta.content_start >= meta.content_end
            || doc_col < meta.content_start
            || doc_col >= meta.content_end
        {
            return false;
        }
        *s_col = (*s_col).max(meta.content_start);
        *e_col = (*e_col).min(meta.content_end - 1);
        *s_col <= *e_col
    }

    pub(super) fn begin_selection(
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
            let valid =
                self.clamp_selection_to_content(target, doc_row, doc_col, &mut s_col, &mut e_col);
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

    pub(super) fn extract_selection(&self, sel: &TextSelection) -> String {
        if !sel.active || sel.bounds.width == 0 || sel.bounds.height == 0 {
            return String::new();
        }
        let Some(lines) = self.selection_copy_lines(sel.target) else {
            let scroll_top = self.selection_scroll_top(sel.target);
            return self.screen_grid.extract_visible(sel, scroll_top);
        };
        extract_copy_lines(lines, sel)
    }

    pub(super) fn copy_selection(&mut self, sel: &TextSelection) -> AppCommand {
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

    pub(super) fn try_toggle_fold_at(&mut self, col: u16, row: u16) -> bool {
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

    pub(super) fn circuit_at(&self, col: u16, row: u16) -> Option<CircuitId> {
        if !self.status.is_dev {
            return contains(self.regions.chat_pane_rect, col, row)
                .then_some(CircuitId::Chat(self.active_chat_tab));
        }
        CircuitId::ALL
            .into_iter()
            .find(|circuit| contains(self.regions.pane_rects[circuit.index()], col, row))
    }
}

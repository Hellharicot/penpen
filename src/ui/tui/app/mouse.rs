use super::super::event::CircuitId;
use super::super::modal::ModalOutcome;
use super::grid::{SelectionTarget, contains};
use super::types::{AppCommand, TuiApp};

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use std::time::{Duration, Instant};

impl TuiApp {
    fn handle_selection_mouse(&mut self, mouse: MouseEvent) -> Option<AppCommand> {
        let (col, row) = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                let sel = self.selection.filter(|s| s.dragging)?;
                let b = sel.bounds;
                let cx = col.clamp(b.x, b.x + b.width.saturating_sub(1));
                let doc_col = (cx - b.x) as usize;
                let (edge_dir, scroll_delta, rel_row) = if row < b.y {
                    (-1i8, -((b.y - row).clamp(1, 3) as isize), 0usize)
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
                self.update_selection_end(doc_col, doc_row, Some(edge_dir), scroll_delta != 0);
                Some(AppCommand::None)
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
                    self.update_selection_end(doc_col, doc_row, None, true);
                }
                Some(AppCommand::None)
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let mut sel = self.selection.filter(|s| s.dragging)?;
                sel.dragging = false;
                sel.drag_edge_dir = 0;
                self.last_drag_scroll = None;
                if sel.active {
                    self.selection = Some(sel);
                    return Some(self.copy_selection(&sel));
                }
                self.selection = None;
                if self.try_toggle_fold_at(col, row) {
                    self.last_click = None;
                }
                Some(AppCommand::None)
            }
            _ => None,
        }
    }

    fn update_selection_end(
        &mut self,
        doc_col: usize,
        doc_row: usize,
        edge_dir: Option<i8>,
        force_active: bool,
    ) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        sel.end = (doc_col, doc_row);
        if let Some(dir) = edge_dir {
            sel.drag_edge_dir = dir;
        }
        sel.last_drag_col = doc_col;
        if force_active || sel.end != sel.start {
            sel.active = true;
        }
    }

    fn handle_modal_mouse(&mut self, mouse: MouseEvent) -> AppCommand {
        let (col, row) = (mouse.column, mouse.row);
        if self.active_modal.is_none() {
            return AppCommand::None;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                    -3isize
                } else {
                    3isize
                };
                self.selection = None;
                self.handle_modal_scroll(delta, col, row);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                return self.handle_modal_left_click(col, row);
            }
            _ => {}
        }
        AppCommand::None
    }

    fn handle_modal_scroll(&mut self, delta: isize, col: u16, row: u16) {
        if let Some(modal) = &mut self.active_modal
            && (!modal.is_inline() || modal.contains_list_point(col, row))
        {
            modal.handle_scroll(delta);
            return;
        }
        if contains(self.regions.diff_window, col, row)
            && let Some(diff) = &mut self.diff_preview
        {
            diff.scroll_by(delta);
        } else if contains(self.regions.sidebar, col, row) {
            self.scroll_progress(delta < 0);
        } else if let Some(target) = self.circuit_at(col, row) {
            self.scroll_buffer(target, delta < 0);
        }
    }

    fn handle_modal_left_click(&mut self, col: u16, row: u16) -> AppCommand {
        let Some((is_diff, is_inline, diff_rect, in_list, circuit)) =
            self.active_modal.as_ref().map(|m| {
                (
                    m.is_diff(),
                    m.is_inline(),
                    m.diff_inner_rect(),
                    m.contains_list_point(col, row),
                    m.circuit,
                )
            })
        else {
            return AppCommand::None;
        };
        if is_diff {
            if let Some(bounds) = diff_rect
                && contains(bounds, col, row)
            {
                return self.begin_selection(SelectionTarget::DiffModal, bounds, col, row);
            }
            self.selection = None;
            if !in_list {
                self.dismiss_active_modal(circuit);
            }
            return AppCommand::None;
        }
        if in_list {
            self.selection = None;
            let finished = self
                .active_modal
                .as_mut()
                .is_some_and(|m| m.handle_click(col, row) == ModalOutcome::Finished);
            if finished {
                self.active_modal = None;
                self.reopen_prompt_circuit = is_diff.then_some(circuit);
                self.promote_waiting_modal();
            }
            return AppCommand::None;
        }
        if is_inline && let Some((target, bounds)) = self.selectable_target_at(col, row) {
            return self.begin_selection(target, bounds, col, row);
        }
        self.selection = None;
        AppCommand::None
    }

    fn dismiss_active_modal(&mut self, circuit: CircuitId) {
        if let Some(m) = self.active_modal.take() {
            m.cancel();
        }
        self.reopen_prompt_circuit = Some(circuit);
        self.promote_waiting_modal();
    }

    fn scroll_progress(&mut self, up: bool) {
        self.progress_scroll = if up {
            self.progress_scroll.saturating_sub(3)
        } else {
            (self.progress_scroll + 3).min(self.progress_max_scroll)
        };
    }

    fn scroll_buffer(&mut self, target: CircuitId, up: bool) {
        if up {
            self.buffer_mut(target).scroll_up(3);
        } else {
            self.buffer_mut(target).scroll_down(3);
        }
    }

    fn handle_left_click(&mut self, col: u16, row: u16) -> AppCommand {
        if !self.status.is_dev
            && let Some(&(id, _)) = self
                .regions
                .chat_tabs
                .iter()
                .find(|(_, rect)| contains(*rect, col, row))
        {
            self.selection = None;
            return if self.select_chat_tab(id) {
                AppCommand::SelectChatTab(id)
            } else {
                AppCommand::None
            };
        }
        if !self.status.is_dev && contains(self.regions.btn_new_tab, col, row) {
            self.selection = None;
            return AppCommand::NewChatTab(None);
        }
        if let Some(circuit) = self
            .visible_code_tabs()
            .into_iter()
            .find(|c| contains(self.regions.code_tabs[c.index()], col, row))
        {
            self.selection = None;
            self.select_circuit(circuit);
            return AppCommand::None;
        }
        if contains(self.regions.btn_split, col, row) {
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
        AppCommand::None
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> AppCommand {
        if !matches!(mouse.kind, MouseEventKind::Moved) {
            self.note_activity(Instant::now());
        }
        // Ongoing drag selection (including edge-drag auto-scroll and wheel-while-dragging)
        // completes cleanly regardless of overlays.
        if let Some(cmd) = self.handle_selection_mouse(mouse) {
            return cmd;
        }
        if self.active_modal.is_some() {
            return self.handle_modal_mouse(mouse);
        }
        let (col, row) = (mouse.column, mouse.row);
        if self.status.is_dev && self.plan_overlay_open {
            return self.handle_plan_overlay_mouse(mouse.kind, col, row);
        }
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                self.selection = None;
                self.scroll_pane_at(col, row, up);
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                return self.handle_middle_click_chat_tab(col, row);
            }
            MouseEventKind::Down(MouseButton::Left) => return self.handle_left_click(col, row),
            _ => {}
        }
        AppCommand::None
    }

    fn handle_plan_overlay_mouse(
        &mut self,
        kind: MouseEventKind,
        col: u16,
        row: u16,
    ) -> AppCommand {
        match kind {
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
        AppCommand::None
    }

    fn scroll_pane_at(&mut self, col: u16, row: u16, up: bool) {
        if contains(self.regions.diff_window, col, row)
            && let Some(diff) = &mut self.diff_preview
        {
            diff.scroll_by(if up { -3 } else { 3 });
        } else if contains(self.regions.sidebar, col, row) {
            self.scroll_progress(up);
        } else {
            let target = self.circuit_at(col, row).unwrap_or(self.active);
            self.scroll_buffer(target, up);
        }
    }

    fn handle_middle_click_chat_tab(&mut self, col: u16, row: u16) -> AppCommand {
        if self.status.is_dev {
            return AppCommand::None;
        }
        let Some(&(id, _)) = self
            .regions
            .chat_tabs
            .iter()
            .find(|(_, rect)| contains(*rect, col, row))
        else {
            return AppCommand::None;
        };
        self.selection = None;
        if self.chat_tabs.len() <= 1 {
            self.set_notice("Last chat tab — use :new to reset or :exit to quit");
            return AppCommand::None;
        }
        AppCommand::CloseChatTab(id)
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
}

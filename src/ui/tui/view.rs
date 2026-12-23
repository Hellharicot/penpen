//! Ratatui rendering for PenPen's multi-circuit TUI: tabs, split panes,
//! full 4-line mascot to the left of the input box, completion popup, status bar, and modals.
use super::app::{MascotPose, TuiApp};
use super::buffer::{CopyLine, format_elapsed};
use super::event::CircuitId;
use super::modal::render_diff_window;
use super::style::to_ratatui_style;
use crate::base::icons::{ATTACH, AVAILABLE, CURRENT, HOURGLASS, NEXT, OK, WARNING, WORKING};
use crate::base::style::{Color, Role, Style};
use crate::domain::config::settings::{AutoMode, StatusSegment};
use crate::domain::harness::progress::{
    DeliverableStage, FinalReviewStage, HarnessProgress, IncrementStage, ObjectiveStage, TaskStage,
};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};

use unicode_width::UnicodeWidthStr;

use std::time::Instant;

/// Available text cell width inside the input box (excluding borders, `"❯ "` prefix,
/// and 1 trailing cell reserved for end-of-line cursor / vertical scrollbar).
fn input_text_width(input_box_w: u16) -> usize {
    input_box_w.saturating_sub(5).max(1) as usize
}

pub fn draw(frame: &mut Frame, app: &mut TuiApp) {
    let area = frame.area();
    let mascot_w = mascot_width(area.width);
    let input_box_w = area.width.saturating_sub(mascot_w);
    let wrap_w = input_text_width(input_box_w);
    app.input.set_wrap_width(wrap_w);

    let has_banner = app.active_modal.is_none() && app.first_queued_background_prompt().is_some();
    let has_pending = app.active_pending_input().is_some();
    let attached_list = collect_attached_preview(app);
    let has_attachments = !attached_list.is_empty();
    let inline_prompt_h = app
        .active_modal
        .as_ref()
        .filter(|m| m.is_inline())
        .map(|m| m.desired_height(area.height, input_box_w));
    let input_inner = app.input.desired_inner_height_for(wrap_w);
    let bottom_h = inline_prompt_h
        .unwrap_or(input_inner + 2)
        .max(mascot::HEIGHT + 1);

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(if has_banner { 1 } else { 0 }),
            Constraint::Min(3),
            Constraint::Length(if has_pending { 1 } else { 0 }),
            Constraint::Length(if has_attachments { 1 } else { 0 }),
            Constraint::Length(bottom_h),
            Constraint::Length(1),
        ])
        .split(area);

    draw_tab_bar(frame, app, root[0]);
    if has_banner {
        draw_prompt_banner(frame, app, root[1]);
    } else {
        app.regions.prompt_banner = Rect::default();
    }
    draw_main_panes(frame, app, root[2], input_box_w);

    let has_overlay_modal = app.active_modal.as_ref().is_some_and(|m| !m.is_inline());
    if !has_overlay_modal && app.diff_preview.is_some() {
        draw_diff_preview_window(frame, app, root[2]);
    } else {
        app.regions.diff_window = Rect::default();
        app.regions.diff_inner = Rect::default();
    }

    if has_pending {
        draw_pending_input_bar(frame, app, root[3], mascot_w);
    } else {
        app.regions.pending_bar = Rect::default();
    }
    if has_attachments {
        draw_attachments_bar(frame, app, root[4], mascot_w, &attached_list);
    }
    draw_input_row(frame, app, root[5]);
    if app.input.is_vi_command() {
        draw_vi_command_bar(frame, app, root[6], mascot_w);
    } else {
        draw_metrics_bar(frame, app, root[6]);
    }

    if mascot_w > 0 && app.speech.is_some() {
        draw_mascot_speech_bubble(frame, app, root[5], mascot_w);
    }

    if app.input.completion.is_some() && app.active_modal.is_none() {
        let popup_anchor = if app.input.is_vi_command() {
            root[6]
        } else {
            root[5]
        };
        draw_completion_popup(frame, app, popup_anchor);
    }

    if !app.status.is_dev {
        app.plan_overlay_open = false;
    }
    if app.status.is_dev && app.active_modal.is_none() && app.plan_overlay_open {
        draw_plan_overlay(frame, app, area);
    } else {
        app.regions.plan_window = Rect::default();
        app.regions.plan_inner = Rect::default();
    }

    let palette = app.status.palette.clone();
    let color = app.status.color;
    if let Some(modal) = &mut app.active_modal
        && !modal.is_inline()
    {
        modal.render_overlay(frame, area, &palette, color);
    }

    snapshot_screen_grid(frame, app);
    apply_selection_highlight(frame, app);
}

fn snapshot_screen_grid(frame: &mut Frame, app: &mut TuiApp) {
    let buf = frame.buffer_mut();
    let area = buf.area;
    let total = (area.width as usize) * (area.height as usize);
    if app.screen_grid.width != area.width || app.screen_grid.height != area.height {
        app.screen_grid.width = area.width;
        app.screen_grid.height = area.height;
        app.screen_grid.cells.resize(total, String::new());
    }
    for row in 0..area.height {
        for col in 0..area.width {
            let idx = (row as usize) * (area.width as usize) + (col as usize);
            let sym = buf[(area.x + col, area.y + row)].symbol();
            let dst = &mut app.screen_grid.cells[idx];
            if dst != sym {
                dst.clear();
                dst.push_str(sym);
            }
        }
    }
}

fn apply_selection_highlight(frame: &mut Frame, app: &TuiApp) {
    let Some(sel) = app.selection else {
        return;
    };
    if !sel.active {
        return;
    }
    let scroll_top = app.selection_scroll_top(sel.target);
    let copy_lines = app.selection_copy_lines(sel.target);
    let buf = frame.buffer_mut();
    let area = buf.area;
    let b = sel.bounds;
    let y0 = b.y.max(area.y);
    let y1 = (b.y + b.height).min(area.y + area.height);
    let x0 = b.x.max(area.x);
    let x1 = (b.x + b.width).min(area.x + area.width);
    for row in y0..y1 {
        let doc_row = scroll_top + (row - b.y) as usize;
        let line_meta = copy_lines.and_then(|lines| lines.get(doc_row));
        if line_meta.is_some_and(|m| m.chrome_only) {
            continue;
        }
        for col in x0..x1 {
            let doc_col = (col - b.x) as usize;
            if !sel.contains_doc_cell(doc_col, doc_row) {
                continue;
            }
            if let Some(meta) = line_meta
                && (doc_col < meta.content_start || doc_col >= meta.content_end)
            {
                continue;
            }
            let cell = &mut buf[(col, row)];
            let style = cell.style().add_modifier(Modifier::REVERSED);
            cell.set_style(style);
        }
    }
}

fn draw_diff_preview_window(frame: &mut Frame, app: &mut TuiApp, pane_area: Rect) {
    let palette = app.status.palette.clone();
    let color = app.status.color;
    let margin_x = if pane_area.width >= 30 { 2 } else { 0 };
    let margin_y = if pane_area.height >= 12 { 1 } else { 0 };
    let rect = Rect::new(
        pane_area.x + margin_x,
        pane_area.y + margin_y,
        pane_area
            .width
            .saturating_sub(margin_x * 2)
            .max(10.min(pane_area.width)),
        pane_area
            .height
            .saturating_sub(margin_y * 2)
            .max(5.min(pane_area.height)),
    );
    app.regions.diff_window = rect;
    app.regions.diff_inner = if rect.width > 3 && rect.height > 2 {
        Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width.saturating_sub(3),
            rect.height.saturating_sub(2),
        )
    } else {
        Rect::default()
    };
    if let Some(diff) = &mut app.diff_preview {
        let footer = " PgUp/PgDn or wheel: scroll diff ";
        let (page_h, _) = render_diff_window(
            frame,
            rect,
            &diff.title,
            &diff.lines,
            &mut diff.scroll,
            footer,
            &palette,
            color,
        );
        diff.last_page_h = page_h;
    }
}

fn draw_tab_bar(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let warn = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Warning)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let active_tab = accent.add_modifier(Modifier::REVERSED);

    let think_label = if app.show_thinking {
        " [Reason:ON Alt+R] "
    } else {
        " [Reason:OFF Alt+R] "
    };
    let tools_label = if app.fold_tools {
        " [Tools:OFF Alt+T] "
    } else {
        " [Tools:ON Alt+T] "
    };
    let mouse_label = if app.mouse_enabled {
        " [Mouse:ON] "
    } else {
        " [Mouse:OFF] "
    };
    let t_w = think_label.chars().count() as u16;
    let z_w = tools_label.chars().count() as u16;
    let m_w = mouse_label.chars().count() as u16;

    if !app.status.is_dev {
        app.regions.code_tabs = [Rect::default(); CircuitId::COUNT];
        app.regions.btn_split = Rect::default();
        app.regions.chat_tabs.clear();
        app.regions.btn_new_tab = Rect::default();

        let right_total = t_w + z_w + m_w;
        let right_start = area.x + area.width.saturating_sub(right_total);
        app.regions.btn_think = Rect::new(right_start, area.y, t_w, 1);
        app.regions.btn_tools = Rect::new(right_start + t_w, area.y, z_w, 1);
        app.regions.btn_mouse = Rect::new(right_start + t_w + z_w, area.y, m_w, 1);

        let left_avail = area.width.saturating_sub(right_total) as usize;
        let pills: Vec<(crate::ui::tui::event::ChatTabId, String, RatStyle, usize)> = app
            .chat_tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let circuit = CircuitId::Chat(tab.id);
                let short_title = truncate_cells(&tab.title, 16);
                let base = format!("[{}] {}", idx + 1, short_title);
                let label = tab_label(app, circuit, &base);
                let w = label.chars().count();
                let pending = app.queued_prompt_count(circuit) > 0;
                let style = if tab.id == app.active_chat_tab {
                    active_tab
                } else if pending {
                    warn
                } else {
                    dim
                };
                (tab.id, label, style, w)
            })
            .collect();

        let new_btn = "[+]";
        let new_btn_w = new_btn.chars().count();
        let active_idx = app
            .chat_tabs
            .iter()
            .position(|t| t.id == app.active_chat_tab)
            .unwrap_or(0);

        // Select a contiguous window of chat tabs containing `active_idx` that fits in `left_avail`.
        let mut start = active_idx;
        let mut end = (active_idx + 1).min(pills.len());
        let window_width = |s: usize, e: usize| -> usize {
            let tabs_w: usize = pills[s..e].iter().map(|p| p.3).sum();
            let seps = e.saturating_sub(s).saturating_sub(1);
            let left_ovf = if s > 0 { 2 } else { 0 };
            let right_ovf = if e < pills.len() { 2 } else { 0 };
            let plus = if left_avail >= tabs_w + seps + left_ovf + right_ovf + 1 + new_btn_w {
                1 + new_btn_w
            } else {
                0
            };
            tabs_w + seps + left_ovf + right_ovf + plus
        };
        let tabs_budget = left_avail.saturating_sub(new_btn_w + 1);
        loop {
            let mut grew = false;
            if end < pills.len() {
                let cand_w = {
                    let s = start;
                    let e = end + 1;
                    let tabs_w: usize = pills[s..e].iter().map(|p| p.3).sum();
                    let seps = e.saturating_sub(s).saturating_sub(1);
                    let ovf = (if s > 0 { 2 } else { 0 }) + (if e < pills.len() { 2 } else { 0 });
                    tabs_w + seps + ovf
                };
                if cand_w <= tabs_budget {
                    end += 1;
                    grew = true;
                }
            }
            if start > 0 {
                let cand_w = {
                    let s = start - 1;
                    let e = end;
                    let tabs_w: usize = pills[s..e].iter().map(|p| p.3).sum();
                    let seps = e.saturating_sub(s).saturating_sub(1);
                    let ovf = (if s > 0 { 2 } else { 0 }) + (if e < pills.len() { 2 } else { 0 });
                    tabs_w + seps + ovf
                };
                if cand_w <= tabs_budget {
                    start -= 1;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let _ = window_width(start, end);

        let mut spans: Vec<RatSpan<'static>> = Vec::new();
        let mut used_left: usize = 0;
        if start > 0 && used_left + 2 <= left_avail {
            spans.push(RatSpan::styled("◀ ", dim));
            used_left += 2;
        }
        for (offset, (id, label, style, w)) in pills[start..end].iter().enumerate() {
            if offset > 0 {
                if used_left + 1 > left_avail {
                    break;
                }
                spans.push(RatSpan::raw(" "));
                used_left += 1;
            }
            let remaining = left_avail.saturating_sub(used_left);
            if remaining == 0 {
                break;
            }
            let (shown, shown_w) = if *w <= remaining {
                (label.clone(), *w)
            } else {
                let t = truncate_cells(label, remaining);
                let tw = t.chars().count();
                (t, tw)
            };
            let rect_x = area.x.saturating_add(used_left as u16);
            app.regions
                .chat_tabs
                .push((*id, Rect::new(rect_x, area.y, shown_w as u16, 1)));
            spans.push(RatSpan::styled(shown, *style));
            used_left += shown_w;
        }
        if end < pills.len() && used_left + 2 <= left_avail {
            spans.push(RatSpan::styled(" ▶", dim));
            used_left += 2;
        }
        if used_left + 1 + new_btn_w <= left_avail {
            spans.push(RatSpan::raw(" "));
            used_left += 1;
            let btn_x = area.x.saturating_add(used_left as u16);
            app.regions.btn_new_tab = Rect::new(btn_x, area.y, new_btn_w as u16, 1);
            spans.push(RatSpan::styled(new_btn, dim));
            used_left += new_btn_w;
        }

        let gap = left_avail.saturating_sub(used_left);
        spans.push(RatSpan::raw(" ".repeat(gap)));
        spans.push(RatSpan::styled(
            think_label,
            if app.show_thinking { accent } else { dim },
        ));
        spans.push(RatSpan::styled(
            tools_label,
            if !app.fold_tools { accent } else { dim },
        ));
        spans.push(RatSpan::styled(
            mouse_label,
            if app.mouse_enabled { dim } else { warn },
        ));
        frame.render_widget(Paragraph::new(RatLine::from(spans)), area);
        return;
    }

    app.regions.chat_tabs.clear();
    app.regions.btn_new_tab = Rect::default();
    app.regions.code_tabs = [Rect::default(); CircuitId::COUNT];
    let split_label = if app.split {
        " [Split:ON Alt+S] "
    } else {
        " [Split Alt+S] "
    };
    let s_w = split_label.chars().count() as u16;
    let right_total = s_w + t_w + z_w + m_w;
    let right_start = area.x + area.width.saturating_sub(right_total);
    app.regions.btn_split = Rect::new(right_start, area.y, s_w, 1);
    app.regions.btn_think = Rect::new(right_start + s_w, area.y, t_w, 1);
    app.regions.btn_tools = Rect::new(right_start + s_w + t_w, area.y, z_w, 1);
    app.regions.btn_mouse = Rect::new(right_start + s_w + t_w + z_w, area.y, m_w, 1);

    let tabs = app.visible_code_tabs();
    let mut spans = Vec::with_capacity(tabs.len() * 2 + 5);
    let mut x = area.x;
    let mut used_left = 0u16;
    for (idx, circuit) in tabs.into_iter().enumerate() {
        if idx > 0 {
            spans.push(RatSpan::raw(" "));
            x = x.saturating_add(1);
            used_left = used_left.saturating_add(1);
        }
        let base = format!("[{}] {}", idx + 1, circuit.label());
        let label = tab_label(app, circuit, &base);
        let w = label.chars().count() as u16;
        app.regions.code_tabs[circuit.index()] =
            Rect::new(x, area.y, w.min(area.width.saturating_sub(x - area.x)), 1);
        x = x.saturating_add(w);
        used_left = used_left.saturating_add(w);
        let style = if app.active == circuit {
            active_tab
        } else if circuit.is_background() && app.queued_prompt_count(circuit) > 0 {
            warn
        } else {
            dim
        };
        spans.push(RatSpan::styled(label, style));
    }

    let gap = area.width.saturating_sub(used_left + right_total) as usize;
    spans.push(RatSpan::raw(" ".repeat(gap)));
    spans.push(RatSpan::styled(
        split_label,
        if app.split { accent } else { dim },
    ));
    spans.push(RatSpan::styled(
        think_label,
        if app.show_thinking { accent } else { dim },
    ));
    spans.push(RatSpan::styled(
        tools_label,
        if !app.fold_tools { accent } else { dim },
    ));
    spans.push(RatSpan::styled(
        mouse_label,
        if app.mouse_enabled { dim } else { warn },
    ));
    frame.render_widget(Paragraph::new(RatLine::from(spans)), area);
}

fn tab_label(app: &TuiApp, circuit: CircuitId, base: &str) -> String {
    let buf = app.buffer(circuit);
    let running = (circuit == CircuitId::Plan && app.status.plan_running)
        || (circuit == CircuitId::Build && app.status.build_running)
        || (circuit == CircuitId::Review && app.status.review_running);
    let icon = if buf.is_active() || running {
        WORKING
    } else if app.active == circuit {
        CURRENT
    } else {
        AVAILABLE
    };
    let prompts = app.queued_prompt_count(circuit);
    let mut extra = String::new();
    if prompts > 0 {
        extra.push_str(&format!(" [{prompts}!]"));
    } else if buf.unread > 0 {
        extra.push_str(&format!(" ({})", buf.unread));
    }
    format!(" {base} {icon}{extra} ")
}

fn draw_prompt_banner(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    app.regions.prompt_banner = area;
    let (who, raw_title) = app
        .first_queued_background_prompt()
        .map(|(c, t)| (app.circuit_display_label(c), t.to_string()))
        .unwrap_or_else(|| ("Build".to_string(), "Approval needed".to_string()));
    let title = raw_title.lines().next().unwrap_or("Approval needed");
    let style = to_ratatui_style(
        Style {
            bold: true,
            color: Some(Color::Ansi(0)),
            bg: Some(Color::Ansi(3)),
            ..Style::default()
        },
        &app.status.palette,
        app.status.color,
    );
    let text = format!(" ! {who} asks: {title} — press Alt+A or click to answer ");
    frame.render_widget(Paragraph::new(text).style(style), area);
}

fn mascot_width(total_width: u16) -> u16 {
    if !mascot::is_shown() || total_width < 35 {
        0
    } else if total_width >= 66 {
        21
    } else {
        14
    }
}

fn draw_main_panes(frame: &mut Frame, app: &mut TuiApp, area: Rect, input_box_w: u16) {
    app.last_view_height = area.height.saturating_sub(2) as usize;
    app.regions.pane_rects = [Rect::default(); CircuitId::COUNT];
    app.regions.pane_inner_rects = [Rect::default(); CircuitId::COUNT];
    app.regions.chat_pane_rect = Rect::default();
    app.regions.chat_pane_inner_rect = Rect::default();

    let (panes_area, sidebar_area) = if app.status.is_dev && app.show_progress && area.width >= 88 {
        let sb_w = if area.width >= 155 {
            40
        } else if area.width >= 125 {
            34
        } else {
            28
        };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(50), Constraint::Length(sb_w)])
            .split(area);
        (cols[0], Some(cols[1]))
    } else {
        app.regions.sidebar = Rect::default();
        (area, None)
    };

    if app.status.is_dev && app.split {
        let circuits = app.split_panes(area.width);
        let n = circuits.len().max(1) as u32;
        let constraints = vec![Constraint::Ratio(1, n); circuits.len()];
        let panes = Layout::default()
            .direction(Direction::Horizontal)
            .constraints(constraints)
            .split(panes_area);
        for (idx, circuit) in circuits.into_iter().enumerate() {
            app.regions.pane_rects[circuit.index()] = panes[idx];
            app.regions.pane_inner_rects[circuit.index()] =
                draw_circuit_pane(frame, app, circuit, panes[idx], input_box_w);
        }
    } else if !app.status.is_dev {
        let active = CircuitId::Chat(app.active_chat_tab);
        app.regions.chat_pane_rect = panes_area;
        app.regions.chat_pane_inner_rect =
            draw_circuit_pane(frame, app, active, panes_area, input_box_w);
    } else {
        let active = if app.active.is_chat() {
            CircuitId::Design
        } else {
            app.active
        };
        app.regions.pane_rects[active.index()] = panes_area;
        app.regions.pane_inner_rects[active.index()] =
            draw_circuit_pane(frame, app, active, panes_area, input_box_w);
    }

    if let Some(sb) = sidebar_area {
        draw_progress_sidebar(frame, app, sb);
    }
}

/// Renders a synthetic Plan & Backlog sidebar listing all objectives, increments,
/// deliverables, and tasks by human-readable name and status (scrollable with mouse wheel).
fn draw_progress_sidebar(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    app.regions.sidebar = area;
    let palette = &app.status.palette;
    let color = app.status.color;
    let border_style = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let ok = to_ratatui_style(Style::role(Role::Success), palette, color);
    let warn = to_ratatui_style(Style::role(Role::Warning), palette, color);
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let text = to_ratatui_style(Style::role(Role::Text), palette, color);

    let full_hint = if area.width >= 26 {
        " Alt+P / click: full "
    } else {
        " Alt+P: full "
    };
    let block = Block::default()
        .title(RatSpan::styled(" Plan & Backlog ", accent))
        .title_bottom(RatLine::from(RatSpan::styled(full_hint, dim)).right_aligned())
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 10 || inner.height < 4 {
        return;
    }

    let w = inner.width.saturating_sub(1) as usize;
    let default_progress = HarnessProgress::default();
    let progress = app.status.progress.as_ref().unwrap_or(&default_progress);
    let mut lines: Vec<RatLine<'static>> = Vec::new();
    let bar_w = w.saturating_sub(18).clamp(4, 10);

    // --- OBJECTIVES (SPECS) SECTION ---
    let (obj_done, obj_total) = progress.objectives_counts();
    let obj_ratio = if obj_total == 0 {
        0.0
    } else {
        obj_done as f32 / obj_total as f32
    };
    let obj_counter = if obj_total == 0 {
        "empty".to_string()
    } else if progress.specs_locked {
        format!("{obj_done}/{obj_total}")
    } else {
        format!("{obj_done}/{obj_total} draft")
    };
    lines.push(progress_header_line(
        "OBJECTIVES",
        obj_ratio,
        bar_w,
        obj_counter,
        !progress.specs_locked && obj_total > 0,
        accent,
        ok,
        dim,
    ));

    if progress.objectives.is_empty() {
        let note = if progress.specs_objectives == 0 {
            format!("  {AVAILABLE} No objectives yet")
        } else if progress.specs_locked {
            format!(
                "  {CURRENT} {} objectives (locked)",
                progress.specs_objectives
            )
        } else {
            format!(
                "  {AVAILABLE} {} objectives (draft)",
                progress.specs_objectives
            )
        };
        lines.push(RatLine::from(RatSpan::styled(
            truncate_cells(&note, w),
            dim,
        )));
    } else {
        for obj in &progress.objectives {
            let (glyph, style) = match obj.stage {
                ObjectiveStage::Done => (OK, ok),
                ObjectiveStage::InProgress => (WORKING, accent),
                ObjectiveStage::Planned => (NEXT, text),
                ObjectiveStage::Draft => (AVAILABLE, dim),
            };
            let title = if obj.title.is_empty() {
                "(untitled objective)"
            } else {
                obj.title.as_str()
            };
            let id_prefix = format!(" {glyph} {} ", obj.id);
            let title_w = w.saturating_sub(id_prefix.width());
            lines.push(RatLine::from(vec![
                RatSpan::styled(format!(" {glyph} "), style),
                RatSpan::styled(format!("{} ", obj.id), dim),
                RatSpan::styled(
                    truncate_cells(title, title_w),
                    if obj.stage == ObjectiveStage::Done {
                        dim
                    } else {
                        text
                    },
                ),
            ]));
        }
    }

    lines.push(RatLine::default());

    // --- PLAN (INCREMENTS) SECTION ---
    let (plan_done, plan_total) = progress.plan_counts();
    let plan_ratio = if plan_total == 0 {
        0.0
    } else {
        plan_done as f32 / plan_total as f32
    };
    lines.push(progress_header_line(
        "PLAN ",
        plan_ratio,
        bar_w,
        if plan_total > 0 {
            format!("{plan_done}/{plan_total}")
        } else {
            "draft".to_string()
        },
        app.status.plan_running,
        accent,
        ok,
        dim,
    ));

    if progress.increments.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            truncate_cells(&format!("  {AVAILABLE} Lock specs with :plan to plan"), w),
            dim,
        )));
    } else {
        for inc in &progress.increments {
            let (glyph, style, state_str) = match inc.stage {
                IncrementStage::Planned => (OK, ok, "planned"),
                IncrementStage::Auditing => (WORKING, accent, "auditing…"),
                IncrementStage::Planning => (WORKING, accent, "planning…"),
                IncrementStage::Queued => (AVAILABLE, dim, "queued"),
            };
            let suffix = if inc.objectives_count > 0 {
                format!("{state_str} ({} obj)", inc.objectives_count)
            } else {
                state_str.to_string()
            };
            let head = format!("Increment {} · ", inc.id);
            let suffix_w = w.saturating_sub(3 + head.width());
            lines.push(RatLine::from(vec![
                RatSpan::styled(format!(" {glyph} "), style),
                RatSpan::styled(head, text),
                RatSpan::styled(truncate_cells(&suffix, suffix_w), style),
            ]));
        }
    }

    lines.push(RatLine::default());

    // --- BUILD (BACKLOG: DELIVERABLES & TASKS) SECTION ---
    let (build_done, build_total) = progress.build_counts();
    lines.push(progress_header_line(
        "BUILD",
        progress.build_ratio(),
        bar_w,
        if build_total > 0 {
            format!("{build_done}/{build_total}")
        } else {
            "idle".to_string()
        },
        app.status.build_running,
        accent,
        ok,
        dim,
    ));

    if progress.deliverables.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            format!("  {AVAILABLE} Waiting for plan"),
            dim,
        )));
    } else {
        for d in &progress.deliverables {
            let (glyph, style, label) = match d.stage {
                DeliverableStage::Merged => (OK, ok, "merged".to_string()),
                DeliverableStage::Reviewed => (OK, ok, "reviewed".to_string()),
                DeliverableStage::Done => (OK, ok, "done".to_string()),
                DeliverableStage::Reviewing => (WORKING, accent, "reviewing…".to_string()),
                DeliverableStage::Built => (WORKING, accent, "built".to_string()),
                DeliverableStage::Building => (
                    WORKING,
                    accent,
                    if d.tasks_total > 0 {
                        format!("build {}/{}", d.tasks_done, d.tasks_total)
                    } else {
                        "building…".to_string()
                    },
                ),
                DeliverableStage::Drafting => (
                    WORKING,
                    dim,
                    if d.tasks_total > 0 {
                        format!("drafting ({})", d.tasks_total)
                    } else {
                        "drafting".to_string()
                    },
                ),
                DeliverableStage::Stale => (WARNING, warn, "stale".to_string()),
                DeliverableStage::Superseded => (WARNING, warn, "superseded".to_string()),
                DeliverableStage::Planned => (
                    AVAILABLE,
                    dim,
                    if d.tasks_total > 0 {
                        format!("planned ({})", d.tasks_total)
                    } else {
                        "planned".to_string()
                    },
                ),
            };
            lines.push(RatLine::from(vec![
                RatSpan::styled(format!(" {glyph} "), style),
                RatSpan::styled(format!("{:<4} ", d.id), text),
                RatSpan::styled(truncate_cells(&label, w.saturating_sub(8)), style),
            ]));
            if !d.title.is_empty() {
                let title_line = if d.covers.is_empty() {
                    d.title.clone()
                } else {
                    format!("{} [{}]", d.title, d.covers.join(","))
                };
                lines.push(RatLine::from(RatSpan::styled(
                    format!("   {}", truncate_cells(&title_line, w.saturating_sub(3))),
                    if d.stage.is_done() { dim } else { text },
                )));
            }
            for t in &d.tasks {
                let (t_glyph, t_style) = match t.stage {
                    TaskStage::Done => (OK, ok),
                    TaskStage::Superseded => (WARNING, warn),
                    TaskStage::InProgress => (WORKING, accent),
                    TaskStage::Pending => (AVAILABLE, dim),
                };
                let t_prefix = format!("   {t_glyph} {} ", t.id);
                let t_w = w.saturating_sub(t_prefix.width());
                lines.push(RatLine::from(vec![
                    RatSpan::styled(format!("   {t_glyph} "), t_style),
                    RatSpan::styled(format!("{} ", t.id), dim),
                    RatSpan::styled(
                        truncate_cells(&t.title, t_w),
                        if matches!(t.stage, TaskStage::Done | TaskStage::Superseded) {
                            dim
                        } else {
                            text
                        },
                    ),
                ]));
            }
        }
        let (fr_glyph, fr_style, fr_label) = match progress.final_review {
            FinalReviewStage::Approved => (OK, ok, "Final review: approved"),
            FinalReviewStage::ChangesRequested => (WARNING, warn, "Final review: fixes needed"),
            FinalReviewStage::Running => (WORKING, accent, "Final review: running…"),
            FinalReviewStage::Pending => (AVAILABLE, dim, "Final review: pending"),
        };
        lines.push(RatLine::from(vec![
            RatSpan::styled(format!(" {fr_glyph} "), fr_style),
            RatSpan::styled(truncate_cells(fr_label, w.saturating_sub(3)), fr_style),
        ]));
    }

    let view_h = inner.height as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(view_h);
    app.progress_max_scroll = max_scroll;
    if app.progress_scroll > max_scroll {
        app.progress_scroll = max_scroll;
    }
    let visible: Vec<RatLine<'static>> = lines
        .into_iter()
        .skip(app.progress_scroll)
        .take(view_h)
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);

    if total > view_h && view_h > 0 {
        let mut sb_state = ScrollbarState::new(max_scroll).position(app.progress_scroll);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(None),
            inner,
            &mut sb_state,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "view rendering helper takes layout rectangles and display flags directly"
)]
fn progress_header_line(
    title: &str,
    ratio: f32,
    bar_w: usize,
    counter: String,
    active: bool,
    accent: RatStyle,
    ok: RatStyle,
    dim: RatStyle,
) -> RatLine<'static> {
    let filled = ((ratio.clamp(0.0, 1.0) * bar_w as f32).round() as usize).min(bar_w);
    let empty = bar_w.saturating_sub(filled);
    let bar_style = if filled == bar_w && bar_w > 0 {
        ok
    } else if active {
        accent
    } else {
        ok
    };
    RatLine::from(vec![
        RatSpan::styled(title.to_string(), if active { accent } else { dim }),
        RatSpan::raw(" "),
        RatSpan::styled("█".repeat(filled), bar_style),
        RatSpan::styled("░".repeat(empty), dim),
        RatSpan::styled(format!(" {counter}"), dim),
    ])
}

/// Renders the full, untruncated, word-wrapped Plan & Backlog overlay window (opened via
/// `Alt+P` or clicking the synthetic Plan & Backlog sidebar).
fn draw_plan_overlay(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let w = ((area.width as usize * 90) / 100)
        .clamp(40.min(area.width as usize), area.width as usize) as u16;
    let h = ((area.height as usize * 86) / 100)
        .clamp(12.min(area.height as usize), area.height as usize) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let rect = Rect::new(x, y, w, h);
    app.regions.plan_window = rect;

    frame.render_widget(Clear, rect);

    let palette = &app.status.palette;
    let color = app.status.color;
    let border_style = to_ratatui_style(Style::role(Role::UiBorder), palette, color);
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let bold_text = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Text)
        },
        palette,
        color,
    );
    let ok = to_ratatui_style(Style::role(Role::Success), palette, color);
    let warn = to_ratatui_style(Style::role(Role::Warning), palette, color);
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let text = to_ratatui_style(Style::role(Role::Text), palette, color);
    let code = to_ratatui_style(Style::role(Role::InlineCode), palette, color);

    let inner_w = rect.width.saturating_sub(3).max(12) as usize;
    let default_progress = HarnessProgress::default();
    let progress = app.status.progress.as_ref().unwrap_or(&default_progress);
    let bar_w = inner_w.saturating_sub(24).clamp(6, 18);

    let mut lines: Vec<RatLine<'static>> = Vec::new();

    // --- OBJECTIVES (SPECS) ---
    let (obj_done, obj_total) = progress.objectives_counts();
    let obj_ratio = if obj_total == 0 {
        0.0
    } else {
        obj_done as f32 / obj_total as f32
    };
    let obj_counter = if obj_total == 0 {
        "empty".to_string()
    } else if progress.specs_locked {
        format!("{obj_done}/{obj_total} locked")
    } else {
        format!("{obj_done}/{obj_total} draft")
    };
    lines.push(progress_header_line(
        "OBJECTIVES",
        obj_ratio,
        bar_w,
        obj_counter,
        !progress.specs_locked && obj_total > 0,
        accent,
        ok,
        dim,
    ));

    if progress.objectives.is_empty() {
        let note = if progress.specs_objectives == 0 {
            format!("  {AVAILABLE} No objectives yet")
        } else if progress.specs_locked {
            format!(
                "  {CURRENT} {} objectives (locked)",
                progress.specs_objectives
            )
        } else {
            format!(
                "  {AVAILABLE} {} objectives (draft)",
                progress.specs_objectives
            )
        };
        lines.push(RatLine::from(RatSpan::styled(note, dim)));
    } else {
        for obj in &progress.objectives {
            let (glyph, g_style) = match obj.stage {
                ObjectiveStage::Done => (OK, ok),
                ObjectiveStage::InProgress => (WORKING, accent),
                ObjectiveStage::Planned => (NEXT, text),
                ObjectiveStage::Draft => (AVAILABLE, dim),
            };
            let title = if obj.title.is_empty() {
                "(untitled objective)"
            } else {
                obj.title.as_str()
            };
            let title_style = if obj.stage == ObjectiveStage::Done {
                dim
            } else {
                bold_text
            };
            push_wrapped_item_header(
                &mut lines,
                inner_w,
                format!(" {glyph} "),
                g_style,
                format!("{} — ", obj.id),
                dim,
                title,
                title_style,
                "   ",
            );
            if !obj.given.trim().is_empty() {
                push_wrapped_field(
                    &mut lines, inner_w, "    ", "Given: ", &obj.given, dim, text,
                );
            }
            if !obj.when.trim().is_empty() {
                push_wrapped_field(&mut lines, inner_w, "    ", "When: ", &obj.when, dim, text);
            }
            if !obj.then.trim().is_empty() {
                push_wrapped_field(&mut lines, inner_w, "    ", "Then: ", &obj.then, dim, text);
            }
            if !obj.examples.is_empty() {
                lines.push(RatLine::from(RatSpan::styled("    Examples:", dim)));
                for ex in &obj.examples {
                    push_wrapped_field(&mut lines, inner_w, "      ", "• ", ex, dim, text);
                }
            }
            if !obj.covers.is_empty() {
                push_wrapped_field(
                    &mut lines,
                    inner_w,
                    "    ",
                    "Covers: ",
                    &obj.covers.join(", "),
                    dim,
                    dim,
                );
            }
        }
    }

    lines.push(RatLine::default());

    // --- PLAN (INCREMENTS) ---
    let (plan_done, plan_total) = progress.plan_counts();
    let plan_ratio = if plan_total == 0 {
        0.0
    } else {
        plan_done as f32 / plan_total as f32
    };
    lines.push(progress_header_line(
        "PLAN      ",
        plan_ratio,
        bar_w,
        if plan_total > 0 {
            format!("{plan_done}/{plan_total}")
        } else {
            "draft".to_string()
        },
        app.status.plan_running,
        accent,
        ok,
        dim,
    ));

    if progress.increments.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            format!("  {AVAILABLE} Lock specs with :plan to plan"),
            dim,
        )));
    } else {
        for inc in &progress.increments {
            let (glyph, g_style, state_str) = match inc.stage {
                IncrementStage::Planned => (OK, ok, "planned"),
                IncrementStage::Auditing => (WORKING, accent, "auditing…"),
                IncrementStage::Planning => (WORKING, accent, "planning…"),
                IncrementStage::Queued => (AVAILABLE, dim, "queued"),
            };
            let mut summary = if inc.objectives_count > 0 {
                format!("{state_str} ({} objectives)", inc.objectives_count)
            } else {
                state_str.to_string()
            };
            if !inc.previous.is_empty() {
                summary.push_str(&format!(" · follows {}", inc.previous));
            }
            push_wrapped_item_header(
                &mut lines,
                inner_w,
                format!(" {glyph} "),
                g_style,
                format!("Increment {} · ", inc.id),
                bold_text,
                &summary,
                g_style,
                "   ",
            );
            if !inc.added.is_empty() {
                push_wrapped_field(
                    &mut lines,
                    inner_w,
                    "    ",
                    "Added: ",
                    &inc.added.join(", "),
                    dim,
                    ok,
                );
            }
            if !inc.changed.is_empty() {
                push_wrapped_field(
                    &mut lines,
                    inner_w,
                    "    ",
                    "Changed: ",
                    &inc.changed.join(", "),
                    dim,
                    warn,
                );
            }
            if !inc.removed.is_empty() {
                push_wrapped_field(
                    &mut lines,
                    inner_w,
                    "    ",
                    "Removed: ",
                    &inc.removed.join(", "),
                    dim,
                    dim,
                );
            }
        }
    }

    lines.push(RatLine::default());

    // --- BUILD (DELIVERABLES & TASKS) ---
    let (build_done, build_total) = progress.build_counts();
    lines.push(progress_header_line(
        "BUILD     ",
        progress.build_ratio(),
        bar_w,
        if build_total > 0 {
            format!("{build_done}/{build_total}")
        } else {
            "idle".to_string()
        },
        app.status.build_running,
        accent,
        ok,
        dim,
    ));

    if progress.deliverables.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            format!("  {AVAILABLE} Waiting for plan"),
            dim,
        )));
    } else {
        for (idx, d) in progress.deliverables.iter().enumerate() {
            if idx > 0 {
                lines.push(RatLine::default());
            }
            let (glyph, g_style, stage_label) = match d.stage {
                DeliverableStage::Merged => (OK, ok, "merged".to_string()),
                DeliverableStage::Reviewed => (OK, ok, "reviewed".to_string()),
                DeliverableStage::Done => (OK, ok, "done".to_string()),
                DeliverableStage::Reviewing => (WORKING, accent, "reviewing…".to_string()),
                DeliverableStage::Built => (WORKING, accent, "built".to_string()),
                DeliverableStage::Building => (
                    WORKING,
                    accent,
                    if d.tasks_total > 0 {
                        format!("building {}/{}", d.tasks_done, d.tasks_total)
                    } else {
                        "building…".to_string()
                    },
                ),
                DeliverableStage::Drafting => (
                    WORKING,
                    dim,
                    if d.tasks_total > 0 {
                        format!("drafting ({})", d.tasks_total)
                    } else {
                        "drafting".to_string()
                    },
                ),
                DeliverableStage::Stale => (WARNING, warn, "stale".to_string()),
                DeliverableStage::Superseded => (WARNING, warn, "superseded".to_string()),
                DeliverableStage::Planned => (
                    AVAILABLE,
                    dim,
                    if d.tasks_total > 0 {
                        format!("planned ({} tasks)", d.tasks_total)
                    } else {
                        "planned".to_string()
                    },
                ),
            };
            let title_body = if d.title.is_empty() {
                format!("[{stage_label}]")
            } else {
                format!("{}  [{stage_label}]", d.title)
            };
            let title_style = if d.stage.is_done() { dim } else { bold_text };
            push_wrapped_item_header(
                &mut lines,
                inner_w,
                format!(" {glyph} "),
                g_style,
                format!("{} — ", d.id),
                g_style,
                &title_body,
                title_style,
                "   ",
            );

            let mut meta_parts: Vec<String> = Vec::new();
            if !d.increment.is_empty() {
                meta_parts.push(format!("Increment: {}", d.increment));
            }
            if !d.covers.is_empty() {
                meta_parts.push(format!("Covers: {}", d.covers.join(", ")));
            }
            if !d.removes.is_empty() {
                meta_parts.push(format!("Removes: {}", d.removes.join(", ")));
            }
            if !d.depends_on.is_empty() {
                meta_parts.push(format!("Depends on: {}", d.depends_on.join(", ")));
            }
            if !d.commit_type.is_empty() {
                let commit_tag = if d.scope.is_empty() {
                    d.commit_type.clone()
                } else {
                    format!("{}({})", d.commit_type, d.scope)
                };
                meta_parts.push(format!("Commit: {commit_tag}"));
            }
            if !meta_parts.is_empty() {
                push_wrapped_field(
                    &mut lines,
                    inner_w,
                    "    ",
                    "",
                    &meta_parts.join(" · "),
                    dim,
                    dim,
                );
            }
            if !d.description.trim().is_empty() {
                push_wrapped_field(&mut lines, inner_w, "    ", "", &d.description, dim, text);
            }
            if !d.acceptance.trim().is_empty() {
                push_wrapped_field(
                    &mut lines,
                    inner_w,
                    "    ",
                    "Acceptance: ",
                    d.acceptance.trim(),
                    dim,
                    code,
                );
            }

            for t in &d.tasks {
                let (t_glyph, t_style) = match t.stage {
                    TaskStage::Done => (OK, ok),
                    TaskStage::Superseded => (WARNING, warn),
                    TaskStage::InProgress => (WORKING, accent),
                    TaskStage::Pending => (AVAILABLE, dim),
                };
                let t_title_style = if matches!(t.stage, TaskStage::Done | TaskStage::Superseded) {
                    dim
                } else {
                    text
                };
                push_wrapped_item_header(
                    &mut lines,
                    inner_w,
                    format!("    {t_glyph} "),
                    t_style,
                    format!("{} — ", t.id),
                    dim,
                    &t.title,
                    t_title_style,
                    "      ",
                );
                let mut t_meta: Vec<String> = Vec::new();
                if !t.covers.is_empty() {
                    t_meta.push(format!("Covers: {}", t.covers.join(", ")));
                }
                if !t.depends_on.is_empty() {
                    t_meta.push(format!("Depends on: {}", t.depends_on.join(", ")));
                }
                if !t_meta.is_empty() {
                    push_wrapped_field(
                        &mut lines,
                        inner_w,
                        "        ",
                        "",
                        &t_meta.join(" · "),
                        dim,
                        dim,
                    );
                }
                if !t.description.trim().is_empty() {
                    push_wrapped_field(
                        &mut lines,
                        inner_w,
                        "        ",
                        "",
                        &t.description,
                        dim,
                        text,
                    );
                }
                if !t.oracle.trim().is_empty() {
                    push_wrapped_field(
                        &mut lines,
                        inner_w,
                        "        ",
                        "Oracle: ",
                        t.oracle.trim(),
                        dim,
                        code,
                    );
                }
                if !t.notes.trim().is_empty() {
                    push_wrapped_field(
                        &mut lines, inner_w, "        ", "Notes: ", &t.notes, dim, dim,
                    );
                }
            }
        }

        lines.push(RatLine::default());
        let (fr_glyph, fr_style, fr_label) = match progress.final_review {
            FinalReviewStage::Approved => (OK, ok, "Final review: approved"),
            FinalReviewStage::ChangesRequested => (WARNING, warn, "Final review: fixes needed"),
            FinalReviewStage::Running => (WORKING, accent, "Final review: running…"),
            FinalReviewStage::Pending => (AVAILABLE, dim, "Final review: pending"),
        };
        lines.push(RatLine::from(vec![
            RatSpan::styled(format!(" {fr_glyph} "), fr_style),
            RatSpan::styled(fr_label, fr_style),
        ]));
    }

    let inner_h = rect.height.saturating_sub(2) as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(inner_h);
    app.plan_overlay_page_h = inner_h.max(1);
    app.plan_overlay_max_scroll = max_scroll;
    if app.plan_overlay_scroll > max_scroll {
        app.plan_overlay_scroll = max_scroll;
    }

    let title = if total > inner_h {
        let top = app.plan_overlay_scroll + 1;
        let bot = (app.plan_overlay_scroll + inner_h).min(total);
        format!(" Plan & Backlog (Full · {top}-{bot}/{total}) ")
    } else {
        " Plan & Backlog (Full) ".to_string()
    };
    let footer = if rect.width >= 76 {
        " ↑/↓/j/k/PgUp/PgDn/wheel: scroll · g/G: top/bottom · Esc/q/Alt+P: close "
    } else {
        " ↑/↓/PgUp/PgDn: scroll · Esc/q/Alt+P: close "
    };

    let block = Block::default()
        .title(RatSpan::styled(title, accent))
        .title_bottom(RatLine::from(RatSpan::styled(footer, dim)).centered())
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let inner = block.inner(rect);
    app.regions.plan_inner = inner;
    frame.render_widget(block, rect);
    if inner.width < 4 || inner.height < 1 {
        return;
    }

    let visible: Vec<RatLine<'static>> = lines
        .into_iter()
        .skip(app.plan_overlay_scroll)
        .take(inner_h)
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);

    if total > inner_h && inner_h > 0 {
        let mut sb_state = ScrollbarState::new(max_scroll).position(app.plan_overlay_scroll);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(None),
            inner,
            &mut sb_state,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "view rendering helper takes layout rectangles and display flags directly"
)]
fn push_wrapped_item_header(
    out: &mut Vec<RatLine<'static>>,
    max_w: usize,
    glyph: String,
    glyph_style: RatStyle,
    id_part: String,
    id_style: RatStyle,
    body: &str,
    body_style: RatStyle,
    cont_indent: &str,
) {
    let prefix_w = glyph.width() + id_part.width();
    let first_w = max_w.saturating_sub(prefix_w).max(8);
    let cont_w = max_w.saturating_sub(cont_indent.width()).max(8);
    let chunks = wrap_text_cells(body, first_w, cont_w);
    if chunks.is_empty() {
        out.push(RatLine::from(vec![
            RatSpan::styled(glyph, glyph_style),
            RatSpan::styled(id_part, id_style),
        ]));
        return;
    }
    for (i, chunk) in chunks.into_iter().enumerate() {
        if i == 0 {
            out.push(RatLine::from(vec![
                RatSpan::styled(glyph.clone(), glyph_style),
                RatSpan::styled(id_part.clone(), id_style),
                RatSpan::styled(chunk, body_style),
            ]));
        } else {
            out.push(RatLine::from(vec![
                RatSpan::raw(cont_indent.to_string()),
                RatSpan::styled(chunk, body_style),
            ]));
        }
    }
}

fn push_wrapped_field(
    out: &mut Vec<RatLine<'static>>,
    max_w: usize,
    indent: &str,
    label: &str,
    value: &str,
    label_style: RatStyle,
    value_style: RatStyle,
) {
    let first_w = max_w.saturating_sub(indent.width() + label.width()).max(8);
    let cont_indent = format!("{indent}{}", " ".repeat(label.width()));
    let cont_w = max_w.saturating_sub(cont_indent.width()).max(8);
    let mut is_first = true;
    for raw_line in value.lines() {
        let chunks = wrap_text_cells(raw_line, if is_first { first_w } else { cont_w }, cont_w);
        if chunks.is_empty() {
            if is_first && !label.is_empty() {
                out.push(RatLine::from(vec![
                    RatSpan::raw(indent.to_string()),
                    RatSpan::styled(label.to_string(), label_style),
                ]));
                is_first = false;
            }
            continue;
        }
        for chunk in chunks {
            if is_first {
                let mut spans = vec![RatSpan::raw(indent.to_string())];
                if !label.is_empty() {
                    spans.push(RatSpan::styled(label.to_string(), label_style));
                }
                spans.push(RatSpan::styled(chunk, value_style));
                out.push(RatLine::from(spans));
                is_first = false;
            } else {
                out.push(RatLine::from(vec![
                    RatSpan::raw(cont_indent.clone()),
                    RatSpan::styled(chunk, value_style),
                ]));
            }
        }
    }
}

/// Word-wraps `text` into display-cell chunks without ever dropping characters.
fn wrap_text_cells(text: &str, first_w: usize, cont_w: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;

    let first_w = first_w.max(1);
    let cont_w = cont_w.max(1);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    let mut limit = first_w;

    for word in trimmed.split_whitespace() {
        let w_cells = word.width();
        if cur.is_empty() {
            if w_cells <= limit {
                cur.push_str(word);
                cur_w = w_cells;
            } else {
                // Hard-break an oversized token across lines so nothing is ever truncated.
                for ch in word.chars() {
                    let cw = ch.width().unwrap_or(0);
                    if cur_w + cw > limit && !cur.is_empty() {
                        rows.push(std::mem::take(&mut cur));
                        cur_w = 0;
                        limit = cont_w;
                    }
                    cur.push(ch);
                    cur_w += cw;
                }
            }
        } else if cur_w + 1 + w_cells <= limit {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + w_cells;
        } else {
            rows.push(std::mem::take(&mut cur));
            cur_w = 0;
            limit = cont_w;
            if w_cells <= limit {
                cur.push_str(word);
                cur_w = w_cells;
            } else {
                for ch in word.chars() {
                    let cw = ch.width().unwrap_or(0);
                    if cur_w + cw > limit && !cur.is_empty() {
                        rows.push(std::mem::take(&mut cur));
                        cur_w = 0;
                        limit = cont_w;
                    }
                    cur.push(ch);
                    cur_w += cw;
                }
            }
        }
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

fn truncate_cells(text: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if text.width() <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let limit = max_w.saturating_sub(1);
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > limit {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn draw_circuit_pane(
    frame: &mut Frame,
    app: &mut TuiApp,
    circuit: CircuitId,
    area: Rect,
    input_box_w: u16,
) -> Rect {
    let palette = app.status.palette.clone();
    let color = app.status.color;
    let show_thinking = app.show_thinking;
    let focused = app.active == circuit;

    let border_style = if focused {
        to_ratatui_style(Style::role(Role::UiBorder), &palette, color)
    } else {
        to_ratatui_style(Style::role(Role::Dim), &palette, color)
    };
    let dim = to_ratatui_style(Style::role(Role::Dim), &palette, color);

    let inner_w = area.width.saturating_sub(3).max(10);
    let inner_h = area.height.saturating_sub(2) as usize;
    let target_user_w = input_box_w.saturating_sub(2);
    let user_block_w = if target_user_w <= inner_w.saturating_sub(4) {
        target_user_w.max(10.min(inner_w))
    } else {
        let fallback = ((inner_w as usize) * 4 / 5) as u16;
        fallback.min(inner_w.saturating_sub(4)).max(10.min(inner_w))
    };

    let buf = app.buffer_mut(circuit);
    buf.ensure_rendered(inner_w, user_block_w, &palette, color, show_thinking);
    let base_total = buf.rendered_line_count();
    let mut extra_lines: Vec<RatLine<'static>> = Vec::new();
    let mut extra_copy_lines: Vec<CopyLine> = Vec::new();
    if base_total == 0 {
        let idle_msg = match circuit {
            CircuitId::Plan => Some(
                "Plan circuit is idle. In CODE mode, once specs are locked, audit and planning stream here.",
            ),
            CircuitId::Build => Some(
                "Exec circuit is idle. In CODE mode, once a plan is approved, build execution streams here.",
            ),
            CircuitId::Review => Some(
                "Review circuit is idle. In CODE mode, deliverable and global reviews stream here.",
            ),
            CircuitId::Design | CircuitId::Chat(_) => None,
        };
        if let Some(msg) = idle_msg {
            extra_lines.push(RatLine::from(RatSpan::styled(msg, dim)));
            extra_copy_lines.push(CopyLine::chrome(msg.to_string()));
        }
    }
    let live_activity: Option<(String, Instant)> = if let Some((msg, since)) = &buf.spinner {
        Some((msg.clone(), *since))
    } else if let Some((phase, since)) = buf.live_stream_status() {
        Some((phase.to_string(), since))
    } else {
        buf.active_tool()
            .map(|(tool_name, since)| (format!("Running {tool_name}"), since))
    };
    if let Some((msg, since)) = live_activity {
        let elapsed = since.elapsed();
        let elapsed_ms = elapsed.as_millis() as usize;
        let dots = ".".repeat((elapsed_ms / 420) % 3 + 1);
        let timer = format_elapsed(elapsed);
        let timer_style = if elapsed.as_secs() >= 30 {
            to_ratatui_style(Style::role(Role::Warning), &palette, color)
        } else {
            dim
        };
        let spinner_line = if mascot::is_shown() {
            RatLine::from(vec![
                RatSpan::styled(format!("  {msg}{dots} "), dim),
                RatSpan::styled(format!("({timer})"), timer_style),
            ])
        } else {
            const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let glyph = FRAMES[(elapsed_ms / 80) % FRAMES.len()];
            RatLine::from(vec![
                RatSpan::styled(format!("{glyph} {msg}{dots} "), border_style),
                RatSpan::styled(format!("({timer})"), timer_style),
            ])
        };
        extra_copy_lines.push(CopyLine::chrome(spinner_line.to_string()));
        extra_lines.push(spinner_line);
    }
    buf.set_extra_copy_lines(&extra_copy_lines);

    let total = base_total + extra_lines.len();
    let max_scroll = total.saturating_sub(inner_h);
    let scroll_top = buf.resolve_scroll_top(total, inner_h, inner_w);
    let scrolled = buf.scroll_from_bottom;
    let visible = buf.rendered_slice_with_extras(scroll_top, inner_h, &extra_lines);

    let pane_label = app.circuit_display_label(circuit);
    let mut title = format!(" {pane_label} ");
    if scrolled > 0 {
        title.push_str(&format!("(↑{scrolled} lines · Alt+End bottom) "));
    }

    let block = Block::default()
        .title(RatSpan::styled(title, border_style))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    frame.render_widget(Paragraph::new(visible), inner);

    let selectable_w = if total > inner_h {
        let mut sb_state = ScrollbarState::new(max_scroll).position(scroll_top);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(None);
        frame.render_stateful_widget(scrollbar, inner, &mut sb_state);
        inner.width.saturating_sub(1)
    } else {
        inner.width
    };
    Rect::new(inner.x, inner.y, selectable_w, inner.height)
}

fn draw_input_row(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let mascot_w = mascot_width(area.width);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(mascot_w), Constraint::Min(10)])
        .split(area);

    if mascot_w > 0 {
        draw_mascot(frame, app, cols[0]);
    }
    let palette = app.status.palette.clone();
    let color = app.status.color;
    if let Some(modal) = &mut app.active_modal
        && modal.is_inline()
    {
        modal.render_inline(frame, cols[1], &palette, color);
    } else {
        draw_input_box(frame, app, cols[1]);
    }
}

fn draw_pending_input_bar(frame: &mut Frame, app: &mut TuiApp, area: Rect, mascot_w: u16) {
    let Some(pending) = app.active_pending_input() else {
        return;
    };
    let palette = &app.status.palette;
    let color = app.status.color;
    let warn = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Warning)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);

    let single_line = pending.replace('\n', " ↵ ");
    let bar_x = area.x + mascot_w;
    let bar_w = area.width.saturating_sub(mascot_w);
    let target = Rect::new(bar_x, area.y, bar_w, 1);
    app.regions.pending_bar = target;

    let hint = if app.active_pending_interrupt_requested() {
        " · interrupting..."
    } else {
        " · Enter: interrupt & send · Esc: edit"
    };
    let prefix = format!("{HOURGLASS} Queued: ");
    let reserved = prefix.chars().count() + hint.chars().count() + 4;
    let avail = (bar_w as usize).saturating_sub(reserved).max(8);
    let preview: String = if single_line.chars().count() > avail {
        let mut s: String = single_line.chars().take(avail.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        single_line
    };

    let line = RatLine::from(vec![
        RatSpan::styled(prefix, warn),
        RatSpan::styled(preview, text_style),
        RatSpan::styled(hint, dim),
    ]);
    frame.render_widget(Paragraph::new(line), target);
}

fn collect_attached_preview(app: &TuiApp) -> Vec<String> {
    let mut list = app.status.attachments.clone();
    if !app.input.is_empty() {
        for path in (app.extract_at_mentions)(&app.input.text()) {
            if !list.contains(&path) {
                list.push(path);
            }
        }
    }
    list
}

fn draw_attachments_bar(
    frame: &mut Frame,
    app: &TuiApp,
    area: Rect,
    mascot_w: u16,
    attached: &[String],
) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);

    let bar_x = area.x + mascot_w;
    let bar_w = area.width.saturating_sub(mascot_w);
    let target = Rect::new(bar_x, area.y, bar_w, 1);

    let count = attached.len();
    let label = if count == 1 {
        format!(" {ATTACH} 1 file: ")
    } else {
        format!(" {ATTACH} {count} files: ")
    };
    let hint = " · Alt+F: manage · :files";
    let joined = attached.join(" · ");
    let reserved = label.chars().count() + hint.chars().count() + 2;
    let avail = (bar_w as usize).saturating_sub(reserved).max(8);
    let preview = truncate_display(&joined, avail);

    let line = RatLine::from(vec![
        RatSpan::styled(label, accent),
        RatSpan::styled(preview, text_style),
        RatSpan::styled(hint, dim),
    ]);
    frame.render_widget(Paragraph::new(line), target);
}

fn draw_vi_command_bar(frame: &mut Frame, app: &TuiApp, area: Rect, mascot_w: u16) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let auto_color = auto_mode_color(app.status.auto_mode, palette);
    let prefix_style = to_ratatui_style(
        Style {
            bold: true,
            color: Some(auto_color),
            ..Style::default()
        },
        palette,
        color,
    );
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);

    let bar_x = area.x + mascot_w;
    let bar_w = area.width.saturating_sub(mascot_w);
    let target = Rect::new(bar_x, area.y, bar_w, 1);

    let cmd = &app.input.cmd_line;
    let (colon, rest) = cmd.split_at(cmd.len().min(1));
    let hint = "  (Enter: run · Tab: complete · Esc: cancel)";
    let used = cmd.width() + hint.width() + 2;
    let mut spans = vec![
        RatSpan::raw(" "),
        RatSpan::styled(colon.to_string(), prefix_style),
        RatSpan::styled(rest.to_string(), text_style),
    ];
    if used <= bar_w as usize {
        spans.push(RatSpan::styled(hint, dim));
    }
    frame.render_widget(Paragraph::new(RatLine::from(spans)), target);

    if app.active_modal.is_none() && target.width > 1 {
        let cur_x =
            (target.x + 1 + app.input.cmd_cursor_visual_col()).min(target.x + target.width - 1);
        frame.set_cursor_position(Position::new(cur_x, target.y));
    }
}

/// Only tint PenPen red when knocked out by an error; every other pose stays normal color.
fn mascot_body_role(pose: MascotPose, mood: mascot::Eye) -> Role {
    match pose {
        MascotPose::Still(_) if mood == mascot::Eye::KnockedOut => Role::Error,
        _ => Role::Text,
    }
}

fn draw_mascot(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let pose = app.update_mascot_state(Instant::now());
    let offset = app.mascot_offset;
    let canvas_w = area.width.saturating_sub(1) as usize;
    let (rows, airborne) = match pose {
        MascotPose::Walking(walk_frame) => {
            (mascot::walking_frame_scene(canvas_w, walk_frame), false)
        }
        MascotPose::Asking(eye) => (mascot::asking_scene_at(canvas_w, eye, offset), false),
        MascotPose::Celebrate(elapsed) => {
            mascot::celebrate_scene_with_at(canvas_w, elapsed, app.celebrate_style, offset)
        }
        MascotPose::WakeUp(elapsed) => mascot::wakeup_scene_at(canvas_w, elapsed, offset),
        MascotPose::Idle(idle_frame) => (mascot::idle_scene(canvas_w, idle_frame), false),
        MascotPose::Still(eye) => (mascot::still_scene_at(canvas_w, eye, offset), false),
    };

    let palette = &app.status.palette;
    let color = app.status.color;
    let body_role = mascot_body_role(pose, mascot::mood());
    let body_style = to_ratatui_style(Style::role(body_role), palette, color);
    let edge_style = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let bubble_role = match pose {
        MascotPose::Asking(_) | MascotPose::WakeUp(_) => Role::Warning,
        _ => Role::UiAccent,
    };
    let dots_style = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(bubble_role)
        },
        palette,
        color,
    );

    // Anchor PenPen at the bottom of the area so jumping lifts it 1 full row up.
    let base_top = area.height.saturating_sub(mascot::HEIGHT);
    let top_pad = if airborne {
        base_top.saturating_sub(1)
    } else {
        base_top
    };
    let mut lines: Vec<RatLine<'static>> = (0..top_pad).map(|_| RatLine::default()).collect();
    for row in rows {
        let spans: Vec<RatSpan<'static>> = row
            .into_iter()
            .map(|(text, part)| match part {
                mascot::MascotPart::Space => RatSpan::raw(text),
                mascot::MascotPart::Body => RatSpan::styled(text, body_style),
                mascot::MascotPart::BubbleEdge => RatSpan::styled(text, edge_style),
                mascot::MascotPart::BubbleDots => RatSpan::styled(text, dots_style),
            })
            .collect();
        lines.push(RatLine::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Draws PenPen's streaming comic-book speech bubble centered above its head.
fn draw_mascot_speech_bubble(frame: &mut Frame, app: &TuiApp, input_row: Rect, mascot_w: u16) {
    let Some(speech) = &app.speech else {
        return;
    };
    let now = Instant::now();
    if speech.is_expired(now) {
        return;
    }
    let full = frame.area();
    let mascot_top = input_row
        .y
        .saturating_add(input_row.height.saturating_sub(mascot::HEIGHT));
    let multi_line_input = mascot_top > input_row.y.saturating_add(1);
    let max_box_w = if multi_line_input {
        (mascot_w as usize).saturating_sub(1)
    } else {
        ((mascot_w as usize) + 8)
            .min(full.width.saturating_sub(2) as usize)
            .min(30)
    };
    if max_box_w < 10 {
        return;
    }

    let canvas_w = mascot_w.saturating_sub(1) as usize;
    let mascot_x = mascot::scene_x(canvas_w, mascot::STILL_WIDTH, app.mascot_offset);
    let tail_screen_x = input_row.x as usize + mascot_x + 2;

    let visible = speech.visible_chars(now);
    let (mut rows, box_w) = mascot::comic_bubble_lines(speech.text, visible, max_box_w, 1);
    let bh = rows.len() as u16;
    let bw = (box_w as u16).min(full.width.saturating_sub(1));
    if bh < 4 || bw < 4 || mascot_top < bh.saturating_add(1) {
        return;
    }

    let max_right = if multi_line_input {
        input_row.x.saturating_add(mascot_w)
    } else {
        full.width
    };
    let min_x = input_row.x.saturating_add(1) as usize;
    let max_x = (max_right as usize).saturating_sub(bw as usize).max(min_x);
    let ideal_x = (tail_screen_x + 1).saturating_sub(bw as usize / 2);
    let x = ideal_x.clamp(min_x, max_x) as u16;
    let pointer_col = tail_screen_x
        .saturating_sub(x as usize)
        .clamp(1, (bw as usize).saturating_sub(3));

    // Render the box and the `\/` tail separately so Clear never erases cells beside the tail
    // (such as the top-left corner of the input box).
    rows.pop();
    let box_h = rows.len() as u16;
    let y = mascot_top - bh;
    let box_rect = Rect::new(x, y, bw, box_h);

    frame.render_widget(Clear, box_rect);
    let palette = &app.status.palette;
    let color = app.status.color;
    let border_style = to_ratatui_style(Style::role(Role::UiBorder), palette, color);
    let text_style = to_ratatui_style(Style::role(Role::Text), palette, color);

    let last_box_idx = rows.len().saturating_sub(1);
    let lines: Vec<RatLine<'static>> = rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            if i == 0 || i == last_box_idx {
                RatLine::from(RatSpan::styled(row, border_style))
            } else {
                // "│ " + content + " │"
                let mut chars = row.chars();
                let left: String = chars.by_ref().take(2).collect();
                let rest: Vec<char> = chars.collect();
                let split = rest.len().saturating_sub(2);
                let body: String = rest[..split].iter().collect();
                let right: String = rest[split..].iter().collect();
                RatLine::from(vec![
                    RatSpan::styled(left, border_style),
                    RatSpan::styled(body, text_style),
                    RatSpan::styled(right, border_style),
                ])
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), box_rect);

    let tail_y = y.saturating_add(box_h);
    let tail_x = x.saturating_add(pointer_col as u16);
    if tail_y < mascot_top && tail_y < full.height && tail_x.saturating_add(2) <= full.width {
        let tail_rect = Rect::new(tail_x, tail_y, 2, 1);
        frame.render_widget(Clear, tail_rect);
        frame.render_widget(
            Paragraph::new(RatLine::from(RatSpan::styled("\\/", border_style))),
            tail_rect,
        );
    }
}

/// ANSI theme-friendly border/badge color for each auto-approval mode:
/// Normal uses the configured UI border color (defaults to terminal foreground: white on dark
/// themes, dark on light themes), reserving yellow (`Role::Warning`) for input prompts.
fn auto_mode_color(mode: AutoMode, palette: &crate::base::style::Palette) -> Color {
    match mode {
        AutoMode::Normal => palette.color(Role::UiBorder),
        AutoMode::Test => Color::Ansi(4),
        AutoMode::YesMan => Color::Ansi(5),
        AutoMode::Yolo => Color::Ansi(1),
    }
}

fn draw_input_box(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let auto_color = auto_mode_color(app.status.auto_mode, palette);
    let border_style = to_ratatui_style(
        Style {
            color: Some(auto_color),
            ..Style::default()
        },
        palette,
        color,
    );
    let auto_badge_style = to_ratatui_style(
        Style {
            bold: true,
            color: Some(auto_color),
            ..Style::default()
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let warn = to_ratatui_style(Style::role(Role::Warning), palette, color);

    let (context_segments, _) = split_status_segments(&app.status.segments);
    let mut top_spans: Vec<RatSpan<'static>> = Vec::new();
    let hide_inline_head = mascot::is_shown();
    let default_status_bg = Some(crate::base::style::status_bar_bg(auto_color));
    let status_spans = build_status_spans(
        &context_segments,
        &app.status.style,
        &app.status.separator,
        auto_color,
        default_status_bg,
        palette,
        color,
        hide_inline_head,
    );
    if !status_spans.is_empty() {
        top_spans.push(RatSpan::raw(" "));
        top_spans.extend(status_spans);
        top_spans.push(RatSpan::raw(" "));
    }

    let edit_badge_style = auto_badge_style;
    let hint_text = if area.width >= 98 {
        " · Shift+Tab: mode · Enter: send · Alt+Enter: newline · ^O: edit · Tab: :cmd "
    } else if area.width >= 76 {
        " · Shift+Tab: mode · Enter: send · ^O: edit · Tab: :cmd "
    } else {
        " · Enter: send · Tab: :cmd "
    };
    let bottom_title = RatLine::from(vec![
        RatSpan::styled(
            format!(" {}", app.status.auto_mode.badge()),
            auto_badge_style,
        ),
        RatSpan::styled(" · ", dim),
        RatSpan::styled(app.input.mode_badge(), edit_badge_style),
        RatSpan::styled(hint_text, dim),
    ])
    .right_aligned();

    let mut block = Block::default()
        .title_bottom(bottom_title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let top_status_w: usize = top_spans.iter().map(|sp| sp.content.width()).sum();
    if let Some(notice) = app.active_notice() {
        // Reserve room for corners (2), left status segments, and at least 1 border dash.
        let avail = (area.width as usize).saturating_sub(2 + top_status_w + 1);
        if avail >= 5 {
            let fitted = truncate_display(notice, avail.saturating_sub(2));
            block = block.title_top(
                RatLine::from(RatSpan::styled(format!(" {fitted} "), warn)).right_aligned(),
            );
        }
    }
    if !top_spans.is_empty() {
        block = block.title_top(RatLine::from(top_spans));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let inner_h = inner.height as usize;
    let wrap_w = inner.width.saturating_sub(3).max(1) as usize;
    app.input.set_wrap_width(wrap_w);
    let prompt_style = auto_badge_style;

    let (lines, cur_vrow, cur_vcol, total_vlines) = if app.input.is_empty() {
        app.input.scroll_top = 0;
        let placeholder = vec![RatLine::from(vec![
            RatSpan::styled("❯ ", prompt_style),
            RatSpan::styled("Type a message or :help...", dim),
        ])];
        (placeholder, 0usize, 0usize, 1usize)
    } else {
        let vlines = app.input.visual_lines(wrap_w);
        let total = vlines.len();
        let (cv_row, cv_col) = app.input.cursor_visual_pos(&vlines);

        if cv_row < app.input.scroll_top {
            app.input.scroll_top = cv_row;
        } else if inner_h > 0 && cv_row >= app.input.scroll_top + inner_h {
            app.input.scroll_top = cv_row + 1 - inner_h;
        }
        let max_scroll = total.saturating_sub(inner_h);
        if app.input.scroll_top > max_scroll {
            app.input.scroll_top = max_scroll;
        }
        let scroll_top = app.input.scroll_top;

        let visible: Vec<RatLine<'static>> = vlines
            .into_iter()
            .enumerate()
            .skip(scroll_top)
            .take(inner_h)
            .map(|(vi, vl)| {
                let prefix = if vi == 0 { "❯ " } else { "  " };
                RatLine::from(vec![
                    RatSpan::styled(prefix, prompt_style),
                    RatSpan::raw(vl.text),
                ])
            })
            .collect();
        (visible, cv_row, cv_col, total)
    };
    frame.render_widget(Paragraph::new(lines), inner);

    if total_vlines > inner_h && inner_h > 0 {
        let max_scroll = total_vlines.saturating_sub(inner_h);
        let mut sb_state = ScrollbarState::new(max_scroll).position(app.input.scroll_top);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(None);
        frame.render_stateful_widget(scrollbar, inner, &mut sb_state);
    }

    if app.active_modal.is_none()
        && !app.input.is_vi_command()
        && inner.width > 2
        && inner.height > 0
    {
        let cur_x = (inner.x + 2 + cur_vcol as u16).min(inner.x + inner.width - 1);
        let cur_y = (inner.y + cur_vrow.saturating_sub(app.input.scroll_top) as u16)
            .min(inner.y + inner.height - 1);
        frame.set_cursor_position(Position::new(cur_x, cur_y));
    }
}

fn draw_completion_popup(frame: &mut Frame, app: &TuiApp, input_row: Rect) {
    let Some(popup) = &app.input.completion else {
        return;
    };
    let h = (popup.items.len().min(8) as u16) + 2;
    let w = input_row.width.clamp(24, 64);
    let x = input_row.x + mascot_width(input_row.width);
    let y = input_row.y.saturating_sub(h);
    let area = Rect::new(x, y, w.min(frame.area().width.saturating_sub(x)), h);
    frame.render_widget(Clear, area);

    let accent = to_ratatui_style(
        Style::role(Role::UiAccent),
        &app.status.palette,
        app.status.color,
    );
    let dim = to_ratatui_style(
        Style::role(Role::Dim),
        &app.status.palette,
        app.status.color,
    );
    let hl = RatStyle::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);

    let popup_title = if app.input.is_vi_command()
        || app
            .input
            .lines
            .get(app.input.row)
            .is_some_and(|l| l.trim_start().starts_with(':'))
    {
        " Completions (Tab / Enter) "
    } else if app.input.has_active_at_mention() {
        " Files (@ · Tab / Enter) "
    } else {
        " Paths (Tab / Enter) "
    };
    let block = Block::default()
        .title(RatSpan::styled(popup_title, accent))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let page_h = inner.height as usize;
    let offset = popup.selected.saturating_sub(page_h.saturating_sub(1));
    let name_col = popup
        .items
        .iter()
        .map(|c| c.display.chars().count())
        .max()
        .unwrap_or(14)
        .clamp(12, 28);
    let lines: Vec<RatLine<'static>> = popup
        .items
        .iter()
        .enumerate()
        .skip(offset)
        .take(page_h)
        .map(|(i, cand)| {
            let style = if i == popup.selected {
                hl
            } else {
                RatStyle::default()
            };
            let desc_style = if i == popup.selected { hl } else { dim };
            let pad = name_col.saturating_sub(cand.display.chars().count());
            let mut spans = vec![RatSpan::styled(
                format!(" {}{} ", cand.display, " ".repeat(pad)),
                style,
            )];
            if !cand.description.is_empty() {
                spans.push(RatSpan::styled(cand.description.clone(), desc_style));
            }
            RatLine::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn truncate_display(text: &str, max_cells: usize) -> String {
    if text.width() <= max_cells {
        return text.to_string();
    }
    if max_cells == 0 {
        return String::new();
    }
    if max_cells == 1 {
        return "…".to_string();
    }
    let limit = max_cells - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

const METRIC_FIELDS: &[&str] = &["tokens", "context", "cached", "cost"];

fn is_metric_segment(segment: &StatusSegment) -> bool {
    !segment.fields.is_empty()
        && segment
            .fields
            .iter()
            .all(|f| METRIC_FIELDS.contains(&f.as_str()))
}

fn is_mode_segment(segment: &StatusSegment) -> bool {
    segment.fields.len() == 1 && segment.fields[0] == "mode"
}

type StatusSegmentList = Vec<(String, StatusSegment)>;

fn split_status_segments(
    segments: &[(String, StatusSegment)],
) -> (StatusSegmentList, StatusSegmentList) {
    let mut context = Vec::new();
    let mut metrics = Vec::new();
    for (text, seg) in segments {
        if is_metric_segment(seg) {
            metrics.push((text.clone(), seg.clone()));
        } else {
            context.push((text.clone(), seg.clone()));
        }
    }
    (context, metrics)
}

fn strip_inline_mascot_head(text: &str, separator: &str) -> String {
    let head = mascot::head();
    let sep = format_status_sep(separator);
    let mut out = if !separator.is_empty() {
        let mid = format!("{sep}{head} ");
        let end = format!("{sep}{head}");
        let s = text.replace(&mid, &sep);
        s.strip_suffix(&end).unwrap_or(&s).to_string()
    } else {
        text.to_string()
    };
    if let Some(rest) = out.strip_prefix(&head) {
        let trimmed = rest.trim_start();
        let after_sep = if !separator.is_empty() {
            trimmed
                .strip_prefix(separator)
                .map(str::trim_start)
                .unwrap_or(trimmed)
        } else {
            trimmed
        };
        out = after_sep
            .strip_prefix("│ ")
            .unwrap_or(after_sep)
            .to_string();
    }
    out
}

fn format_status_sep(separator: &str) -> String {
    if separator.is_empty() {
        " ".to_string()
    } else {
        format!(" {separator} ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockBg {
    /// Inverted auto-mode badge (`CHAT` / `CODE`): dark text on `auto_color` background
    /// (uses `Modifier::REVERSED` when `auto_color == Color::Default` so the pill fills
    /// with the terminal's foreground color).
    InvertedAuto,
    /// Explicit or auto-tinted solid background color.
    Color(Color),
}

fn push_text_with_sep(
    spans: &mut Vec<RatSpan<'static>>,
    text: &str,
    sep_str: &str,
    color_sep: bool,
    body_style: RatStyle,
    sep_style: RatStyle,
) {
    if !color_sep || sep_str.is_empty() || !text.contains(sep_str) {
        spans.push(RatSpan::styled(text.to_string(), body_style));
        return;
    }
    for (idx, part) in text.split(sep_str).enumerate() {
        if idx > 0 {
            spans.push(RatSpan::styled(sep_str.to_string(), sep_style));
        }
        if !part.is_empty() {
            spans.push(RatSpan::styled(part.to_string(), body_style));
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "view rendering helper takes layout rectangles and display flags directly"
)]
fn build_status_spans(
    segments: &[(String, StatusSegment)],
    style_name: &str,
    separator: &str,
    auto_color: Color,
    default_bg: Option<Color>,
    palette: &crate::base::style::Palette,
    color: bool,
    hide_inline_head: bool,
) -> Vec<RatSpan<'static>> {
    let mut spans: Vec<RatSpan<'static>> = Vec::new();
    let sep_str = format_status_sep(separator);
    let color_sep = !separator.is_empty();
    let cleaned: Vec<(String, &StatusSegment, Option<BlockBg>)> = segments
        .iter()
        .filter_map(|(text, seg)| {
            let t = if hide_inline_head {
                strip_inline_mascot_head(text, separator)
            } else {
                text.clone()
            };
            let bg = match seg.background() {
                Some(Color::Auto) | None => {
                    if default_bg.is_some() && is_mode_segment(seg) {
                        Some(BlockBg::InvertedAuto)
                    } else {
                        default_bg.map(BlockBg::Color)
                    }
                }
                Some(explicit) => Some(BlockBg::Color(explicit)),
            };
            (!t.is_empty()).then_some((t, seg, bg))
        })
        .collect();

    let bg_as_fg = |b: BlockBg| -> Color {
        match b {
            BlockBg::InvertedAuto => auto_color,
            BlockBg::Color(c) => c,
        }
    };

    if style_name == "blocks" {
        let (on_blocks, after): (Vec<_>, Vec<_>) = cleaned.iter().partition(|v| v.2.is_some());
        let mut previous: Option<BlockBg> = None;
        for (i, (text, segment, bg)) in on_blocks.iter().enumerate() {
            let bg = bg.expect("partitioned on Some");
            let same_bg = previous == Some(bg);
            let sep_bg = match bg {
                BlockBg::InvertedAuto => None,
                BlockBg::Color(c) => Some(c),
            };
            let sep_style = to_ratatui_style(
                Style {
                    color: Some(auto_color),
                    bg: sep_bg,
                    ..Style::default()
                },
                palette,
                color,
            );
            if same_bg {
                spans.push(RatSpan::styled(sep_str.clone(), sep_style));
            } else {
                let (edge, edge_style) = match (previous, bg) {
                    (None, curr) => (
                        "░▒▓",
                        to_ratatui_style(
                            Style {
                                color: Some(bg_as_fg(curr)),
                                ..Style::default()
                            },
                            palette,
                            color,
                        ),
                    ),
                    (Some(before), BlockBg::Color(curr_c)) => (
                        "▓▒░",
                        to_ratatui_style(
                            Style {
                                color: Some(bg_as_fg(before)),
                                bg: Some(curr_c),
                                ..Style::default()
                            },
                            palette,
                            color,
                        ),
                    ),
                    (Some(before), BlockBg::InvertedAuto) => {
                        if auto_color == Color::Default {
                            (
                                "░▒▓",
                                to_ratatui_style(
                                    Style {
                                        color: Some(Color::Default),
                                        bg: Some(bg_as_fg(before)),
                                        ..Style::default()
                                    },
                                    palette,
                                    color,
                                ),
                            )
                        } else {
                            (
                                "▓▒░",
                                to_ratatui_style(
                                    Style {
                                        color: Some(bg_as_fg(before)),
                                        bg: Some(auto_color),
                                        ..Style::default()
                                    },
                                    palette,
                                    color,
                                ),
                            )
                        }
                    }
                };
                spans.push(RatSpan::styled(edge, edge_style));
            }
            let body_style = match bg {
                BlockBg::InvertedAuto => {
                    if auto_color == Color::Default {
                        let mut st = to_ratatui_style(
                            Style {
                                color: Some(Color::Default),
                                bold: true,
                                ..Style::default()
                            },
                            palette,
                            color,
                        );
                        if color {
                            st = st.add_modifier(Modifier::REVERSED);
                        }
                        st
                    } else {
                        let inverted_fg = crate::base::style::detected_terminal_bg()
                            .map(|(r, g, b)| Color::Rgb(r, g, b))
                            .unwrap_or(Color::Ansi(0));
                        to_ratatui_style(
                            Style {
                                color: Some(segment.text().unwrap_or(inverted_fg)),
                                bg: Some(auto_color),
                                bold: true,
                                ..Style::default()
                            },
                            palette,
                            color,
                        )
                    }
                }
                BlockBg::Color(c) => {
                    let text_color = segment.text().or(Some(Color::Default));
                    to_ratatui_style(
                        Style {
                            color: text_color,
                            bg: Some(c),
                            bold: i == 0,
                            ..Style::default()
                        },
                        palette,
                        color,
                    )
                }
            };
            let pad_left = if same_bg { "" } else { " " };
            let next_same_bg = on_blocks.get(i + 1).is_some_and(|n| n.2 == Some(bg));
            let pad_right = if next_same_bg { "" } else { " " };
            let padded = format!("{pad_left}{text}{pad_right}");
            let inner_sep_style = if matches!(bg, BlockBg::InvertedAuto) {
                body_style
            } else {
                sep_style
            };
            push_text_with_sep(
                &mut spans,
                &padded,
                &sep_str,
                color_sep,
                body_style,
                inner_sep_style,
            );
            previous = Some(bg);
        }
        if let Some(last) = previous {
            spans.push(RatSpan::styled(
                "▓▒░",
                to_ratatui_style(
                    Style {
                        color: Some(bg_as_fg(last)),
                        ..Style::default()
                    },
                    palette,
                    color,
                ),
            ));
        }
        let plain_sep = to_ratatui_style(
            Style {
                color: Some(auto_color),
                ..Style::default()
            },
            palette,
            color,
        );
        for (text, segment, _) in &after {
            let st = to_ratatui_style(
                Style {
                    color: segment.text(),
                    ..Style::role(Role::Dim)
                },
                palette,
                color,
            );
            push_text_with_sep(
                &mut spans,
                &format!(" {text}"),
                &sep_str,
                color_sep,
                st,
                plain_sep,
            );
        }
    } else {
        let sep = to_ratatui_style(
            Style {
                color: Some(auto_color),
                ..Style::default()
            },
            palette,
            color,
        );
        for (i, (text, segment, _)) in cleaned.iter().enumerate() {
            if i > 0 {
                spans.push(RatSpan::styled(sep_str.clone(), sep));
            }
            let st = if is_mode_segment(segment)
                && segment.background().is_none()
                && segment.text().is_none()
            {
                to_ratatui_style(
                    Style {
                        color: Some(auto_color),
                        bold: true,
                        ..Style::default()
                    },
                    palette,
                    color,
                )
            } else {
                to_ratatui_style(
                    Style {
                        color: segment.background().or(segment.text()),
                        ..Style::default()
                    },
                    palette,
                    color,
                )
            };
            push_text_with_sep(&mut spans, text, &sep_str, color_sep, st, sep);
        }
    }
    spans
}

fn draw_metrics_bar(frame: &mut Frame, app: &TuiApp, area: Rect) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let auto_color = auto_mode_color(app.status.auto_mode, palette);
    let (_, metric_segments) = split_status_segments(&app.status.segments);
    let mut spans = build_status_spans(
        &metric_segments,
        &app.status.style,
        &app.status.separator,
        auto_color,
        None,
        palette,
        color,
        false,
    );
    if !spans.is_empty() {
        spans.push(RatSpan::raw(" "));
    }
    frame.render_widget(
        Paragraph::new(RatLine::from(spans)).alignment(Alignment::Right),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::draw;
    use crate::ui::tui::app::TuiApp;
    use crate::ui::tui::event::{CircuitId, PromptRequest, StreamChunk, TuiEvent};
    use crate::ui::tui::input::EditStyle;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn renders_single_split_and_modal_layouts_without_panicking() {
        let mut app = TuiApp::new(EditStyle::Vi, true, true);
        app.apply_event(TuiEvent::UserMessage {
            circuit: CircuitId::Design,
            text: "Hello PenPen".into(),
        });
        app.apply_event(TuiEvent::StreamStart {
            circuit: CircuitId::Design,
        });
        app.status.attachments = vec!["Cargo.toml".into(), "src/main.rs".into()];
        app.apply_event(TuiEvent::StreamChunk {
            circuit: CircuitId::Design,
            chunk: StreamChunk::Thinking("pondering...".into()),
        });
        app.apply_event(TuiEvent::StreamChunk {
            circuit: CircuitId::Design,
            chunk: StreamChunk::Text("Hi there!".into()),
        });
        app.apply_event(TuiEvent::StreamEnd {
            circuit: CircuitId::Design,
        });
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

        for (w, h, split) in [(100, 30, false), (100, 30, true), (40, 12, false)] {
            app.split = split;
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw(f, &mut app)).unwrap();
        }
        app.apply_event(TuiEvent::Spinner {
            circuit: CircuitId::Design,
            message: Some("Generating".into()),
        });
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        app.open_next_prompt(Some(CircuitId::Build));
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        // Diff preview window alongside inline choice menu
        app.apply_event(TuiEvent::DiffPreview {
            preview: Some((
                "Proposed change".into(),
                vec!["diff src/main.rs".into(), "-old".into(), "+new".into()],
            )),
        });
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        // Full interactive Diff modal window
        let (tx_d, _rx_d) = sync_channel(1);
        app.active_modal = None;
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Design,
            request: PromptRequest::Diff {
                title: "Feature diff".into(),
                lines: vec!["@@ -1,2 +1,2 @@".into(), "-a".into(), "+b".into()],
                reply: tx_d,
            },
            global: false,
        });
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
    }
    #[test]
    fn renders_auto_mode_badge_left_of_vi_badge_and_colors_input_border() {
        use crate::domain::config::settings::AutoMode;
        use ratatui::style::Color as RatColor;

        let mut app = TuiApp::new(EditStyle::Vi, true, true);
        app.input.vi_mode = crate::ui::tui::input::ViMode::Normal;

        for (mode, expected_badge, expected_fg) in [
            (AutoMode::Normal, "NORMAL", RatColor::Reset),
            (AutoMode::Test, "YES TEST", RatColor::Blue),
            (AutoMode::YesMan, "YES MAN", RatColor::Magenta),
            (AutoMode::Yolo, "YOLO", RatColor::Red),
        ] {
            app.status.auto_mode = mode;
            let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
            term.draw(|f| draw(f, &mut app)).unwrap();
            let buf = term.backend().buffer();
            let bottom_border_y = 22u16; // row above the 1-line metrics bar
            let row_text: String = (0..110)
                .map(|x| buf[(x, bottom_border_y)].symbol())
                .collect();
            let badge_pos = row_text
                .find(expected_badge)
                .unwrap_or_else(|| panic!("missing {expected_badge} in {row_text:?}"));
            let vi_pos = row_text
                .find("VI:NOR")
                .unwrap_or_else(|| panic!("missing VI:NOR in {row_text:?}"));
            assert!(
                badge_pos < vi_pos,
                "{expected_badge} must be to the left of VI:NOR in {row_text:?}"
            );
            // Input box top-right corner cell carries the border color.
            let corner_fg = buf[(109, 18)].fg;
            assert_eq!(corner_fg, expected_fg, "mode={mode:?}");
            // VI badge shares the active auto-mode color for visual consistency.
            let vi_col = row_text[..vi_pos].chars().count() as u16;
            assert_eq!(
                buf[(vi_col, bottom_border_y)].fg,
                expected_fg,
                "VI badge mode={mode:?}"
            );
            // Main response pane border defaults to white/Reset (not forced blue).
            assert_eq!(buf[(0, 1)].fg, RatColor::Reset);
        }
    }

    #[test]
    fn mode_notice_stays_right_of_status_bar_without_overlapping() {
        use crate::domain::config::settings::StatusSegment;

        let mut app = TuiApp::new(EditStyle::Vi, true, true);
        app.status.style = "plain".into();
        app.status.segments = vec![(
            "CHAT | mistral-large | main-session".into(),
            StatusSegment {
                fields: vec!["mode".into(), "model".into(), "session".into()],
                background: None,
                text: None,
            },
        )];
        app.set_notice("YES MAN — a very long mode description that must not overlap status");

        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let top_border_y = 14u16;
        let row_text: String = (0..80).map(|x| buf[(x, top_border_y)].symbol()).collect();
        assert!(
            row_text.contains("CHAT | mistral-large | main-session"),
            "status bar was overwritten by notice: {row_text:?}"
        );
    }

    #[test]
    fn scrollbar_renders_only_thumb_without_track() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let body = (0..60)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let chat = CircuitId::Chat(crate::ui::tui::event::FIRST_CHAT_TAB);
        app.apply_event(TuiEvent::StreamStart { circuit: chat });
        app.apply_event(TuiEvent::StreamChunk {
            circuit: chat,
            chunk: StreamChunk::Text(body),
        });
        app.apply_event(TuiEvent::StreamEnd { circuit: chat });

        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();

        // Main pane inner area sits inside the 1-cell border; scrollbar is at the rightmost inner column.
        let pane = app.regions.chat_pane_rect;
        let sb_x = pane.x + pane.width - 2;
        let sb_cells: Vec<&str> = ((pane.y + 1)..(pane.y + pane.height - 1))
            .map(|y| buf[(sb_x, y)].symbol())
            .collect();

        assert!(
            sb_cells.contains(&"█"),
            "expected thumb block in scrollbar column, got: {sb_cells:?}"
        );
        assert!(
            !sb_cells.iter().any(|s| matches!(*s, "│" | "↑" | "↓")),
            "scrollbar must not draw track or arrow symbols: {sb_cells:?}"
        );
    }

    #[test]
    fn input_box_soft_wraps_long_text_and_tracks_cursor() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let long_msg = "Bonjour PenPen, ceci est une très longue phrase sans retour à la ligne qui doit revenir à la ligne automatiquement quand elle touche le bord droit de la zone de saisie";
        app.input.load_text(long_msg);

        let mut term = Terminal::new(TestBackend::new(70, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        let cursor = term.get_cursor_position().unwrap();
        let buf = term.backend().buffer();

        // Collect rendered input rows (between the top and bottom borders of the input box).
        let rendered: String = (0..24)
            .map(|y| (0..70).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            rendered.contains("Bonjour PenPen"),
            "missing start of wrapped input in:\n{rendered}"
        );
        assert!(
            rendered.contains("zone de saisie"),
            "missing tail of wrapped input (clipped overflow!) in:\n{rendered}"
        );

        // Locate the row displaying the prompt "❯ " and verify the cursor moved to a wrapped row below it.
        let prompt_y = (0..24u16)
            .find(|&y| {
                let row: String = (0..70).map(|x| buf[(x, y)].symbol()).collect();
                row.contains("❯ Bonjour")
            })
            .expect("prompt line not found");
        assert!(
            cursor.y > prompt_y,
            "cursor should wrap onto a lower visual row: prompt_y={prompt_y}, cursor={cursor:?}"
        );
        assert!(
            cursor.x < 69,
            "cursor must stay inside the right border: cursor={cursor:?}"
        );
    }

    #[test]
    fn input_box_scrolls_vertically_when_wrapped_lines_exceed_max_height() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        let mut huge = String::new();
        for i in 0..40 {
            huge.push_str(&format!("segment{i:02} "));
        }
        huge.push_str("FIN_VISIBLE");
        app.input.load_text(&huge);

        let mut term = Terminal::new(TestBackend::new(60, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();

        let rendered: String = (0..24)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains("FIN_VISIBLE"),
            "tail of deeply wrapped input must stay scrolled into view:\n{rendered}"
        );
        assert!(
            app.input.scroll_top > 0,
            "expected input box to scroll down"
        );
    }

    #[test]
    fn renders_three_circuit_tabs_plan_banner_and_three_way_split_on_wide_terminal() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.status.plan_running = true;
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Plan,
            request: PromptRequest::Confirm {
                prompt: "Audit verdict (I-1): GO?".into(),
                default_yes: true,
                reply: tx,
            },
            global: false,
        });
        app.split = true;

        let mut term = Terminal::new(TestBackend::new(130, 30)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();

        // All 4 tabs are shown by default, and the 3 default split panes have non-zero widths.
        for circuit in CircuitId::ALL {
            assert!(
                app.regions.code_tabs[circuit.index()].width > 0,
                "tab {circuit:?} should be shown when reviews are enabled"
            );
        }
        for circuit in [CircuitId::Design, CircuitId::Plan, CircuitId::Build] {
            assert!(
                app.regions.pane_rects[circuit.index()].width > 0,
                "pane {circuit:?} should be drawn in default 3-way split"
            );
        }
        assert_eq!(app.regions.pane_rects[CircuitId::Review.index()].width, 0);

        // Banner says "! Plan asks: ..."
        let buf = term.backend().buffer();
        let banner_y = app.regions.prompt_banner.y;
        let banner_text: String = (0..130).map(|x| buf[(x, banner_y)].symbol()).collect();
        assert!(
            banner_text.contains("! Plan asks: Audit verdict (I-1): GO?"),
            "unexpected banner: {banner_text:?}"
        );

        // On a narrower terminal (< 120 cols), split shows Design + Plan (since Plan is running).
        let mut narrow = Terminal::new(TestBackend::new(90, 30)).unwrap();
        narrow.draw(|f| draw(f, &mut app)).unwrap();
        assert!(app.regions.pane_rects[CircuitId::Design.index()].width > 0);
        assert!(app.regions.pane_rects[CircuitId::Plan.index()].width > 0);
        assert_eq!(app.regions.pane_rects[CircuitId::Build.index()].width, 0);
    }

    #[test]
    fn code_mode_hides_review_tab_when_disabled_and_respects_custom_split() {
        use crate::domain::config::settings::CodePane;

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.status.reviews_enabled = false;
        app.status.code_split = vec![CodePane::Plan, CodePane::Exec];
        app.split = true;

        let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let top_row: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();

        // Tab bar shows Spec, Plan, Exec (not Review) — unaffected by `code.split`.
        assert!(top_row.contains("[1] Spec"), "{top_row:?}");
        assert!(top_row.contains("[2] Plan"), "{top_row:?}");
        assert!(top_row.contains("[3] Exec"), "{top_row:?}");
        assert!(
            !top_row.contains("Review"),
            "Review tab must be hidden: {top_row:?}"
        );
        assert_eq!(app.regions.code_tabs[CircuitId::Review.index()].width, 0);

        // Split view renders ONLY the configured [plan, exec] panes side by side.
        assert_eq!(app.regions.pane_rects[CircuitId::Design.index()].width, 0);
        assert!(app.regions.pane_rects[CircuitId::Plan.index()].width > 0);
        assert!(app.regions.pane_rects[CircuitId::Build.index()].width > 0);
        assert_eq!(app.regions.pane_rects[CircuitId::Review.index()].width, 0);
    }

    #[test]
    fn chat_mode_renders_only_chat_tab_and_no_progress_sidebar() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = false;

        let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let top_row: String = (0..110).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(
            top_row.contains("[1] Chat"),
            "expected [1] Chat tab in {top_row:?}"
        );
        assert!(
            top_row.contains("[+]"),
            "expected [+] new tab button in {top_row:?}"
        );
        assert!(
            !top_row.contains("Plan"),
            "unexpected Plan tab in CHAT mode: {top_row:?}"
        );
        assert!(
            !top_row.contains("Exec"),
            "unexpected Exec tab in CHAT mode: {top_row:?}"
        );
        assert!(
            !top_row.contains("Review"),
            "unexpected Review tab in CHAT mode: {top_row:?}"
        );
        assert!(
            !top_row.contains("Split"),
            "unexpected Split button in CHAT mode: {top_row:?}"
        );
        assert_eq!(app.regions.code_tabs[CircuitId::Plan.index()].width, 0);
        assert_eq!(app.regions.code_tabs[CircuitId::Build.index()].width, 0);
        assert_eq!(app.regions.code_tabs[CircuitId::Review.index()].width, 0);
        assert_eq!(app.regions.chat_tabs.len(), 1);
        assert!(app.regions.btn_new_tab.width > 0);
    }

    #[test]
    fn chat_mode_renders_multiple_tabs_badges_banner_and_handles_narrow_overflow() {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.apply_event(TuiEvent::AddChatTab {
            id: 2,
            title: "work".into(),
            select: false,
        });
        app.apply_event(TuiEvent::AddChatTab {
            id: 3,
            title: "@coder".into(),
            select: false,
        });
        app.apply_event(TuiEvent::Show {
            circuit: CircuitId::Chat(2),
            message: crate::domain::ui_port::Message::Text("background reply".into()),
        });
        let (tx, _rx) = sync_channel(1);
        app.apply_event(TuiEvent::Prompt {
            circuit: CircuitId::Chat(3),
            request: PromptRequest::Confirm {
                prompt: "Run tests?".into(),
                default_yes: true,
                reply: tx,
            },
            global: false,
        });

        let mut term = Terminal::new(TestBackend::new(120, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let top_row: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(top_row.contains("[1] Chat"), "{top_row:?}");
        assert!(top_row.contains("[2] work"), "{top_row:?}");
        assert!(
            top_row.contains("(1)"),
            "expected unread badge in {top_row:?}"
        );
        assert!(top_row.contains("[3] @coder"), "{top_row:?}");
        assert!(
            top_row.contains("[1!]"),
            "expected prompt badge in {top_row:?}"
        );
        assert!(top_row.contains("[+]"), "{top_row:?}");
        assert_eq!(app.regions.chat_tabs.len(), 3);

        let banner_row: String = (0..120).map(|x| buf[(x, 1)].symbol()).collect();
        assert!(
            banner_row.contains("! @coder asks: Run tests?"),
            "unexpected chat prompt banner: {banner_row:?}"
        );

        // Narrow terminal with 6 tabs keeps active tab visible with overflow indicators and right controls.
        for id in 4..=6 {
            app.apply_event(TuiEvent::AddChatTab {
                id,
                title: format!("session-{id}"),
                select: id == 4,
            });
        }
        let mut narrow = Terminal::new(TestBackend::new(82, 24)).unwrap();
        narrow.draw(|f| draw(f, &mut app)).unwrap();
        let nbuf = narrow.backend().buffer();
        let narrow_top: String = (0..82).map(|x| nbuf[(x, 0)].symbol()).collect();
        assert!(narrow_top.contains("[4] session-4"), "{narrow_top:?}");
        assert!(narrow_top.contains("[Mouse:ON]"), "{narrow_top:?}");
        assert!(
            narrow_top.contains('◀') || narrow_top.contains('▶'),
            "expected overflow arrow in {narrow_top:?}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn code_mode_renders_macro_progress_sidebar_for_plan_and_build() {
        use crate::domain::harness::progress::{
            DeliverableProgress, DeliverableStage, FinalReviewStage, HarnessProgress,
            IncrementProgress, IncrementStage, ObjectiveProgress, ObjectiveStage, TaskProgress,
            TaskStage,
        };

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.status.plan_running = true;
        app.status.build_running = true;
        app.status.progress = Some(HarnessProgress {
            specs_objectives: 2,
            specs_locked: true,
            objectives: vec![
                ObjectiveProgress {
                    id: "OBJ-1".into(),
                    title: "Greet user".into(),
                    stage: ObjectiveStage::Done,
                    ..Default::default()
                },
                ObjectiveProgress {
                    id: "OBJ-2".into(),
                    title: "Accept name".into(),
                    stage: ObjectiveStage::InProgress,
                    ..Default::default()
                },
            ],
            increments: vec![
                IncrementProgress {
                    id: "I-1".into(),
                    stage: IncrementStage::Planned,
                    objectives_count: 1,
                    ..Default::default()
                },
                IncrementProgress {
                    id: "I-2".into(),
                    stage: IncrementStage::Planning,
                    objectives_count: 1,
                    ..Default::default()
                },
            ],
            deliverables: vec![
                DeliverableProgress {
                    id: "D-1".into(),
                    title: "Hello world".into(),
                    covers: vec!["OBJ-1".into()],
                    stage: DeliverableStage::Reviewed,
                    tasks_done: 1,
                    tasks_total: 1,
                    tasks: vec![TaskProgress {
                        id: "T-1".into(),
                        title: "Print greeting".into(),
                        stage: TaskStage::Done,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                DeliverableProgress {
                    id: "D-2".into(),
                    title: "Name argument".into(),
                    covers: vec!["OBJ-2".into()],
                    stage: DeliverableStage::Building,
                    tasks_done: 1,
                    tasks_total: 2,
                    tasks: vec![
                        TaskProgress {
                            id: "T-2".into(),
                            title: "Parse CLI flag".into(),
                            stage: TaskStage::Done,
                            ..Default::default()
                        },
                        TaskProgress {
                            id: "T-3".into(),
                            title: "Format output".into(),
                            stage: TaskStage::InProgress,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
            final_review: FinalReviewStage::Pending,
        });

        let mut term = Terminal::new(TestBackend::new(140, 34)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let rendered: String = (0..34)
            .map(|y| (0..140).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Plan & Backlog"), "{rendered}");
        assert!(rendered.contains("OBJECTIVES"), "{rendered}");
        assert!(rendered.contains("OBJ-1"), "{rendered}");
        assert!(rendered.contains("Greet user"), "{rendered}");
        assert!(rendered.contains("PLAN"), "{rendered}");
        assert!(rendered.contains("Increment I-1"), "{rendered}");
        assert!(rendered.contains("BUILD"), "{rendered}");
        assert!(rendered.contains("D-1"), "{rendered}");
        assert!(rendered.contains("Hello world"), "{rendered}");
        assert!(rendered.contains("T-2"), "{rendered}");
        assert!(rendered.contains("Parse CLI flag"), "{rendered}");
        assert!(rendered.contains("build 1/2"), "{rendered}");
        assert!(rendered.contains("Final review"), "{rendered}");
    }

    #[test]
    fn mascot_only_turns_red_on_error_and_stays_normal_when_celebrating_or_happy() {
        use super::{MascotPose, mascot_body_role};
        use crate::base::style::Role;
        use crate::ui::mascot::Eye;
        use std::time::Duration;

        assert_eq!(
            mascot_body_role(
                MascotPose::Celebrate(Duration::from_millis(200)),
                Eye::Happy
            ),
            Role::Text,
            "celebrating jump must not turn green"
        );
        assert_eq!(
            mascot_body_role(MascotPose::Still(Eye::Happy), Eye::Happy),
            Role::Text,
            "happy rest must not turn green"
        );
        assert_eq!(
            mascot_body_role(MascotPose::Still(Eye::Surprised), Eye::Surprised),
            Role::Text,
            "surprised rest must stay normal color"
        );
        assert_eq!(
            mascot_body_role(MascotPose::Still(Eye::Open), Eye::Open),
            Role::Text
        );
        assert_eq!(
            mascot_body_role(MascotPose::Still(Eye::KnockedOut), Eye::KnockedOut),
            Role::Error,
            "knocked out error state may turn red"
        );
    }

    #[test]
    fn plan_overlay_renders_full_untruncated_objectives_deliverables_and_tasks() {
        use crate::domain::harness::progress::{
            DeliverableProgress, DeliverableStage, FinalReviewStage, HarnessProgress,
            IncrementProgress, IncrementStage, ObjectiveProgress, ObjectiveStage, TaskProgress,
            TaskStage,
        };

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = true;
        app.plan_overlay_open = true;
        app.status.progress = Some(HarnessProgress {
            specs_objectives: 1,
            specs_locked: true,
            objectives: vec![ObjectiveProgress {
                id: "OBJ-1".into(),
                title: "A very long objective title that would normally be truncated in the narrow sidebar".into(),
                given: "An initialized workspace".into(),
                when: "The user opens the full plan view".into(),
                then: "Every word of every specification is visible without ellipsis".into(),
                examples: vec!["Alt+P opens full view".into()],
                stage: ObjectiveStage::InProgress,
                ..Default::default()
            }],
            increments: vec![IncrementProgress {
                id: "I-1".into(),
                added: vec!["OBJ-1".into()],
                stage: IncrementStage::Planned,
                objectives_count: 1,
                ..Default::default()
            }],
            deliverables: vec![DeliverableProgress {
                id: "D-1".into(),
                title: "Full untruncated deliverable title with complete acceptance command".into(),
                increment: "I-1".into(),
                description: "Renders the full plan overlay with word wrapping.".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "cargo test plan_overlay_renders_full".into(),
                commit_type: "feat".into(),
                scope: "tui".into(),
                stage: DeliverableStage::Building,
                tasks_done: 0,
                tasks_total: 1,
                tasks: vec![TaskProgress {
                    id: "T-1".into(),
                    title: "Render wrapped deliverable and task details cleanly".into(),
                    description: "Ensure zero truncation for titles, oracles and notes.".into(),
                    oracle: "cargo test --lib tui::view".into(),
                    notes: "Keep the synthetic sidebar alongside.".into(),
                    stage: TaskStage::InProgress,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            final_review: FinalReviewStage::Pending,
        });

        let mut term = Terminal::new(TestBackend::new(110, 42)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let rendered: String = (0..42)
            .map(|y| (0..110).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(rendered.contains("Plan & Backlog (Full"), "{rendered}");
        assert!(rendered.contains("narrow sidebar"), "{rendered}");
        assert!(
            rendered.contains("Given: An initialized workspace"),
            "{rendered}"
        );
        assert!(rendered.contains("Alt+P opens full view"), "{rendered}");
        assert!(
            rendered.contains("complete acceptance command"),
            "{rendered}"
        );
        assert!(
            rendered.contains("cargo test plan_overlay_renders_full"),
            "{rendered}"
        );
        assert!(
            rendered.contains("cargo test --lib tui::view"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Keep the synthetic sidebar alongside."),
            "{rendered}"
        );
        assert!(app.regions.plan_window.width > 60);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn default_status_bar_omits_penpen_inverts_mode_and_colors_separators_with_auto_mode() {
        use super::strip_inline_mascot_head;
        use crate::domain::config::settings::{AutoMode, StatusSegment, TuiSettings};
        use crate::ui::mascot;
        use ratatui::style::{Color as RatColor, Modifier};

        let seg = |fields: &[&str], text: Option<&str>| StatusSegment {
            fields: fields.iter().map(|s| (*s).into()).collect(),
            background: None,
            text: text.map(str::to_string),
        };

        let defaults = TuiSettings::default();
        assert_eq!(defaults.status[0].fields, ["mode"]);
        assert!(
            !defaults
                .status
                .iter()
                .any(|s| s.fields.iter().any(|f| f == "penpen")),
            "default status bar must not include penpen head: {:?}",
            defaults.status
        );

        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.style = "blocks".into();
        app.status.separator = "·".into();
        app.status.segments = vec![
            ("CHAT".into(), seg(&["mode"], None)),
            ("claude · high".into(), seg(&["model", "reasoning"], None)),
            ("coder".into(), seg(&["agent"], Some("yellow"))),
            ("1.2k tok · $0.05".into(), seg(&["tokens", "cost"], None)),
        ];

        for (mode, expected_fg) in [
            (AutoMode::Normal, RatColor::Reset),
            (AutoMode::Test, RatColor::Blue),
            (AutoMode::YesMan, RatColor::Magenta),
            (AutoMode::Yolo, RatColor::Red),
        ] {
            app.status.auto_mode = mode;
            let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
            term.draw(|f| draw(f, &mut app)).unwrap();
            let buf = term.backend().buffer();

            let top_border_y = 18u16;
            let row_text: String = (0..100).map(|x| buf[(x, top_border_y)].symbol()).collect();
            assert!(
                row_text.contains("░▒▓ CHAT ▓▒░ claude · high · coder ▓▒░"),
                "unexpected status layout for {mode:?}: {row_text:?}"
            );

            let open_col = row_text[..row_text.find("░▒▓").unwrap()].chars().count() as u16;
            let chat_col = row_text[..row_text.find("CHAT").unwrap()].chars().count() as u16;
            let mid_col = row_text[..row_text.find("▓▒░ claude").unwrap()]
                .chars()
                .count() as u16;

            assert_eq!(
                buf[(open_col, top_border_y)].fg,
                expected_fg,
                "open edge mode={mode:?}"
            );
            assert_eq!(
                buf[(mid_col, top_border_y)].fg,
                expected_fg,
                "mid edge mode={mode:?}"
            );
            assert!(
                buf[(chat_col, top_border_y)]
                    .modifier
                    .contains(Modifier::BOLD),
                "CHAT must be bold for {mode:?}"
            );
            if mode == AutoMode::Normal {
                assert!(
                    buf[(chat_col, top_border_y)]
                        .modifier
                        .contains(Modifier::REVERSED),
                    "CHAT must invert terminal colors in Normal mode"
                );
            } else {
                assert_eq!(
                    buf[(chat_col, top_border_y)].bg,
                    expected_fg,
                    "CHAT bg must match auto mode color for {mode:?}"
                );
                assert_ne!(
                    buf[(chat_col, top_border_y)].fg,
                    expected_fg,
                    "CHAT text must contrast against bg for {mode:?}"
                );
            }

            // Every `·` separator in the top status bar (both intra- and inter-segment) uses auto_color.
            let dot_cols: Vec<u16> = (0..100u16)
                .filter(|&x| buf[(x, top_border_y)].symbol() == "·")
                .collect();
            assert_eq!(dot_cols.len(), 2, "expected 2 status dots in {row_text:?}");
            for x in dot_cols {
                assert_eq!(
                    buf[(x, top_border_y)].fg,
                    expected_fg,
                    "status dot at col {x} must match auto mode color for {mode:?}"
                );
            }

            // Metrics bar separator (`1.2k tok · $0.05`) also uses auto_color.
            let metrics_y = 23u16;
            let metrics_dot = (0..100u16)
                .find(|&x| buf[(x, metrics_y)].symbol() == "·")
                .expect("expected metrics separator dot");
            assert_eq!(
                buf[(metrics_dot, metrics_y)].fg,
                expected_fg,
                "metrics dot must match auto mode color for {mode:?}"
            );
        }

        // Inline mascot head is stripped regardless of position when mascot is shown.
        let head = mascot::head();
        assert_eq!(
            strip_inline_mascot_head(&format!("{head} claude"), "·"),
            "claude"
        );
        assert_eq!(
            strip_inline_mascot_head(&format!("CHAT · {head} claude"), "·"),
            "CHAT · claude"
        );
        assert_eq!(
            strip_inline_mascot_head(&format!("CHAT · {head}"), "·"),
            "CHAT"
        );
    }
}

use super::super::app::TuiApp;
use super::super::modal::{ScrollWindow, render_diff_window};
use super::input_bar::{
    collect_attached_preview, draw_attachments_bar, draw_completion_popup, draw_input_row,
    draw_pending_input_bar, draw_vi_command_bar,
};
use super::mascot_view::draw_mascot_speech_bubble;
use super::overlay::draw_plan_overlay;
use super::status::draw_metrics_bar;
use super::tabs::{draw_main_panes, draw_prompt_banner, draw_tab_bar, mascot_width};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Modifier;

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
            ScrollWindow {
                title: &diff.title,
                lines: &diff.lines,
                scroll: &mut diff.scroll,
                footer,
            },
            &palette,
            color,
        );
        diff.last_page_h = page_h;
    }
}

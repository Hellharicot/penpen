use super::super::app::TuiApp;
use super::super::event::{ChatTabId, CircuitId};
use super::super::style::to_ratatui_style;
use super::pane::draw_circuit_pane;
use super::sidebar::draw_progress_sidebar;
use super::wrap::truncate_cells;
use crate::base::icons::{AVAILABLE, CURRENT, WORKING};
use crate::base::style::{Color, Role, Style};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::Paragraph;

pub(super) fn mascot_width(total_width: u16) -> u16 {
    if !mascot::is_shown() || total_width < 35 {
        0
    } else if total_width >= 66 {
        21
    } else {
        14
    }
}

fn compute_chat_tab_window(
    pills: &[(ChatTabId, String, RatStyle, usize)],
    active_idx: usize,
    tabs_budget: usize,
) -> (usize, usize) {
    let mut start = active_idx;
    let mut end = (active_idx + 1).min(pills.len());
    let cand_width = |s: usize, e: usize| -> usize {
        let tabs_w: usize = pills[s..e].iter().map(|p| p.3).sum();
        let seps = e.saturating_sub(s).saturating_sub(1);
        let ovf = (if s > 0 { 2 } else { 0 }) + (if e < pills.len() { 2 } else { 0 });
        tabs_w + seps + ovf
    };
    loop {
        let mut grew = false;
        if end < pills.len() && cand_width(start, end + 1) <= tabs_budget {
            end += 1;
            grew = true;
        }
        if start > 0 && cand_width(start - 1, end) <= tabs_budget {
            start -= 1;
            grew = true;
        }
        if !grew {
            break;
        }
    }
    (start, end)
}

fn right_toggle_labels(app: &TuiApp) -> (&'static str, &'static str, &'static str) {
    let think = if app.show_thinking {
        " [Reason:ON Alt+R] "
    } else {
        " [Reason:OFF Alt+R] "
    };
    let tools = if app.fold_tools {
        " [Tools:OFF Alt+T] "
    } else {
        " [Tools:ON Alt+T] "
    };
    let mouse = if app.mouse_enabled {
        " [Mouse:ON] "
    } else {
        " [Mouse:OFF] "
    };
    (think, tools, mouse)
}

fn build_chat_tab_pills(
    app: &TuiApp,
    active_tab: RatStyle,
    warn: RatStyle,
    dim: RatStyle,
) -> Vec<(ChatTabId, String, RatStyle, usize)> {
    app.chat_tabs
        .iter()
        .enumerate()
        .map(|(idx, tab)| {
            let circuit = CircuitId::Chat(tab.id);
            let base = format!("[{}] {}", idx + 1, truncate_cells(&tab.title, 16));
            let label = tab_label(app, circuit, &base);
            let w = label.chars().count();
            let style = if tab.id == app.active_chat_tab {
                active_tab
            } else if app.queued_prompt_count(circuit) > 0 {
                warn
            } else {
                dim
            };
            (tab.id, label, style, w)
        })
        .collect()
}

fn draw_chat_tab_bar(
    frame: &mut Frame,
    app: &mut TuiApp,
    area: Rect,
    accent: RatStyle,
    warn: RatStyle,
    dim: RatStyle,
    active_tab: RatStyle,
) {
    let (think_label, tools_label, mouse_label) = right_toggle_labels(app);
    let (t_w, z_w, m_w) = (
        think_label.chars().count() as u16,
        tools_label.chars().count() as u16,
        mouse_label.chars().count() as u16,
    );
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
    let pills = build_chat_tab_pills(app, active_tab, warn, dim);
    let new_btn = "[+]";
    let new_btn_w = new_btn.chars().count();
    let active_idx = app
        .chat_tabs
        .iter()
        .position(|t| t.id == app.active_chat_tab)
        .unwrap_or(0);
    let (start, end) =
        compute_chat_tab_window(&pills, active_idx, left_avail.saturating_sub(new_btn_w + 1));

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
        app.regions.chat_tabs.push((
            *id,
            Rect::new(
                area.x.saturating_add(used_left as u16),
                area.y,
                shown_w as u16,
                1,
            ),
        ));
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
        app.regions.btn_new_tab = Rect::new(
            area.x.saturating_add(used_left as u16),
            area.y,
            new_btn_w as u16,
            1,
        );
        spans.push(RatSpan::styled(new_btn, dim));
        used_left += new_btn_w;
    }
    spans.push(RatSpan::raw(
        " ".repeat(left_avail.saturating_sub(used_left)),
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

pub(super) fn draw_tab_bar(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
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

    if !app.status.is_dev {
        draw_chat_tab_bar(frame, app, area, accent, warn, dim, active_tab);
        return;
    }

    let (think_label, tools_label, mouse_label) = right_toggle_labels(app);
    let t_w = think_label.chars().count() as u16;
    let z_w = tools_label.chars().count() as u16;
    let m_w = mouse_label.chars().count() as u16;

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

pub(super) fn draw_prompt_banner(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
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

pub(super) fn draw_main_panes(frame: &mut Frame, app: &mut TuiApp, area: Rect, input_box_w: u16) {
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

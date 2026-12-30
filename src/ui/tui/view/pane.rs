use super::super::app::TuiApp;
use super::super::buffer::{CircuitBuffer, CopyLine, format_elapsed};
use super::super::event::CircuitId;
use super::super::style::to_ratatui_style;
use crate::base::style::{Palette, Role, Style};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style as RatStyle;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};

use std::time::Instant;

fn build_pane_extra_lines(
    buf: &CircuitBuffer,
    circuit: CircuitId,
    base_total: usize,
    border_style: RatStyle,
    dim: RatStyle,
    palette: &Palette,
    color: bool,
) -> (Vec<RatLine<'static>>, Vec<CopyLine>) {
    let mut extra_lines: Vec<RatLine<'static>> = Vec::new();
    let mut extra_copy_lines: Vec<CopyLine> = Vec::new();
    if base_total == 0 {
        let idle_msg = match circuit {
            CircuitId::Plan => Some(
                "Plan circuit is idle. In CODE mode, once specs are locked, audit and planning stream here.",
            ),
            CircuitId::Build => Some(
                "Build circuit is idle. In CODE mode, once a plan is approved, build execution streams here.",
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
        format_active_tools(&buf.active_tools())
    };
    if let Some((msg, since)) = live_activity {
        let elapsed = since.elapsed();
        let elapsed_ms = elapsed.as_millis() as usize;
        let dots = ".".repeat((elapsed_ms / 420) % 3 + 1);
        let timer = format_elapsed(elapsed);
        let timer_style = if elapsed.as_secs() >= 30 {
            to_ratatui_style(Style::role(Role::Warning), palette, color)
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
    (extra_lines, extra_copy_lines)
}

pub(super) fn draw_circuit_pane(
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
    let (extra_lines, extra_copy_lines) =
        build_pane_extra_lines(buf, circuit, base_total, border_style, dim, &palette, color);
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

/// Formats active tool calls for the live spinner line.
/// A single active tool keeps `Running <name>`; concurrent calls are grouped with counts
/// and use the earliest start time so the elapsed timer tracks the longest-running call.
pub(crate) fn format_active_tools(active: &[(&str, Instant)]) -> Option<(String, Instant)> {
    match active {
        [] => None,
        [(name, since)] => Some((format!("Running {name}"), *since)),
        _ => {
            let mut earliest = active[0].1;
            let mut counts: Vec<(&str, usize)> = Vec::new();
            for &(name, since) in active {
                if since < earliest {
                    earliest = since;
                }
                if let Some((_, count)) = counts.iter_mut().find(|(n, _)| *n == name) {
                    *count += 1;
                } else {
                    counts.push((name, 1));
                }
            }
            let summary = counts
                .into_iter()
                .map(|(name, count)| {
                    if count > 1 {
                        format!("{name} ×{count}")
                    } else {
                        name.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            Some((format!("{} running: {summary}", active.len()), earliest))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format_active_tools;
    use std::time::{Duration, Instant};

    #[test]
    fn format_active_tools_groups_parallel_runs_and_uses_earliest_start() {
        let base = Instant::now();
        let later = base + Duration::from_secs(5);
        assert!(format_active_tools(&[]).is_none());
        assert_eq!(
            format_active_tools(&[("run_read", later)]),
            Some(("Running run_read".to_string(), later))
        );
        assert_eq!(
            format_active_tools(&[
                ("ask_pensearch", later),
                ("ask_pensearch", base),
                ("ask_pensearch", later),
            ]),
            Some(("3 running: ask_pensearch ×3".to_string(), base))
        );
        assert_eq!(
            format_active_tools(&[
                ("run_read", later),
                ("ask_pensearch", base),
                ("run_read", later),
            ]),
            Some(("3 running: run_read ×2, ask_pensearch".to_string(), base))
        );
    }
}

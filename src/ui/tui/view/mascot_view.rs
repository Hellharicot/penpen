use super::super::app::{MascotPose, TuiApp};
use super::super::style::to_ratatui_style;
use crate::base::style::{Role, Style};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{Clear, Paragraph};

use std::time::Instant;

/// Only tint PenPen red when knocked out by an error; every other pose stays normal color.
pub(super) fn mascot_body_role(pose: MascotPose, mood: mascot::Eye) -> Role {
    match pose {
        MascotPose::Still(_) if mood == mascot::Eye::KnockedOut => Role::Error,
        _ => Role::Text,
    }
}

pub(super) fn draw_mascot(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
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
pub(super) fn draw_mascot_speech_bubble(
    frame: &mut Frame,
    app: &TuiApp,
    input_row: Rect,
    mascot_w: u16,
) {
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

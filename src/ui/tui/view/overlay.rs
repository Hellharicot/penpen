use super::super::app::TuiApp;
use super::super::style::to_ratatui_style;
use super::overlay_tasks::push_overlay_deliverables;
use super::sidebar::{PlanPalette, progress_header_line};
use super::wrap::{ItemHeader, push_wrapped_field, push_wrapped_item_header};
use crate::base::icons::{AVAILABLE, CURRENT, NEXT, OK, WORKING};
use crate::base::style::{Role, Style};
use crate::domain::harness::progress::{HarnessProgress, IncrementStage, ObjectiveStage};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};

/// Renders the full, untruncated, word-wrapped Plan & Backlog overlay window (opened via
/// `Alt+P` or clicking the synthetic Plan & Backlog sidebar).
fn push_overlay_stories(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    inner_w: usize,
    bar_w: usize,
    st: PlanPalette,
) {
    let (done, total) = progress.stories_counts();
    let ratio = if total == 0 {
        0.0
    } else {
        done as f32 / total as f32
    };
    let counter = if total == 0 {
        "empty".to_string()
    } else if progress.specs_locked {
        format!("{done}/{total} locked")
    } else {
        format!("{done}/{total} draft")
    };
    lines.push(progress_header_line(
        "STORIES",
        ratio,
        bar_w,
        counter,
        !progress.specs_locked && total > 0,
        st,
    ));
    if progress.stories.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            format!("  {AVAILABLE} No stories yet"),
            st.dim,
        )));
        return;
    }
    for story in &progress.stories {
        let (glyph, g_style) = match story.stage {
            ObjectiveStage::Done => (OK, st.ok),
            ObjectiveStage::InProgress => (WORKING, st.accent),
            ObjectiveStage::Planned => (NEXT, st.text),
            ObjectiveStage::Draft => (AVAILABLE, st.dim),
        };
        let title = if story.title.is_empty() {
            "(untitled story)"
        } else {
            story.title.as_str()
        };
        let title_style = if story.stage == ObjectiveStage::Done {
            st.dim
        } else {
            st.bold_text
        };
        push_wrapped_item_header(
            lines,
            inner_w,
            ItemHeader {
                glyph: (format!(" {glyph} "), g_style),
                id: (format!("{} — ", story.id), st.dim),
                body: (title, title_style),
                cont_indent: "   ",
            },
        );
        if !story.summary.trim().is_empty() {
            push_wrapped_field(lines, inner_w, "    ", "", &story.summary, st.dim, st.text);
        }
        let objectives = if story.objectives.is_empty() {
            "none yet".to_string()
        } else {
            story.objectives.join(", ")
        };
        push_wrapped_field(
            lines,
            inner_w,
            "    ",
            "Objectives: ",
            &objectives,
            st.dim,
            st.dim,
        );
    }
}

fn push_overlay_objectives(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    inner_w: usize,
    bar_w: usize,
    st: PlanPalette,
) {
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
        st,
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
        lines.push(RatLine::from(RatSpan::styled(note, st.dim)));
        return;
    }
    for obj in &progress.objectives {
        let (glyph, g_style) = match obj.stage {
            ObjectiveStage::Done => (OK, st.ok),
            ObjectiveStage::InProgress => (WORKING, st.accent),
            ObjectiveStage::Planned => (NEXT, st.text),
            ObjectiveStage::Draft => (AVAILABLE, st.dim),
        };
        let title = if obj.title.is_empty() {
            "(untitled objective)"
        } else {
            obj.title.as_str()
        };
        let title_style = if obj.stage == ObjectiveStage::Done {
            st.dim
        } else {
            st.bold_text
        };
        push_wrapped_item_header(
            lines,
            inner_w,
            ItemHeader {
                glyph: (format!(" {glyph} "), g_style),
                id: (format!("{} — ", obj.id), st.dim),
                body: (title, title_style),
                cont_indent: "   ",
            },
        );
        if !obj.given.trim().is_empty() {
            push_wrapped_field(
                lines, inner_w, "    ", "Given: ", &obj.given, st.dim, st.text,
            );
        }
        if !obj.when.trim().is_empty() {
            push_wrapped_field(lines, inner_w, "    ", "When: ", &obj.when, st.dim, st.text);
        }
        if !obj.then.trim().is_empty() {
            push_wrapped_field(lines, inner_w, "    ", "Then: ", &obj.then, st.dim, st.text);
        }
        if !obj.examples.is_empty() {
            lines.push(RatLine::from(RatSpan::styled("    Examples:", st.dim)));
            for ex in &obj.examples {
                push_wrapped_field(lines, inner_w, "      ", "• ", ex, st.dim, st.text);
            }
        }
        if !obj.covers.is_empty() {
            push_wrapped_field(
                lines,
                inner_w,
                "    ",
                "Covers: ",
                &obj.covers.join(", "),
                st.dim,
                st.dim,
            );
        }
    }
}

fn push_overlay_increments(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    plan_running: bool,
    inner_w: usize,
    bar_w: usize,
    st: PlanPalette,
) {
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
        plan_running,
        st,
    ));
    if progress.increments.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            format!("  {AVAILABLE} Lock specs with :plan to plan"),
            st.dim,
        )));
        return;
    }
    for inc in &progress.increments {
        let (glyph, g_style, state_str) = match inc.stage {
            IncrementStage::Planned => (OK, st.ok, "planned"),
            IncrementStage::Auditing => (WORKING, st.accent, "auditing…"),
            IncrementStage::Planning => (WORKING, st.accent, "planning…"),
            IncrementStage::Queued => (AVAILABLE, st.dim, "queued"),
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
            lines,
            inner_w,
            ItemHeader {
                glyph: (format!(" {glyph} "), g_style),
                id: (format!("Increment {} · ", inc.id), st.bold_text),
                body: (&summary, g_style),
                cont_indent: "   ",
            },
        );
        if !inc.added.is_empty() {
            push_wrapped_field(
                lines,
                inner_w,
                "    ",
                "Added: ",
                &inc.added.join(", "),
                st.dim,
                st.ok,
            );
        }
        if !inc.changed.is_empty() {
            push_wrapped_field(
                lines,
                inner_w,
                "    ",
                "Changed: ",
                &inc.changed.join(", "),
                st.dim,
                st.warn,
            );
        }
        if !inc.removed.is_empty() {
            push_wrapped_field(
                lines,
                inner_w,
                "    ",
                "Removed: ",
                &inc.removed.join(", "),
                st.dim,
                st.dim,
            );
        }
    }
}

pub(super) fn draw_plan_overlay(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let w = ((area.width as usize * 90) / 100)
        .clamp(40.min(area.width as usize), area.width as usize) as u16;
    let h = ((area.height as usize * 86) / 100)
        .clamp(12.min(area.height as usize), area.height as usize) as u16;
    let rect = Rect::new(
        area.x + area.width.saturating_sub(w) / 2,
        area.y + area.height.saturating_sub(h) / 2,
        w,
        h,
    );
    app.regions.plan_window = rect;
    frame.render_widget(Clear, rect);

    let border_style = to_ratatui_style(
        Style::role(Role::UiBorder),
        &app.status.palette,
        app.status.color,
    );
    let st = PlanPalette::from_palette(&app.status.palette, app.status.color);
    let inner_w = rect.width.saturating_sub(3).max(12) as usize;
    let default_progress = HarnessProgress::default();
    let progress = app.status.progress.as_ref().unwrap_or(&default_progress);
    let bar_w = inner_w.saturating_sub(24).clamp(6, 18);

    let mut lines: Vec<RatLine<'static>> = Vec::new();
    push_overlay_stories(&mut lines, progress, inner_w, bar_w, st);
    lines.push(RatLine::default());
    push_overlay_objectives(&mut lines, progress, inner_w, bar_w, st);
    lines.push(RatLine::default());
    push_overlay_increments(
        &mut lines,
        progress,
        app.status.plan_running,
        inner_w,
        bar_w,
        st,
    );
    lines.push(RatLine::default());
    push_overlay_deliverables(
        &mut lines,
        progress,
        app.status.build_running,
        inner_w,
        bar_w,
        st,
    );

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
        .title(RatSpan::styled(title, st.accent))
        .title_bottom(RatLine::from(RatSpan::styled(footer, st.dim)).centered())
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

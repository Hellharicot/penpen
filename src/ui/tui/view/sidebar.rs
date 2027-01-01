use super::super::app::TuiApp;
use super::super::style::to_ratatui_style;
use super::wrap::truncate_cells;
use crate::base::icons::{AVAILABLE, CURRENT, NEXT, OK, WARNING, WORKING};
use crate::base::style::{Role, Style};
use crate::domain::harness::progress::{
    DeliverableProgress, DeliverableStage, FinalReviewStage, HarnessProgress, IncrementStage,
    ObjectiveStage, TaskStage,
};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style as RatStyle;
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::{
    Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use unicode_width::UnicodeWidthStr;

/// Renders a synthetic Plan & Backlog sidebar listing all objectives, increments,
/// deliverables, and tasks by human-readable name and status (scrollable with mouse wheel).
#[derive(Clone, Copy)]
pub(super) struct PlanPalette {
    pub(super) accent: RatStyle,
    pub(super) bold_text: RatStyle,
    pub(super) ok: RatStyle,
    pub(super) warn: RatStyle,
    pub(super) dim: RatStyle,
    pub(super) text: RatStyle,
    pub(super) code: RatStyle,
}

impl PlanPalette {
    pub(super) fn from_palette(palette: &crate::base::style::Palette, color: bool) -> Self {
        Self {
            accent: to_ratatui_style(
                Style {
                    bold: true,
                    ..Style::role(Role::UiAccent)
                },
                palette,
                color,
            ),
            bold_text: to_ratatui_style(
                Style {
                    bold: true,
                    ..Style::role(Role::Text)
                },
                palette,
                color,
            ),
            ok: to_ratatui_style(Style::role(Role::Success), palette, color),
            warn: to_ratatui_style(Style::role(Role::Warning), palette, color),
            dim: to_ratatui_style(Style::role(Role::Dim), palette, color),
            text: to_ratatui_style(Style::role(Role::Text), palette, color),
            code: to_ratatui_style(Style::role(Role::InlineCode), palette, color),
        }
    }
}

pub(super) fn progress_header_line(
    title: &str,
    ratio: f32,
    bar_w: usize,
    counter: String,
    active: bool,
    st: PlanPalette,
) -> RatLine<'static> {
    let filled = ((ratio.clamp(0.0, 1.0) * bar_w as f32).round() as usize).min(bar_w);
    let empty = bar_w.saturating_sub(filled);
    let bar_style = if filled == bar_w && bar_w > 0 {
        st.ok
    } else if active {
        st.accent
    } else {
        st.ok
    };
    RatLine::from(vec![
        RatSpan::styled(title.to_string(), if active { st.accent } else { st.dim }),
        RatSpan::raw(" "),
        RatSpan::styled("█".repeat(filled), bar_style),
        RatSpan::styled("░".repeat(empty), st.dim),
        RatSpan::styled(format!(" {counter}"), st.dim),
    ])
}

pub(super) fn deliverable_badge(
    d: &DeliverableProgress,
    st: PlanPalette,
    verbose: bool,
) -> (char, RatStyle, String) {
    match d.stage {
        DeliverableStage::Merged => (OK, st.ok, "merged".to_string()),
        DeliverableStage::Reviewed => (OK, st.ok, "reviewed".to_string()),
        DeliverableStage::Done => (OK, st.ok, "done".to_string()),
        DeliverableStage::Reviewing => (WORKING, st.accent, "reviewing…".to_string()),
        DeliverableStage::Built => (WORKING, st.accent, "built".to_string()),
        DeliverableStage::Building => (
            WORKING,
            st.accent,
            if d.tasks_total > 0 {
                let word = if verbose { "building" } else { "build" };
                format!("{word} {}/{}", d.tasks_done, d.tasks_total)
            } else {
                "building…".to_string()
            },
        ),
        DeliverableStage::Drafting => (
            WORKING,
            st.dim,
            if d.tasks_total > 0 {
                format!("drafting ({})", d.tasks_total)
            } else {
                "drafting".to_string()
            },
        ),
        DeliverableStage::Stale => (WARNING, st.warn, "stale".to_string()),
        DeliverableStage::Superseded => (WARNING, st.warn, "superseded".to_string()),
        DeliverableStage::Planned => (
            AVAILABLE,
            st.dim,
            if d.tasks_total > 0 && verbose {
                format!("planned ({} tasks)", d.tasks_total)
            } else if d.tasks_total > 0 {
                format!("planned ({})", d.tasks_total)
            } else {
                "planned".to_string()
            },
        ),
    }
}

fn push_sidebar_stories(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    w: usize,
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
        format!("{done}/{total}")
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
            truncate_cells(&format!("  {AVAILABLE} No stories yet"), w),
            st.dim,
        )));
        return;
    }
    for story in &progress.stories {
        let (glyph, style) = match story.stage {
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
        let raw_suffix = if story.objectives.is_empty() {
            String::new()
        } else {
            format!(" ({})", story.objectives.len())
        };
        let id_prefix = format!(" {glyph} {} ", story.id);
        let suffix = if id_prefix.width() + raw_suffix.width() <= w {
            raw_suffix
        } else {
            String::new()
        };
        let title_w = w.saturating_sub(id_prefix.width() + suffix.width());
        let mut spans = vec![
            RatSpan::styled(format!(" {glyph} "), style),
            RatSpan::styled(format!("{} ", story.id), st.dim),
            RatSpan::styled(
                truncate_cells(title, title_w),
                if story.stage == ObjectiveStage::Done {
                    st.dim
                } else {
                    st.text
                },
            ),
        ];
        if !suffix.is_empty() {
            spans.push(RatSpan::styled(suffix, st.dim));
        }
        lines.push(RatLine::from(spans));
    }
}

fn push_sidebar_objectives(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    w: usize,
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
        lines.push(RatLine::from(RatSpan::styled(
            truncate_cells(&note, w),
            st.dim,
        )));
        return;
    }
    for obj in &progress.objectives {
        let (glyph, style) = match obj.stage {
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
        let id_prefix = format!(" {glyph} {} ", obj.id);
        let title_w = w.saturating_sub(id_prefix.width());
        lines.push(RatLine::from(vec![
            RatSpan::styled(format!(" {glyph} "), style),
            RatSpan::styled(format!("{} ", obj.id), st.dim),
            RatSpan::styled(
                truncate_cells(title, title_w),
                if obj.stage == ObjectiveStage::Done {
                    st.dim
                } else {
                    st.text
                },
            ),
        ]));
    }
}

fn push_sidebar_increments(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    plan_running: bool,
    w: usize,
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
        "PLAN ",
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
            truncate_cells(&format!("  {AVAILABLE} Lock specs with :plan to plan"), w),
            st.dim,
        )));
        return;
    }
    for inc in &progress.increments {
        let (glyph, style, state_str) = match inc.stage {
            IncrementStage::Planned => (OK, st.ok, "planned"),
            IncrementStage::Auditing => (WORKING, st.accent, "auditing…"),
            IncrementStage::Planning => (WORKING, st.accent, "planning…"),
            IncrementStage::Queued => (AVAILABLE, st.dim, "queued"),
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
            RatSpan::styled(head, st.text),
            RatSpan::styled(truncate_cells(&suffix, suffix_w), style),
        ]));
    }
}

fn push_sidebar_deliverables(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    build_running: bool,
    w: usize,
    bar_w: usize,
    st: PlanPalette,
) {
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
        build_running,
        st,
    ));
    if progress.deliverables.is_empty() {
        lines.push(RatLine::from(RatSpan::styled(
            format!("  {AVAILABLE} Waiting for plan"),
            st.dim,
        )));
        return;
    }
    for d in &progress.deliverables {
        let (glyph, style, label) = deliverable_badge(d, st, false);
        lines.push(RatLine::from(vec![
            RatSpan::styled(format!(" {glyph} "), style),
            RatSpan::styled(format!("{:<4} ", d.id), st.text),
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
                if d.stage.is_done() { st.dim } else { st.text },
            )));
        }
        for t in &d.tasks {
            let (t_glyph, t_style) = match t.stage {
                TaskStage::Done => (OK, st.ok),
                TaskStage::Superseded => (WARNING, st.warn),
                TaskStage::InProgress => (WORKING, st.accent),
                TaskStage::Pending => (AVAILABLE, st.dim),
            };
            let t_prefix = format!("   {t_glyph} {} ", t.id);
            let t_w = w.saturating_sub(t_prefix.width());
            lines.push(RatLine::from(vec![
                RatSpan::styled(format!("   {t_glyph} "), t_style),
                RatSpan::styled(format!("{} ", t.id), st.dim),
                RatSpan::styled(
                    truncate_cells(&t.title, t_w),
                    if matches!(t.stage, TaskStage::Done | TaskStage::Superseded) {
                        st.dim
                    } else {
                        st.text
                    },
                ),
            ]));
        }
    }
    let (fr_glyph, fr_style, fr_label) = match progress.final_review {
        FinalReviewStage::Approved => (OK, st.ok, "Final review: approved"),
        FinalReviewStage::ChangesRequested => (WARNING, st.warn, "Final review: fixes needed"),
        FinalReviewStage::Running => (WORKING, st.accent, "Final review: running…"),
        FinalReviewStage::Pending => (AVAILABLE, st.dim, "Final review: pending"),
    };
    lines.push(RatLine::from(vec![
        RatSpan::styled(format!(" {fr_glyph} "), fr_style),
        RatSpan::styled(truncate_cells(fr_label, w.saturating_sub(3)), fr_style),
    ]));
}

pub(super) fn draw_progress_sidebar(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    app.regions.sidebar = area;
    let st = PlanPalette::from_palette(&app.status.palette, app.status.color);
    let full_hint = if area.width >= 26 {
        " Alt+P / click: full "
    } else {
        " Alt+P: full "
    };
    let block = Block::default()
        .title(RatSpan::styled(" Plan & Backlog ", st.accent))
        .title_bottom(RatLine::from(RatSpan::styled(full_hint, st.dim)).right_aligned())
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(st.dim);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 10 || inner.height < 4 {
        return;
    }
    let w = inner.width.saturating_sub(1) as usize;
    let default_progress = HarnessProgress::default();
    let progress = app.status.progress.as_ref().unwrap_or(&default_progress);
    let bar_w = w.saturating_sub(18).clamp(4, 10);
    let mut lines: Vec<RatLine<'static>> = Vec::new();
    push_sidebar_stories(&mut lines, progress, w, bar_w, st);
    lines.push(RatLine::default());
    push_sidebar_objectives(&mut lines, progress, w, bar_w, st);
    lines.push(RatLine::default());
    push_sidebar_increments(&mut lines, progress, app.status.plan_running, w, bar_w, st);
    lines.push(RatLine::default());
    push_sidebar_deliverables(&mut lines, progress, app.status.build_running, w, bar_w, st);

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

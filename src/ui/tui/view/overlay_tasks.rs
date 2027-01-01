use super::sidebar::{PlanPalette, deliverable_badge, progress_header_line};
use super::wrap::{ItemHeader, push_wrapped_field, push_wrapped_item_header};
use crate::base::icons::{AVAILABLE, OK, WARNING, WORKING};
use crate::domain::harness::progress::{
    DeliverableProgress, FinalReviewStage, HarnessProgress, TaskProgress, TaskStage,
};

use ratatui::text::{Line as RatLine, Span as RatSpan};

fn push_overlay_task(
    lines: &mut Vec<RatLine<'static>>,
    t: &TaskProgress,
    inner_w: usize,
    st: PlanPalette,
) {
    let (t_glyph, t_style) = match t.stage {
        TaskStage::Done => (OK, st.ok),
        TaskStage::Superseded => (WARNING, st.warn),
        TaskStage::InProgress => (WORKING, st.accent),
        TaskStage::Pending => (AVAILABLE, st.dim),
    };
    let t_title_style = if matches!(t.stage, TaskStage::Done | TaskStage::Superseded) {
        st.dim
    } else {
        st.text
    };
    push_wrapped_item_header(
        lines,
        inner_w,
        ItemHeader {
            glyph: (format!("    {t_glyph} "), t_style),
            id: (format!("{} — ", t.id), st.dim),
            body: (&t.title, t_title_style),
            cont_indent: "      ",
        },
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
            lines,
            inner_w,
            "        ",
            "",
            &t_meta.join(" · "),
            st.dim,
            st.dim,
        );
    }
    if !t.description.trim().is_empty() {
        push_wrapped_field(
            lines,
            inner_w,
            "        ",
            "",
            &t.description,
            st.dim,
            st.text,
        );
    }
    if !t.oracle.trim().is_empty() {
        push_wrapped_field(
            lines,
            inner_w,
            "        ",
            "Oracle: ",
            t.oracle.trim(),
            st.dim,
            st.code,
        );
    }
    if !t.notes.trim().is_empty() {
        push_wrapped_field(
            lines, inner_w, "        ", "Notes: ", &t.notes, st.dim, st.dim,
        );
    }
}

fn deliverable_meta_parts(d: &DeliverableProgress) -> Vec<String> {
    let mut meta_parts: Vec<String> = Vec::new();
    if !d.story.is_empty() {
        meta_parts.push(format!("Story: {}", d.story));
    }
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
    meta_parts
}

pub(super) fn push_overlay_deliverables(
    lines: &mut Vec<RatLine<'static>>,
    progress: &HarnessProgress,
    build_running: bool,
    inner_w: usize,
    bar_w: usize,
    st: PlanPalette,
) {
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
    for (idx, d) in progress.deliverables.iter().enumerate() {
        if idx > 0 {
            lines.push(RatLine::default());
        }
        let (glyph, g_style, stage_label) = deliverable_badge(d, st, true);
        let title_body = if d.title.is_empty() {
            format!("[{stage_label}]")
        } else {
            format!("{}  [{stage_label}]", d.title)
        };
        let title_style = if d.stage.is_done() {
            st.dim
        } else {
            st.bold_text
        };
        push_wrapped_item_header(
            lines,
            inner_w,
            ItemHeader {
                glyph: (format!(" {glyph} "), g_style),
                id: (format!("{} — ", d.id), g_style),
                body: (&title_body, title_style),
                cont_indent: "   ",
            },
        );
        let meta_parts = deliverable_meta_parts(d);
        if !meta_parts.is_empty() {
            push_wrapped_field(
                lines,
                inner_w,
                "    ",
                "",
                &meta_parts.join(" · "),
                st.dim,
                st.dim,
            );
        }
        if !d.description.trim().is_empty() {
            push_wrapped_field(lines, inner_w, "    ", "", &d.description, st.dim, st.text);
        }
        if !d.acceptance.trim().is_empty() {
            push_wrapped_field(
                lines,
                inner_w,
                "    ",
                "Acceptance: ",
                d.acceptance.trim(),
                st.dim,
                st.code,
            );
        }
        for t in &d.tasks {
            push_overlay_task(lines, t, inner_w, st);
        }
    }
    lines.push(RatLine::default());
    let (fr_glyph, fr_style, fr_label) = match progress.final_review {
        FinalReviewStage::Approved => (OK, st.ok, "Final review: approved"),
        FinalReviewStage::ChangesRequested => (WARNING, st.warn, "Final review: fixes needed"),
        FinalReviewStage::Running => (WORKING, st.accent, "Final review: running…"),
        FinalReviewStage::Pending => (AVAILABLE, st.dim, "Final review: pending"),
    };
    lines.push(RatLine::from(vec![
        RatSpan::styled(format!(" {fr_glyph} "), fr_style),
        RatSpan::styled(fr_label, fr_style),
    ]));
}

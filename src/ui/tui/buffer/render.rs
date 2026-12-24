use super::super::style::{to_ratatui_lines, to_ratatui_style};
use super::blocks::wrap_line_rendered;
use super::circuit::{BufferRenderKey, CircuitBuffer, live_entry_timer_label};
use super::entries::{
    render_compressed_summary_entry, render_history_divider_entry, render_reply_entry,
    render_tool_call_entry,
};
use super::messages::{render_message, render_user_block, with_compressed_gutter};
use super::types::{CopyLine, Entry, EntryRenderCtx, RenderedLine};
use crate::base::style::{Palette, Role, Style};
use crate::ui::render::WrapJoin;

use ratatui::text::{Line as RatLine, Span as RatSpan};

impl CircuitBuffer {
    /// Renders all entries into pre-wrapped visual lines of at most `width` cells.
    /// User prompts are rendered as right-aligned chat blocks of `user_block_width` cells.
    #[cfg(test)]
    pub fn render_lines(
        &mut self,
        width: u16,
        user_block_width: u16,
        palette: &Palette,
        color: bool,
        show_thinking: bool,
    ) -> Vec<RatLine<'static>> {
        self.ensure_rendered(width, user_block_width, palette, color, show_thinking);
        self.render_cache.lines.clone()
    }

    /// Returns the number of cached visual lines for `self.entries` (without transient extras).
    pub fn rendered_line_count(&self) -> usize {
        self.render_cache.lines.len()
    }

    /// Replaces any transient trailing copy lines (e.g. idle notice or live spinner) without
    /// rebuilding the cached history copy lines.
    pub fn set_extra_copy_lines(&mut self, extras: &[CopyLine]) {
        self.last_copy_lines
            .truncate(self.render_cache.base_copy_len);
        self.last_copy_lines.extend_from_slice(extras);
    }

    /// Clones only the viewport slice `[scroll_top, scroll_top + height)` from the cached buffer
    /// lines followed by any transient trailing lines (e.g. idle notice or live spinner).
    pub fn rendered_slice_with_extras(
        &self,
        scroll_top: usize,
        height: usize,
        extras: &[RatLine<'static>],
    ) -> Vec<RatLine<'static>> {
        let end = scroll_top.saturating_add(height);
        let base_len = self.render_cache.lines.len();
        let mut visible = Vec::with_capacity(height.min(base_len.saturating_add(extras.len())));
        if scroll_top < base_len {
            let base_end = end.min(base_len);
            visible.extend_from_slice(&self.render_cache.lines[scroll_top..base_end]);
        }
        if end > base_len && !extras.is_empty() {
            let extra_start = scroll_top.saturating_sub(base_len);
            if extra_start < extras.len() {
                let extra_end = end.saturating_sub(base_len).min(extras.len());
                visible.extend_from_slice(&extras[extra_start..extra_end]);
            }
        }
        visible
    }

    /// Ensures the cached visual lines, `fold_anchors`, and base `last_copy_lines` are up to
    /// date for the given layout parameters. When nothing changed (or only the tail changed),
    fn resolve_dirty_start(&mut self, key_changed: bool) -> Option<usize> {
        let mut dirty_from = if key_changed {
            Some(0)
        } else {
            self.render_cache.dirty_from.take()
        };
        self.render_cache.dirty_from = None;
        let cached_len = self.render_cache.entry_offsets.len();
        if cached_len < self.entries.len() {
            dirty_from = Some(dirty_from.map_or(cached_len, |p| p.min(cached_len)));
        } else if cached_len > self.entries.len() {
            dirty_from = Some(dirty_from.map_or(self.entries.len(), |p| p.min(self.entries.len())));
        }
        if dirty_from != Some(0) {
            dirty_from = self.earliest_stale_live_timer(dirty_from);
        }
        dirty_from
    }

    fn earliest_stale_live_timer(&self, mut dirty_from: Option<usize>) -> Option<usize> {
        for &(idx, ref prev_label) in &self.render_cache.live_timers {
            if dirty_from.is_some_and(|d| idx >= d) {
                continue;
            }
            let cur_label = live_entry_timer_label(self.entries.get(idx));
            if cur_label.as_deref() != Some(prev_label.as_str()) {
                dirty_from = Some(dirty_from.map_or(idx, |p| p.min(idx)));
            }
        }
        dirty_from
    }

    fn truncate_render_cache(&mut self, start: usize) {
        if start == 0 {
            self.render_cache.lines.clear();
            self.last_copy_lines.clear();
            self.render_cache.entry_offsets.clear();
            self.fold_anchors.clear();
            self.render_cache.live_timers.clear();
        } else if start < self.render_cache.entry_offsets.len() {
            let cut_line = self.render_cache.entry_offsets[start];
            self.render_cache.lines.truncate(cut_line);
            self.last_copy_lines.truncate(cut_line);
            self.render_cache.entry_offsets.truncate(start);
            while self
                .fold_anchors
                .last()
                .is_some_and(|&(_, idx)| idx >= start)
            {
                self.fold_anchors.pop();
            }
            self.render_cache
                .live_timers
                .retain(|&(idx, _)| idx < start);
        } else {
            // Appending after the last cached entry: drop any transient trailing copy lines.
            self.last_copy_lines
                .truncate(self.render_cache.base_copy_len);
        }
    }

    fn render_user_entry(
        text: &str,
        compressed: bool,
        has_prior_lines: bool,
        ctx: &EntryRenderCtx<'_>,
        out: &mut Vec<RenderedLine>,
    ) {
        if has_prior_lines {
            out.push(RenderedLine::blank());
        }
        if compressed {
            let inner_w = ctx.max_w.saturating_sub(2).max(10);
            let c_user_w = ctx.user_w.min(inner_w);
            let lines = render_user_block(text, inner_w, c_user_w, ctx.palette, ctx.color);
            out.extend(with_compressed_gutter(lines, ctx.palette, ctx.color));
        } else {
            out.extend(render_user_block(
                text,
                ctx.max_w,
                ctx.user_w,
                ctx.palette,
                ctx.color,
            ));
        }
        out.push(RenderedLine::blank());
    }

    fn render_single_entry(
        entry: &mut Entry,
        has_prior_lines: bool,
        ctx: &EntryRenderCtx<'_>,
        out: &mut Vec<RenderedLine>,
    ) -> Option<usize> {
        let mut anchor_offset = None;
        match entry {
            Entry::User { text, compressed } => {
                Self::render_user_entry(text, *compressed, has_prior_lines, ctx, out);
            }
            Entry::Command(text) => {
                let prefix_style =
                    to_ratatui_style(Style::role(Role::UiAccent), ctx.palette, ctx.color);
                let cmd_style = to_ratatui_style(Style::role(Role::Dim), ctx.palette, ctx.color);
                let line = RatLine::from(vec![
                    RatSpan::styled("› ", prefix_style),
                    RatSpan::styled(text.clone(), cmd_style),
                ]);
                out.extend(wrap_line_rendered(line, ctx.max_w, 2, WrapJoin::Newline));
            }
            Entry::Reply { .. } => {
                let (anchor, lines) = render_reply_entry(entry, ctx);
                if anchor {
                    anchor_offset = Some(out.len());
                }
                out.extend(lines);
            }
            Entry::ToolCall { .. } => {
                let (anchor, lines) = render_tool_call_entry(entry, ctx);
                if anchor {
                    anchor_offset = Some(out.len());
                }
                out.extend(lines);
            }
            Entry::CompressedSummary { summary, folded } => {
                if has_prior_lines {
                    out.push(RenderedLine::blank());
                }
                anchor_offset = Some(out.len());
                render_compressed_summary_entry(summary, *folded, ctx, out);
            }
            Entry::HistoryDivider { label, compressed } => {
                if has_prior_lines {
                    out.push(RenderedLine::blank());
                }
                out.push(render_history_divider_entry(label, *compressed, ctx));
                out.push(RenderedLine::blank());
            }
            Entry::Styled(lines) => {
                for line in to_ratatui_lines(lines, ctx.palette, ctx.color) {
                    out.extend(wrap_line_rendered(line, ctx.max_w, 0, WrapJoin::Newline));
                }
            }
            Entry::Message(msg) => {
                out.extend(render_message(msg, ctx.max_w, ctx.palette, ctx.color));
            }
            Entry::Step(text) => {
                let badge = to_ratatui_style(Style::role(Role::UiAccent), ctx.palette, ctx.color);
                let body = to_ratatui_style(Style::role(Role::Dim), ctx.palette, ctx.color);
                let line = RatLine::from(vec![
                    RatSpan::styled("  build │ ", badge),
                    RatSpan::styled(text.clone(), body),
                ]);
                out.extend(wrap_line_rendered(line, ctx.max_w, 10, WrapJoin::Newline));
            }
            Entry::Error(text) => {
                let err_style = to_ratatui_style(Style::role(Role::Error), ctx.palette, ctx.color);
                for raw in text.split('\n') {
                    out.extend(wrap_line_rendered(
                        RatLine::from(RatSpan::styled(raw.to_string(), err_style)),
                        ctx.max_w,
                        0,
                        WrapJoin::Newline,
                    ));
                }
            }
        }
        anchor_offset
    }

    /// Re-renders entries starting from the first dirty entry (or from 0 when layout/theme changed).
    /// earlier entries are reused without re-rendering or cloning.
    pub fn ensure_rendered(
        &mut self,
        width: u16,
        user_block_width: u16,
        palette: &Palette,
        color: bool,
        show_thinking: bool,
    ) {
        let resolved_code_bg = palette.color(Role::CodeBg);
        let key = BufferRenderKey {
            width,
            user_block_width,
            palette: palette.clone(),
            resolved_code_bg,
            color,
            show_thinking,
        };
        let key_changed = self.render_cache.key.as_ref() != Some(&key);
        let Some(raw_start) = self.resolve_dirty_start(key_changed) else {
            // Cache hit: drop any transient trailing copy lines left from a previous frame.
            self.last_copy_lines
                .truncate(self.render_cache.base_copy_len);
            return;
        };
        let start = if key_changed {
            0
        } else {
            raw_start
                .min(self.render_cache.entry_offsets.len())
                .min(self.entries.len())
        };
        self.truncate_render_cache(start);
        self.render_cache.key = Some(key);
        let max_w = width.max(10) as usize;
        let user_w = (user_block_width as usize).min(max_w).max(6.min(max_w));
        let ctx = EntryRenderCtx {
            max_w,
            user_w,
            palette,
            color,
            show_thinking,
            resolved_code_bg,
        };
        let mut out: Vec<RenderedLine> = Vec::new();
        let base_lines_len = self.render_cache.lines.len();
        for (offset, entry) in self.entries[start..].iter_mut().enumerate() {
            let entry_idx = start + offset;
            let entry_line_start = base_lines_len + out.len();
            self.render_cache.entry_offsets.push(entry_line_start);
            if let Some(label) = live_entry_timer_label(Some(entry)) {
                self.render_cache.live_timers.push((entry_idx, label));
            }
            if let Some(rel_anchor) =
                Self::render_single_entry(entry, entry_line_start > 0, &ctx, &mut out)
            {
                self.fold_anchors
                    .push((base_lines_len + rel_anchor, entry_idx));
            }
        }
        self.last_copy_lines
            .extend(out.iter().map(|r| r.copy.clone()));
        self.render_cache
            .lines
            .extend(out.into_iter().map(|r| r.rat));
        self.render_cache.base_copy_len = self.render_cache.lines.len();
    }
}

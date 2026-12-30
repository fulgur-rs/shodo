//! Greedy horizontal text. There is one selectable unit per cluster, no
//! hidden or transformed text, and at most one hanging space at a cut.
use super::*;
use crate::line::{
    align,
    fragments::{FragmentRecord, GlyphSource, RecordKind},
    metrics, reshape,
    spacing::GlyphSpacing,
};
use crate::output::Records;
use crate::paragraph::compact::MAX_BYTES;
use crate::style::LineHeight;
use crate::{BreakReason, BreakToken, Line, LineConstraint, LineResult, Paragraph};

impl CompactParagraph {
    pub(in crate::line) fn next_line(
        &self,
        paragraph: &Paragraph,
        cx: &mut LayoutContext,
        token: BreakToken,
        text_align: TextAlign,
        constraint: &LineConstraint<'_>,
    ) -> Option<LineResult> {
        cx.completed = None;
        cx.warnings.set_max(self.root.limits.max_warnings);
        let start = token.unit as usize;
        if token.para != paragraph.id() || start > self.clusters.len() {
            return Some(LineResult::InvalidToken);
        }
        if start == self.clusters.len() {
            return Some(LineResult::Done);
        }

        cx.begin_reshape_operation();
        let checkpoint = cx.warnings.checkpoint();
        let mut sat = Saturation::default();
        let constraint = crate::sanitize::constraint(*constraint, &mut cx.warnings, &mut sat);
        let result = self.layout(paragraph, cx, token, text_align, constraint, &mut sat);
        if let Some(result) = result
            && sat.is_clean()
        {
            return Some(result);
        }
        // Redo the rare budget/saturation case with the general warning
        // ordering. Nothing from the tentative line has escaped.
        cx.warnings.rollback_to(checkpoint);
        None
    }

    fn layout(
        &self,
        paragraph: &Paragraph,
        cx: &mut LayoutContext,
        token: BreakToken,
        text_align: TextAlign,
        constraint: LineConstraint<'_>,
        sat: &mut Saturation,
    ) -> Option<LineResult> {
        let available = crate::line::non_negative(
            constraint.available_inline_size,
            "available_inline_size",
            cx,
            sat,
        );
        let offset = LayoutUnit::from_f32_round(constraint.inline_start_offset, sat);
        let start = token.unit as usize;
        let mut overlays = Vec::new();
        let end = if start == 0
            && (self.visible_advance <= available || !self.has_breaks && !self.any_unsafe)
        {
            self.clusters.len()
        } else {
            let end = self.select(start, available, cx, sat)?;
            if self.any_unsafe {
                self.edges::<true>(start..end, cx, sat, &mut overlays)?;
            }
            end
        };

        let selected = start..end;
        let gaps = self.autospace != LayoutUnit::ZERO
            && (start..end - 1).any(|i| self.cluster(i).flags & AUTOSPACE != 0);
        let widths = self.widths(selected.clone(), gaps, &mut overlays, sat);
        let has_overlays = !overlays.is_empty();
        let (mut records, width) = self.records(selected.clone(), &widths, overlays, sat);
        let last = self.cluster(end - 1);
        let hanging = if last.flags & SPACE != 0 {
            widths.last().copied().unwrap_or(last.advance)
        } else {
            LayoutUnit::ZERO
        };
        let content = width.sub(hanging, sat);
        let remaining = available.sub(content, sat);
        // These lines are LTR with no indent or group alignment. Keep
        // overflow in the reported remainder, but never shift it back.
        let shift = align::shift_for(
            text_align,
            remaining.max(LayoutUnit::ZERO),
            false,
            false,
            LayoutUnit::ZERO,
            sat,
        );
        let origin = offset.add(shift, sat);
        if origin != LayoutUnit::ZERO {
            for record in records.iter_mut() {
                record.inline_start = origin.add(record.inline_start, sat);
            }
        }
        let reason = if end == self.clusters.len() {
            BreakReason::End
        } else {
            BreakReason::Regular
        };
        let mut line = Line::from_records(
            paragraph,
            token,
            end as u32,
            reason,
            records,
            self.byte(start)..self.byte(end),
            origin,
            constraint.block_offset,
            content,
            sat,
        );
        line.hanging_end = hanging;
        line.trailing_whitespace = hanging;
        line.remaining = remaining;
        if gaps {
            self.positions(&mut line, selected, &widths, sat);
        }
        if has_overlays {
            reshape::apply(&mut line, sat);
        }
        self.metrics(&mut line, sat);
        line.apply_block_start_leading(constraint.block_start_leading, sat);
        let needed_block_size = line.block_size();
        if constraint
            .max_block_size
            .is_some_and(|max| needed_block_size > max)
        {
            return Some(LineResult::BlockSizeExceeded { needed_block_size });
        }
        Some(LineResult::Line(line))
    }

    /// The gap belongs to the left cluster and disappears at a cut.
    fn gap(&self, i: usize) -> LayoutUnit {
        if self.cluster(i).flags & AUTOSPACE != 0 {
            self.autospace
        } else {
            LayoutUnit::ZERO
        }
    }

    /// Like scan::scan, verify the first fitting break and defer later
    /// opportunities until overflow. The paragraph fits in DEFERRED_MAX,
    /// so the pending cuts are simply the flags after the verified cut.
    fn select(
        &self,
        start: usize,
        available: LayoutUnit,
        cx: &mut LayoutContext,
        sat: &mut Saturation,
    ) -> Option<usize> {
        debug_assert!(self.clusters.len() <= crate::line::scan::DEFERRED_MAX);
        let mut last = None;
        let mut width = LayoutUnit::ZERO;
        for i in start..self.clusters.len() {
            let c = self.cluster(i);
            if i > start {
                width = width.add(self.gap(i - 1), sat);
            }
            width = width.add(c.advance, sat);
            let end = i + 1;
            let allowed = c.flags & ALLOWED != 0;
            let hangs = c.flags & SPACE != 0;
            if last.is_some() && allowed && (hangs || width <= available) {
                continue;
            }
            if !allowed && end != self.clusters.len() && (hangs || width <= available) {
                continue;
            }
            let delta = self.edge_delta(start..end, cx, sat)?;
            let extent = width.add(delta, sat);
            if !hangs && extent > available {
                let Some(verified) = last else {
                    // A word that cannot fit consumes up to the next allowed
                    // opportunity, even when this line overflows.
                    let cut = (i..self.clusters.len())
                        .position(|k| self.cluster(k).flags & ALLOWED != 0)
                        .map_or(self.clusters.len(), |at| end + at);
                    if end != cut && self.any_unsafe {
                        // The overflow cut is still a measured candidate.
                        // Charge it separately from materialization.
                        self.edge_delta(start..cut, cx, sat)?;
                    }
                    return Some(cut);
                };
                for cut in (verified + 1..end).rev() {
                    width = width
                        .sub(self.cluster(cut).advance, sat)
                        .sub(self.gap(cut - 1), sat);
                    let prev = self.cluster(cut - 1);
                    if prev.flags & ALLOWED == 0 {
                        continue;
                    }
                    let mut required = width.add(self.edge_delta(start..cut, cx, sat)?, sat);
                    if prev.flags & SPACE != 0 {
                        required = required.sub(prev.advance, sat);
                    }
                    if required <= available {
                        return Some(cut);
                    }
                }
                return Some(verified);
            }
            if allowed && (!hangs || extent.sub(c.advance, sat) <= available) {
                last = Some(end);
            }
        }
        Some(self.clusters.len())
    }

    /// Most selections are just slices of the original runs, including
    /// wrapped slices. Only a changed edge or a real gap needs per-cluster
    /// advances. Reconcile an owned cluster with all of its source bytes.
    fn widths(
        &self,
        range: Range<usize>,
        gaps: bool,
        overlays: &mut [EdgeOverlay],
        sat: &mut Saturation,
    ) -> Vec<LayoutUnit> {
        if !gaps && overlays.is_empty() {
            return Vec::new();
        }
        let mut widths: Vec<_> = range.clone().map(|i| self.cluster(i).advance).collect();
        for w in overlays {
            let first = usize::from(self.glyphs[w.glyphs.start as usize].ordinal);
            let end = usize::from(self.glyphs[w.glyphs.end as usize - 1].ordinal) + 1;
            let mut cursor = 0;
            let mut shift = LayoutUnit::ZERO;
            let mut extra = gaps.then(|| vec![LayoutUnit::ZERO; w.store.len()]);
            for i in first..end {
                let next = self.byte(i + 1);
                let mut advance = LayoutUnit::ZERO;
                while cursor < w.store.len() && w.store.cluster[cursor] < next {
                    w.store.pen[cursor] = w.store.pen[cursor].add(shift, sat);
                    advance = advance.add(w.store.advance[cursor], sat);
                    cursor += 1;
                }
                if let Some(extra) = &mut extra
                    && i + 1 < range.end
                    && cursor > 0
                {
                    let gap = self.gap(i);
                    extra[cursor - 1] = extra[cursor - 1].add(gap, sat);
                    shift = shift.add(gap, sat);
                }
                widths[i - range.start] = advance;
            }
            w.store.spacing = extra;
        }
        if gaps {
            for i in range.start..range.end - 1 {
                widths[i - range.start] = widths[i - range.start].add(self.gap(i), sat);
            }
        }
        widths
    }

    /// One record per intersected shaping run. Derive an unmodified
    /// slice's advance from its two pens, with no cluster walk.
    fn records(
        &self,
        range: Range<usize>,
        widths: &[LayoutUnit],
        pending: Vec<EdgeOverlay>,
        sat: &mut Saturation,
    ) -> (Records, LayoutUnit) {
        let first = self.cluster(range.start).run as usize;
        let last = self.cluster(range.end - 1).run as usize;
        let single = first == last && pending.is_empty();
        let mut records = Vec::with_capacity(if single { 0 } else { last - first + 1 });
        let mut total = LayoutUnit::ZERO;
        let mut start = range.start;
        for index in first..=last {
            let run = &self.runs[index];
            let end = if index == last {
                range.end
            } else {
                usize::from(self.glyphs[run.glyphs.end as usize].ordinal)
            };
            let glyphs = self.glyph_index(start)..self.glyph_index(end);
            let width = if widths.is_empty() {
                let a = self.glyphs[glyphs.start as usize];
                let b = self.glyphs[glyphs.end as usize - 1];
                b.pen.sub(a.pen, sat).add(b.advance, sat)
            } else {
                widths[start - range.start..end - range.start]
                    .iter()
                    .fold(LayoutUnit::ZERO, |p, &w| p.add(w, sat))
            };
            let record = FragmentRecord {
                kind: RecordKind::Glyphs {
                    source: GlyphSource::Shared,
                    run: index as u32,
                    glyphs,
                    text: self.byte(start)..self.byte(end),
                    item: 0,
                },
                inline_start: total,
                inline_size: width,
                level: 0,
            };
            if single {
                return (Records::Single(record), width);
            }
            records.push(record);
            total = total.add(width, sat);
            start = end;
        }
        (
            Records::List {
                records,
                tabs: Vec::new(),
                pending,
                visible_hyphen: None,
            },
            total,
        )
    }

    fn positions(
        &self,
        line: &mut Line,
        range: Range<usize>,
        widths: &[LayoutUnit],
        sat: &mut Saturation,
    ) {
        let first = self.glyph_index(range.start);
        let count = (self.glyph_index(range.end) - first) as usize;
        let mut points = Vec::with_capacity(count);
        let mut adjustments = vec![GlyphSpacing::default(); count];
        let mut origin = LayoutUnit::ZERO;
        for (i, width) in range.zip(widths.iter().copied()) {
            let start = self.glyph_index(i) as usize;
            let end = self.glyph_index(i + 1) as usize;
            let pen = self.glyphs[start].pen;
            for g in &self.glyphs[start..end] {
                points.push(origin.add(g.pen.sub(pen, sat), sat));
            }
            adjustments[points.len() - 1].extra = width.sub(self.cluster(i).advance, sat);
            origin = origin.add(width, sat);
        }
        line.positions = Some((first, points));
        line.glyph_spacing = Some((first, adjustments));
    }

    fn metrics(&self, line: &mut Line, sat: &mut Saturation) {
        let (mut above, mut below) = self.root.line_extents;
        let mut content = (LayoutUnit::MIN, LayoutUnit::MIN);
        for record in &line.fragments {
            let RecordKind::Glyphs { run, .. } = &record.kind else {
                unreachable!()
            };
            let run = &self.runs[*run as usize];
            let size = run.font_size;
            let m = run
                .instance
                .metrics
                .unwrap_or_else(|| self.root.fonts.metrics(run.font, size));
            if self.root.style.root.line_height == LineHeight::Normal {
                let (a, d) = metrics::extents(
                    &self.root.style.root,
                    m,
                    run.instance.vertical_metrics,
                    false,
                );
                above = above.max(a);
                below = below.max(d);
            }
            let em = if size == self.root.metrics.size {
                self.root.metrics.em_ascent
            } else {
                crate::line::font_metrics::em_ascent(&self.root.fonts, run.font, size)
                    .unwrap_or(self.root.metrics.em_ascent)
            };
            let (a, d) = metrics::trim_to_em((m.ascent, m.descent), size, em);
            content.0 = content.0.max(LayoutUnit::from_f32_round(a, sat));
            content.1 = content.1.max(LayoutUnit::from_f32_round(d, sat));
        }
        let height = (above + below).max(0.);
        if height > above + below {
            above = above.max(-below);
        }
        line.block_size = LayoutUnit::from_f32_ceil(height, sat);
        line.baseline = LayoutUnit::from_f32_round(above, sat);
        // Every fragment, including an edge replacement, owns at least
        // one cluster. All runs share the horizontal root baseline.
        const ZERO: [LayoutUnit; MAX_BYTES] = [LayoutUnit::ZERO; MAX_BYTES];
        line.block_shifts = std::borrow::Cow::Borrowed(&ZERO[..line.fragments.len()]);
        line.annotation_geometry.end = line.block_size;
        let edges = (
            line.baseline.sub(content.0, sat),
            line.baseline.add(content.1, sat),
        );
        let size = LayoutUnit::from_f32_round(self.root.metrics.size, sat);
        line.finish_annotations(Some(edges), [None, None], true, size, sat);
    }
}

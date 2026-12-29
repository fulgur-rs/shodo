//! Line assembly, metrics, and fragment access.

use std::fmt;
use std::ops::Range;

use super::GlyphRunSource;
use peniko::FontData;

use super::{
    AnchorFragment, AtomicFragment, BreakReason, FontId, Fragment, GlyphRunView, InlineBoxFragment,
    Line, LineMetrics, NodeId, RubyAnnotationView, TextCombination,
};
use crate::geometry::{BaselineKind, LayoutUnit, LogicalRect, Saturation};
use crate::line::Scan;
use crate::line::fragments::{self, GlyphSource, RecordKind};
use crate::paragraph::{AtomicSizes, BreakToken, FloatCursor, Paragraph};

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Line")
            .field("units", &self.units)
            .field("reason", &self.reason)
            .field("inline_size", &self.inline_size())
            .finish()
    }
}

#[derive(Default)]
pub(crate) struct OverflowBounds(Option<LogicalRect>);

impl OverflowBounds {
    pub(crate) fn rect(self) -> LogicalRect {
        self.0.unwrap_or_default()
    }

    fn include(&mut self, rect: LogicalRect) {
        if rect.inline_size <= 0.0 || rect.block_size <= 0.0 {
            return;
        }
        self.0 = Some(self.0.map_or(rect, |previous| {
            let left = previous.inline_start.min(rect.inline_start);
            let top = previous.block_start.min(rect.block_start);
            LogicalRect {
                inline_start: left,
                block_start: top,
                inline_size: (previous.inline_start + previous.inline_size)
                    .max(rect.inline_start + rect.inline_size)
                    - left,
                block_size: (previous.block_start + previous.block_size)
                    .max(rect.block_start + rect.block_size)
                    - top,
            }
        }));
    }

    pub(crate) fn include_ruby(&mut self, t: crate::RubyTransform, r: LogicalRect) {
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut top = f32::INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for i in [r.inline_start, r.inline_start + r.inline_size] {
            for b in [r.block_start, r.block_start + r.block_size] {
                let x = t.inline_inline * i + t.inline_block * b + t.inline_offset;
                let y = t.block_inline * i + t.block_block * b + t.block_offset;
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
        self.include(LogicalRect {
            inline_start: left,
            block_start: top,
            inline_size: right - left,
            block_size: bottom - top,
        });
    }
}

impl Line {
    /// Metadata of the forced break at the end of this line, or `None` when
    /// the ending unit is not a break, including the terminal empty line
    /// after a trailing break. Character-limited lines may also end in a
    /// break even though forced breaks do not control their line endings.
    ///
    /// The node lets callers resolve clear behavior without a wrapper inline
    /// box. For fragmentation, use the containing line's [`Self::block_size`],
    /// [`Self::block_offset`] and [`Self::break_token`]. The break does not add a
    /// painting fragment or a separate box rectangle. This query allocates
    /// nothing and retains the effective first-line style through the line.
    pub fn forced_break(&self) -> Option<super::ForcedBreak<'_>> {
        if self.data.compact().is_some() {
            return None;
        }
        let unit = self.units.end.checked_sub(1)?;
        if unit < self.units.start {
            return None;
        }
        let unit = &self.data.units[unit as usize];
        if !matches!(unit.kind, crate::analysis::units::UnitKind::ForcedBreak) {
            return None;
        }
        let item = &self.data.items[unit.item as usize];
        Some(super::ForcedBreak {
            node: item.node?,
            style: &self.data.styles[item.style as usize],
            text_range: unit.text.start as usize..unit.text.end as usize,
            has_own_style: item.own_break_style,
        })
    }

    /// Writing mode used by this line's logical coordinates and glyph transforms.
    pub fn writing_mode(&self) -> crate::geometry::WritingMode {
        self.data.style().writing_mode
    }

    /// One square per combined typographic character, including preserved
    /// tabs with no glyphs. Place emphasis once per square; the internal
    /// glyph clusters are excluded from independent emphasis placement.
    pub fn text_combinations(&self) -> impl ExactSizeIterator<Item = &TextCombination> {
        self.extras.combinations.iter()
    }

    pub(crate) fn combination_at(&self, offset: u32) -> Option<&TextCombination> {
        let index = self
            .extras
            .combinations
            .partition_point(|c| c.text_range.end <= offset as usize);
        self.extras
            .combinations
            .get(index)
            .filter(|c| c.text_range.start <= offset as usize)
    }
    pub(crate) fn ruby_caret_padding(&self, text: &Range<u32>) -> (f32, f32) {
        let begin = self
            .extras
            .ruby_caret_gaps
            .partition_point(|gap| gap.text.end <= text.start);
        let mut before = LayoutUnit::ZERO;
        let mut after = LayoutUnit::ZERO;
        for gap in self.extras.ruby_caret_gaps[begin..]
            .iter()
            .take_while(|gap| gap.text.start < text.end)
        {
            if text.start <= gap.text.start {
                before = before + gap.before;
            }
            if gap.text.end <= text.end {
                after = after + gap.after;
            }
        }
        (before.to_f32(), after.to_f32())
    }

    /// Effective inline direction for paint coordinate conversion. Vertical
    /// `text-orientation: upright` uses LTR without changing inherited style.
    pub fn used_direction(&self) -> crate::geometry::Direction {
        crate::analysis::bidi::used_root_direction(self.data.style(), &self.data.styles()[0])
    }
    pub fn metrics(&self) -> LineMetrics {
        let baseline = self.baseline.to_f32();
        let (a, d) = self.data.font_extents(self.units.start as usize);
        let over_sign = self.data.style().writing_mode.line_over_sign();
        LineMetrics {
            ascent: baseline,
            descent: self.block_size.to_f32() - baseline,
            baseline,
            text_over: baseline + over_sign * a,
            text_under: baseline - over_sign * d,
        }
    }
    /// Leading hanging punctuation advance included in [`Self::inline_size`].
    pub fn hang_start(&self) -> f32 {
        self.hanging_start.to_f32()
    }
    /// Trailing hanging advance excluded from [`Self::inline_size`], including
    /// eligible whitespace and punctuation. At paragraph ends and forced breaks,
    /// preserved whitespace that fits remains in the line width; only its
    /// overflowing part hangs. See [`Self::trailing_whitespace`] for the full
    /// trailing space/tab advance, including retained whitespace.
    pub fn hang_end(&self) -> f32 {
        self.hanging_end.to_f32()
    }
    /// Bounds of nominal glyph ink, emphasis em boxes and painted box geometry, relative to this
    /// line's top. Renderer-added stroke, antialiasing and decorations can
    /// extend these bounds; block_offset is applied by the caller.
    pub fn overflow_rect(&self) -> LogicalRect {
        let mut bounds = self.non_ruby_overflow();
        for a in self.ruby_annotations() {
            if a.visibility() == crate::RubyVisibility::Visible {
                bounds.include_ruby(a.transform(), a.line().overflow_rect());
            }
        }
        bounds.rect()
    }

    /// Accumulate the line's own ink first. A consumer walking the annotation
    /// tree can then contribute each child's local bounds as it returns.
    pub(crate) fn non_ruby_overflow(&self) -> OverflowBounds {
        #[cfg(all(test, feature = "accesskit"))]
        super::OVERFLOW_VISITS.with(|visits| visits.set(visits.get() + 1));
        use skrifa::{
            MetadataProvider,
            instance::{LocationRef, Size},
            raw::types::GlyphId,
        };
        let mut bounds = OverflowBounds::default();
        // Ruby annotations form a suffix, in ruby_annotations() order.
        for fragment in self.fragments() {
            match fragment {
                Fragment::RubyAnnotation(_) => break,
                Fragment::GlyphRun(run) => {
                    if let Some(mark) = run.emphasis_mark() {
                        let before = mark.line_over != self.writing_mode().line_over_is_block_end();
                        let block_start = if before {
                            run.baseline() - mark.offset - mark.font_size
                        } else {
                            run.baseline() + mark.offset
                        };
                        // Marks are caller-painted em boxes. Character centers
                        // divide a shared shaping cluster's advance evenly.
                        for ((glyphs, text), cluster) in run.cluster_parts().zip(run.clusters()) {
                            if run.orientation() == crate::GlyphOrientation::Combined {
                                if let Some(square) = self.combination_at(text.start)
                                    && square.text_range.start == text.start as usize
                                {
                                    bounds.include(LogicalRect {
                                        inline_start: square.square.inline_start
                                            + (square.square.inline_size - mark.font_size) / 2.0,
                                        block_start,
                                        inline_size: mark.font_size,
                                        block_size: mark.font_size,
                                    });
                                }
                                continue;
                            }
                            // A control-only cluster has no pen position or mark.
                            if glyphs.is_empty() {
                                continue;
                            }
                            let advance: f32 = glyphs.clone().map(|i| run.glyph(i).advance).sum();
                            let reversed = run.record.level % 2 != self.data.base_level() % 2;
                            let pen = run.logical_pen(glyphs.start).to_f32();
                            let cluster_start = run.inline_start()
                                + if reversed {
                                    run.inline_size() - pen - advance
                                } else {
                                    pen
                                };
                            for slot in run.emphasis_slots(&cluster) {
                                let step = advance / slot.count as f32;
                                let index = if reversed {
                                    slot.count - 1 - slot.index
                                } else {
                                    slot.index
                                };
                                bounds.include(LogicalRect {
                                    inline_start: cluster_start + step * (index as f32 + 0.5)
                                        - mark.font_size / 2.0,
                                    block_start,
                                    inline_size: mark.font_size,
                                    block_size: mark.font_size,
                                });
                            }
                        }
                    }
                    let data = run.font_data();
                    let font = data
                        .as_ref()
                        .and_then(|d| skrifa::FontRef::from_index(d.data.as_ref(), d.index).ok());
                    let metrics = font.as_ref().map(|f| {
                        f.glyph_metrics(
                            Size::new(run.font_size()),
                            LocationRef::new(run.normalized_coords()),
                        )
                    });
                    // A defensive missing-font fallback can query the catalog.
                    // Resolve it once before holding the outline cache guard.
                    let fallback_metrics = metrics.is_none().then(|| run.metrics());
                    run.data().fonts().with_outline_bounds(
                        run.font(),
                        run.font_size(),
                        run.normalized_coords(),
                        |cache| {
                            for (index, glyph) in run.glyphs().enumerate() {
                                if let Some(b) = metrics.as_ref().and_then(|m| {
                                    cache.get_or_compute(glyph.id, || {
                                        #[cfg(test)]
                                        super::outline_tests::record_bounds();
                                        m.bounds(GlyphId::new(glyph.id))
                                    })
                                }) {
                                    let skew = run.skew().unwrap_or(0.0).to_radians().tan();
                                    let (mut left, mut right) = (
                                        b.x_min + (skew * b.y_min).min(skew * b.y_max),
                                        b.x_max + (skew * b.y_min).max(skew * b.y_max),
                                    );
                                    if self.data.base_level() % 2 == 1 {
                                        let natural = run.natural_advance(index);
                                        (left, right) = (natural - right, natural - left);
                                    }
                                    bounds.include(LogicalRect {
                                        inline_start: glyph.inline_position + left,
                                        inline_size: right - left,
                                        block_start: run.baseline() + glyph.block_offset - b.y_max,
                                        block_size: b.y_max - b.y_min,
                                    });
                                } else if let Some(m) = fallback_metrics {
                                    bounds.include(LogicalRect {
                                        inline_start: glyph.inline_position,
                                        inline_size: run.natural_advance(index),
                                        block_start: run.baseline() + glyph.block_offset - m.ascent,
                                        block_size: m.ascent + m.descent,
                                    });
                                }
                            }
                        },
                    );
                }
                Fragment::Atomic(a) => bounds.include(a.border_rect),
                Fragment::InlineBox(b) => bounds.include(b.rect),
                Fragment::OutOfFlowAnchor(_) => {}
            }
        }
        bounds
    }
    pub(crate) fn new(
        para: &Paragraph,
        token: BreakToken,
        scan: Scan,
        origin: LayoutUnit,
        block_offset: f32,
        atomics: &AtomicSizes,
        sat: &mut Saturation,
    ) -> Line {
        #[cfg(test)]
        super::owner_probe::record(&para.data);
        let data: &crate::paragraph::ParagraphData = &para.data;
        let origin_units = token.unit as usize..scan.end;
        let visible_hyphen = scan
            .overlays
            .iter()
            .find_map(|w| w.hyphen.as_ref().map(|text| text.start));
        let (mut records, tabs) = fragments::build(
            data,
            origin_units,
            scan.hang_start,
            &scan.widths,
            origin,
            atomics,
            visible_hyphen,
            scan.leading.as_deref(),
        );
        crate::line::autospace::exclude_from_boxes(data, &mut records, &scan.autospace_gaps, sat);
        if let Some(leading) = &scan.leading {
            for record in &mut records {
                let RecordKind::Atomic { size, unit, .. } = &record.kind else {
                    continue;
                };
                let natural = LayoutUnit::from_f32_round(
                    size.inline_size.max(0.0) + size.margins.inline_sum(),
                    sat,
                );
                let before = leading[*unit as usize - token.unit as usize];
                let before = if record.level % 2 != data.base_level % 2 {
                    record.inline_size.sub(natural, sat).sub(before, sat)
                } else {
                    before
                };
                record.inline_start = record.inline_start.add(before, sat);
                record.inline_size = natural;
            }
        }
        // Resource-limited whole clusters can overlap following transparent
        // markers in source order. Their complete source extent still belongs
        // to this line. Cache it so public range queries remain constant-time.
        let text_range = data.units[token.unit as usize..scan.end]
            .iter()
            .fold(None, |range, u| {
                Some(range.map_or_else(
                    || u.text.clone(),
                    |range: Range<u32>| range.start.min(u.text.start)..range.end.max(u.text.end),
                ))
            })
            .unwrap_or(0..0);
        let hanging_end = scan.hanging_end;
        let trailing_whitespace =
            crate::line::trailing_advance(data, token.unit as usize, scan.end, &scan.widths, sat);
        let hanging_start = scan.punctuation_edges.hang_start;
        let mut ruby_caret_gaps = scan.ruby_caret_gaps;
        ruby_caret_gaps.sort_by_key(|gap| gap.text.start);
        let mut line = Self::from_records(
            para,
            token,
            scan.end as u32,
            scan.reason,
            records,
            text_range,
            origin,
            block_offset,
            scan.content.add(hanging_start, sat),
            sat,
        );
        line.tabs = tabs;
        if !ruby_caret_gaps.is_empty() {
            line.extras.ruby_caret_gaps = ruby_caret_gaps;
        }
        line.visible_hyphen = visible_hyphen;
        line.trailing_whitespace = trailing_whitespace;
        line.hanging_end = hanging_end;
        line.hanging_start = hanging_start;
        line.pending_overlays = scan.overlays;
        line
    }

    /// Common line header for an already selected range. No unit or
    /// shaping-input tables are needed past this boundary.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_records(
        para: &Paragraph,
        token: BreakToken,
        end: u32,
        reason: BreakReason,
        records: Vec<fragments::FragmentRecord>,
        text_range: Range<u32>,
        origin: LayoutUnit,
        block_offset: f32,
        inline_size: LayoutUnit,
        sat: &mut Saturation,
    ) -> Line {
        #[cfg(test)]
        super::construction_probe::record();
        let flags = if reason == BreakReason::Forced {
            BreakToken::AFTER_FORCED
        } else {
            0
        };
        let (root_ascent, root_descent) = para.data.font_extents(token.unit as usize);
        Line {
            #[cfg(test)]
            _clone_probe: super::clone_probe::CloneProbe,
            tabs: Vec::new(),
            extras: Default::default(),
            annotation_geometry: super::annotations::Geometry::default(),
            data: para.data.clone(),
            break_token: BreakToken {
                para: para.id(),
                unit: end,
                flags,
            },
            reason,
            units: token.unit..end,
            text_range,
            inline_size,
            trailing_whitespace: LayoutUnit::ZERO,
            hanging_end: LayoutUnit::ZERO,
            hanging_start: LayoutUnit::ZERO,
            visible_hyphen: None,
            block_size: LayoutUnit::ZERO,
            baseline: LayoutUnit::ZERO,
            ascent: LayoutUnit::from_f32_round(root_ascent, sat),
            descent: LayoutUnit::from_f32_round(root_descent, sat),
            block_offset,
            block_start_leading: LayoutUnit::ZERO,
            // Materialization applies edge overlays before measure_metrics
            // creates the final per-fragment shifts. No initial zeros are used.
            block_shifts: Vec::new(),
            fragments: records,
            empty: false,
            positions: None,
            glyph_spacing: None,
            overlay: None,
            overlay_clusters: Box::default(),
            overlay_runs: Box::default(),
            pending_overlays: Vec::new(),
            origin,
            remaining: LayoutUnit::ZERO,
        }
    }

    /// Additional block-start space applied after the content was laid out.
    /// It is part of the line advance and baseline, not its block offset.
    /// Empty lines report zero. The space is excluded from annotation leading
    /// that callers may reuse between lines.
    pub fn block_start_leading(&self) -> f32 {
        self.block_start_leading.to_f32()
    }

    pub(crate) fn apply_block_start_leading(&mut self, leading: f32, sat: &mut Saturation) {
        if self.empty || leading == 0.0 {
            return;
        }
        let leading = LayoutUnit::from_f32_round(leading, sat);
        self.block_start_leading = leading;
        self.shift_content(leading, sat);
    }

    /// Move the content `by` toward block-end, growing the advance as much.
    fn shift_content(&mut self, by: LayoutUnit, sat: &mut Saturation) {
        self.baseline = self.baseline.add(by, sat);
        self.block_size = self.block_size.add(by, sat);
        self.annotation_geometry.start = self.annotation_geometry.start.add(by, sat);
        self.annotation_geometry.end = self.annotation_geometry.end.add(by, sat);
        let content = &mut self.annotation_geometry.content;
        *content = (content.0.add(by, sat), content.1.add(by, sat));
        if self.extras.0.is_none() {
            return;
        }
        for ruby in &mut self.extras.ruby {
            let offset = LayoutUnit::from_f32_round(ruby.transform.block_offset, sat);
            ruby.transform.block_offset = offset.add(by, sat).to_f32();
        }
        for combined in &mut self.extras.combinations {
            let offset = LayoutUnit::from_f32_round(combined.square.block_start, sat);
            combined.square.block_start = offset.add(by, sat).to_f32();
        }
    }

    /// Trim the block-start side of a first line and the block-end side of
    /// the line ending the paragraph to the root style's `text-box-edge`
    /// (CSS Inline 3 §4.1). The content moves with the block-start edge.
    pub(crate) fn apply_text_box_trim(
        &mut self,
        trim: crate::style::TextBoxTrim,
        first: bool,
        sat: &mut Saturation,
    ) {
        use crate::style::TextBoxTrim;
        if self.empty {
            return;
        }
        let start = first && matches!(trim, TextBoxTrim::TrimStart | TextBoxTrim::TrimBoth);
        // The last formatted line can end at a trailing forced break, or
        // before inline boxes that only open and close.
        let end = matches!(trim, TextBoxTrim::TrimEnd | TextBoxTrim::TrimBoth)
            && !self.data.has_content_from(self.break_token.unit as usize);
        if !start && !end {
            return;
        }
        let (over, under) = self.data.root_text_box_edges(self.units.start as usize);
        // Distances from the baseline to the block-start and block-end edges.
        let (before, after) = if self.data.style().writing_mode.line_over_is_block_end() {
            (under, over)
        } else {
            (over, under)
        };
        if start {
            let excess = self
                .baseline
                .sub(LayoutUnit::from_f32_round(before, sat), sat);
            self.shift_content(LayoutUnit::ZERO.sub(excess, sat), sat);
        }
        if end {
            self.trim_block_end(after, sat);
        }
        // The trimmed leading is no longer space that annotations can reuse.
        self.measure_annotation_space(sat);
    }

    fn trim_block_end(&mut self, after: f32, sat: &mut Saturation) {
        self.block_size = self
            .baseline
            .add(LayoutUnit::from_f32_round(after, sat), sat);
    }

    /// Trim the block-end side of this line to the root style's
    /// `text-box-edge`, as `text-box-trim` trims a paragraph's last line,
    /// for a line that ends the lines shown, as the last line `line-clamp`
    /// keeps does (CSS Inline 3 §4.1). An empty line keeps its size.
    pub fn trim_text_box_end(&mut self) {
        if self.empty {
            return;
        }
        let (over, under) = self.data.root_text_box_edges(self.units.start as usize);
        let after = if self.data.style().writing_mode.line_over_is_block_end() {
            over
        } else {
            under
        };
        let mut sat = Saturation::default();
        self.trim_block_end(after, &mut sat);
        self.measure_annotation_space(&mut sat);
    }

    pub(crate) fn measure_metrics(
        &mut self,
        external: Option<crate::ExternalLineMetrics>,
        visible_ruby: bool,
        sat: &mut Saturation,
    ) -> (bool, Option<usize>) {
        let data: &crate::paragraph::ParagraphData = &self.data;
        let metrics = crate::line::metrics::measure(
            data,
            self.units.start as usize..self.units.end as usize,
            &self.fragments,
            &self.overlay_runs,
            external,
            visible_ruby,
            sat,
        );
        // Only accepted materialization needs the emphasis-free profile.
        // Candidate metric indexes continue to solve their existing profile.
        let marked = data.units[self.units.start as usize..self.units.end as usize]
            .iter()
            .any(|u| {
                data.styles[data.items[u.item as usize].style as usize]
                    .text_emphasis
                    .is_some()
            });
        let (bare_baseline, bare_size) = if marked {
            let bare = crate::line::metrics::measure_unannotated(
                data,
                self.units.start as usize..self.units.end as usize,
                &self.fragments,
                &self.overlay_runs,
                external,
                visible_ruby,
                sat,
            );
            (bare.baseline, bare.block_size)
        } else {
            (metrics.baseline, metrics.block_size)
        };
        self.annotation_geometry.start = metrics.baseline.sub(bare_baseline, sat);
        self.annotation_geometry.end = self.annotation_geometry.start.add(bare_size, sat);
        self.block_size = metrics.block_size;
        self.baseline = metrics.baseline;
        self.block_shifts = metrics.shifts;
        self.empty = metrics.empty;
        self.measure_combinations(&metrics.combination_shifts);
        (metrics.root_strut, metrics.trimmed_trailing)
    }

    fn measure_combinations(&mut self, shifts: &crate::hashing::FastMap<usize, LayoutUnit>) {
        if let Some(e) = &mut self.extras.0 {
            e.combinations.clear();
        }
        if self.data.combine_spans.is_empty() {
            return;
        }
        let mut origins = crate::hashing::FastMap::default();
        for record in &self.fragments {
            if let RecordKind::Glyphs { text, .. } = &record.kind {
                let index = self
                    .data
                    .combine_spans
                    .partition_point(|span| span.text.end <= text.start);
                if self
                    .data
                    .combine_spans
                    .get(index)
                    .is_some_and(|span| span.text.start <= text.start)
                {
                    origins.entry(index).or_insert(record.inline_start.to_f32());
                }
            }
        }
        for tab in &self.tabs {
            let unit = &self.data.units[tab.unit as usize];
            let index = self
                .data
                .combine_spans
                .partition_point(|span| span.text.end <= unit.text.start);
            if self
                .data
                .combine_spans
                .get(index)
                .is_some_and(|span| span.text.start <= unit.text.start)
            {
                origins.entry(index).or_insert(tab.start.to_f32());
            }
        }
        if origins.is_empty() {
            return;
        }
        for (index, inline_start) in origins {
            let span = &self.data.combine_spans[index];
            let baseline = (self.baseline + shifts[&index]).to_f32();
            self.extras.combinations.push(TextCombination {
                text_range: span.text.start as usize..span.text.end as usize,
                square: LogicalRect {
                    inline_start,
                    inline_size: span.em,
                    block_start: baseline - span.em / 2.0,
                    block_size: span.em,
                },
            });
        }
        self.extras
            .combinations
            .sort_by_key(|combination| combination.text_range.start);
    }

    pub fn break_token(&self) -> BreakToken {
        self.break_token
    }

    pub fn break_reason(&self) -> BreakReason {
        self.reason
    }

    /// Whether this is the last line of the paragraph or of a forced-break
    /// section (the line `text-align-last` applies to).
    pub fn is_last(&self) -> bool {
        matches!(
            self.reason,
            BreakReason::Forced | BreakReason::End | BreakReason::BlockInInline
        )
    }

    /// Inline space this line left unfilled: the available inline size less
    /// the text indent and the content, before `text-align`, justification
    /// and group padding took any of it. Negative when the content
    /// overflows. The shortest of a group's values is the
    /// [`LineOptions::group_padding`](crate::style::LineOptions::group_padding)
    /// for `text-group-align`.
    pub fn remaining_inline_size(&self) -> f32 {
        self.remaining.to_f32()
    }

    /// Width of the content, including leading hanging punctuation but
    /// excluding hanging trailing spaces, text-indent and the inline-start
    /// offset.
    pub fn inline_size(&self) -> f32 {
        self.inline_size.to_f32()
    }

    /// Final advance of logically trailing ASCII spaces and tabs present on
    /// this line, whether retained in [`Self::inline_size`] or hanging outside
    /// it. Includes spacing and justification applied to those units.
    ///
    /// Trailing bidi controls, forced breaks, inline end edges and out-of-flow
    /// anchors are ignored. Box edges and punctuation do not contribute;
    /// text-combined typographic squares and in-flow objects end the sequence.
    /// Whitespace removed during paragraph processing contributes no advance.
    pub fn trailing_whitespace(&self) -> f32 {
        self.trailing_whitespace.to_f32()
    }

    /// Line advance (distance to the next line).
    pub fn block_size(&self) -> f32 {
        self.block_size.to_f32()
    }

    pub fn block_offset(&self) -> f32 {
        self.block_offset
    }

    /// Position of a baseline in logical block coordinates from block-start.
    /// The dominant baseline uses font data; the others derive from the
    /// strut's line-over and line-under metrics.
    pub fn baseline(&self, kind: BaselineKind) -> f32 {
        let alphabetic = self.baseline.to_f32();
        let (ascent, descent) = (self.ascent.to_f32(), self.descent.to_f32());
        let over_sign = self.data.style().writing_mode.line_over_sign();
        match kind {
            BaselineKind::Alphabetic => alphabetic,
            BaselineKind::Central => alphabetic + over_sign * (ascent - descent) / 2.0,
            BaselineKind::Ideographic => alphabetic - over_sign * descent,
            BaselineKind::Hanging => alphabetic + over_sign * 0.8 * ascent,
        }
    }

    /// The complete processed text set used by this line. `::first-line`
    /// transforms can make this differ from [`Paragraph::text`].
    ///
    /// Each atomic inline and out-of-flow anchor is represented by U+FFFC
    /// OBJECT REPLACEMENT CHARACTER. Out-of-flow anchors are transparent to
    /// white-space collapsing; atomics stop a collapsing run.
    pub fn text(&self) -> &str {
        self.data.text()
    }

    /// Mapping for this line's processed text set, when enabled at build.
    pub fn offset_mapping(&self) -> Option<&crate::mapping::OffsetMapping> {
        self.data.mapping()
    }

    /// DOM text owners and their UTF-8 byte ranges within each source node.
    /// Uses this line's selected text/mapping dataset, including first-line
    /// transforms and every source node in a shared shaping cluster.
    ///
    /// Entries follow logical source order, coalescing adjacent or overlapping
    /// ranges of the same node. Disjoint ranges can yield that node more than
    /// once. Collapsed gaps at a line boundary belong to the preceding line;
    /// leading gaps belong to the first line. Indivisible transforms retain
    /// their complete original DOM range.
    ///
    /// Generated content, object anchors and inline-box IDs have no DOM text
    /// range and are omitted. Retained ruby children have their own owners.
    /// The iterator is empty when offset mapping was disabled at build time.
    /// Queries allocate no owner list and visit only this line's mapping units
    /// after binary searches over the retained source records.
    pub fn owners(&self) -> impl Iterator<Item = (NodeId, Range<u32>)> + '_ {
        self.offset_mapping()
            .into_iter()
            .flat_map(move |mapping| mapping.dom_owners(self.text_range.clone()))
    }

    /// UTF-8 byte range of this line in [`Self::text`]. Extract the processed
    /// text with `&line.text()[line.text_range()]`. For byte ranges in the
    /// original source nodes, use [`Self::owners`].
    pub fn text_range(&self) -> Range<usize> {
        self.text_range.start as usize..self.text_range.end as usize
    }

    /// Floats reported for this line whose anchors ended up after its end.
    pub fn displaced_floats(&self) -> &[(NodeId, FloatCursor)] {
        &self.extras.displaced
    }
}

impl Line {
    /// Non-ruby fragments in visual order, followed by retained ruby annotations.
    ///
    /// Annotation order matches [`Self::ruby_annotations`]. The complete sequence
    /// does not guarantee a global physical visual order. Use
    /// [`RubyAnnotationView::transform`] for annotation placement, including bidi
    /// and vertical layouts. Nested annotations remain on the view's child [`Line`].
    /// Without ruby annotations, the existing visual order is unchanged.
    pub fn fragments(&self) -> impl ExactSizeIterator<Item = Fragment<'_>> + '_ {
        (0..self.fragments.len() + self.extras.ruby.len()).map(move |i| self.view(i))
    }

    /// Fragment at `index` in the same sequence as [`Self::fragments`].
    pub fn fragment(&self, index: usize) -> Option<Fragment<'_>> {
        (index < self.fragments.len() + self.extras.ruby.len()).then(|| self.view(index))
    }

    /// Font data of any face used by the paragraph; works without the
    /// `FontCollection`, which the line keeps alive.
    pub fn font_data(&self, id: FontId) -> Option<FontData> {
        self.data.fonts().font_data(id)
    }

    /// True when the line has no text, atomic inlines, forced breaks, or
    /// painted inline edges. Hidden soft hyphens count as text even though
    /// they produce no glyphs. An empty line before a block has zero line advance.
    pub fn is_empty(&self) -> bool {
        self.empty
    }

    pub(super) fn view(&self, index: usize) -> Fragment<'_> {
        if index >= self.fragments.len() {
            return Fragment::RubyAnnotation(RubyAnnotationView {
                record: &self.extras.ruby[index - self.fragments.len()],
            });
        }
        let record = &self.fragments[index];
        let rect = |block_start: f32, block_size: f32, start: f32, size: f32| LogicalRect {
            inline_start: start,
            block_start,
            inline_size: size,
            block_size,
        };
        match &record.kind {
            RecordKind::Glyphs {
                run,
                glyphs,
                item,
                text,
                source,
            } => Fragment::GlyphRun(GlyphRunView {
                source: *source,
                block_shift: self.block_shifts[index],
                emphasis_offset: self
                    .extras
                    .emphasis_offsets
                    .get(index)
                    .copied()
                    .unwrap_or_default(),
                line: self,
                record,
                run: *run,
                glyphs: match source {
                    GlyphSource::Shared => (glyphs.start, glyphs.end),
                    GlyphSource::Overlay { glyphs, .. } => *glyphs,
                },
                item: *item,
                text: (text.start, text.end),
            }),
            RecordKind::Atomic {
                node,
                size,
                baseline_kind,
                ..
            } => {
                let margin_block = size.margins.block_start + size.margins.block_end;
                let height = size.block_size + margin_block;
                // Missing baselines are synthesized from the margin box
                // (CSS Inline 3): bottom for alphabetic, middle for central.
                let baseline_from_top = size.baseline.unwrap_or(match baseline_kind {
                    BaselineKind::Central => height / 2.0,
                    _ => height,
                });
                let line_baseline = (self.baseline + self.block_shifts[index]).to_f32();
                // The baseline is measured from the margin box's line-over
                // edge, which is the block-end side in vertical-lr.
                let top = if self.data.style().writing_mode.line_over_is_block_end() {
                    line_baseline - (height - baseline_from_top)
                } else {
                    line_baseline - baseline_from_top
                };
                let start = record.inline_start.to_f32();
                let width = record.inline_size.to_f32();
                let m = size.margins;
                Fragment::Atomic(AtomicFragment {
                    node: *node,
                    margin_rect: rect(top, height, start, width),
                    border_rect: rect(
                        top + m.block_start,
                        size.block_size,
                        start + m.inline_start,
                        width - m.inline_start - m.inline_end,
                    ),
                    baseline: line_baseline,
                })
            }
            RecordKind::InlineBox {
                box_index,
                start_edge,
                end_edge,
                slice_offset,
                parent,
                reversed,
            } => {
                let info = &self.data.boxes[*box_index as usize];
                let resolved = self.data.style_metrics[info.style as usize];
                let font = resolved.font;
                let m = resolved.metrics;
                let e = info.edges;
                let pick = |on: bool, v: f32| if on { v } else { 0.0 };
                let margin_start = pick(*start_edge, e.margin.inline_start);
                let margin_end = pick(*end_edge, e.margin.inline_end);
                let inner_start = pick(*start_edge, e.border.inline_start + e.padding.inline_start);
                let inner_end = pick(*end_edge, e.border.inline_end + e.padding.inline_end);
                // A box whose direction opposes the paragraph's has its start
                // edge on the inline-end side.
                let (lead_margin, trail_margin, lead_inner, trail_inner) = if *reversed {
                    (margin_end, margin_start, inner_end, inner_start)
                } else {
                    (margin_start, margin_end, inner_start, inner_end)
                };
                let border_start = record.inline_start.to_f32() + lead_margin;
                let border_size = record.inline_size.to_f32() - lead_margin - trail_margin;
                let baseline = (self.baseline + self.block_shifts[index]).to_f32();
                let content_height = m.ascent + m.descent;
                // The content area is the primary font's ascent + descent box,
                // placed on the box's dominant baseline (CSS Writing Modes 4
                // §4.2). The block shift has already converted the parent's
                // baseline to this box's own, so the box's orientation picks
                // it. On a central baseline the box is centered on it; on an
                // alphabetic baseline its ascent lies on the line-over side,
                // which is block-end in vertical-lr.
                let writing_mode = self.data.style().writing_mode;
                let content_top = if writing_mode
                    .is_upright(self.data.styles[info.style as usize].text_orientation)
                {
                    baseline - content_height / 2.0
                } else if writing_mode.line_over_is_block_end() {
                    baseline - m.descent
                } else {
                    baseline - m.ascent
                };
                let above = e.padding.block_start + e.border.block_start;
                let below = e.padding.block_end + e.border.block_end;
                Fragment::InlineBox(InlineBoxFragment {
                    node: self.local_owner(info.node),
                    rect: rect(
                        content_top - above,
                        content_height + above + below,
                        border_start,
                        border_size,
                    ),
                    content_rect: rect(
                        content_top,
                        content_height,
                        border_start + lead_inner,
                        border_size - lead_inner - trail_inner,
                    ),
                    slice_offset: *slice_offset,
                    has_start_edge: *start_edge,
                    has_end_edge: *end_edge,
                    baseline,
                    start_edge_is_reversed: *reversed,
                    parent: parent.map(|p| p as usize),
                    font,
                    font_size: resolved.size,
                })
            }
            RecordKind::Anchor { node, kind } => Fragment::OutOfFlowAnchor(AnchorFragment {
                node: *node,
                kind: *kind,
                inline_position: record.inline_start.to_f32(),
                block_offset: self.block_offset,
            }),
        }
    }
}

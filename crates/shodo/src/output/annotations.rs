//! Layout annotation reservations, separate from paint overflow.
use super::Line;
use crate::geometry::{LayoutUnit, Saturation};
use crate::line::fragments::{GlyphSource, RecordKind};
use crate::shape::orientation::RunOrientation;

/// Annotation overflow and reusable leading on one independently sized line.
///
/// Coordinates are line-local logical block coordinates, without block offset.
/// The unannotated box is the selected content's emphasis-free line profile,
/// aligned to the accepted dominant baseline. Content uses accepted inline
/// displacements, so top/bottom alignment cannot expose occupied leading.
/// Values describe layout reservations, including hidden readings, rather than
/// glyph ink or the untrimmed painted mark boxes in [`Line::overflow_rect`].
///
/// Over/under are line-relative: over is block-end in `vertical-lr`, and
/// block-start in the other supported writing modes. Callers own any spacing
/// adjustment between lines or blocks; querying this does not change layout.
/// Truncation preserves these accepted layout metrics, as it preserves height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnnotationMetrics {
    /// Emphasis-free line-box block-start, relative to the accepted line.
    pub unannotated_block_start: f32,
    /// Emphasis-free line-box block-end; subtract start for its block size.
    pub unannotated_block_end: f32,
    /// Reserved annotations extending past the unannotated line-over edge.
    pub overflow_over: f32,
    /// Reserved annotations extending past the unannotated line-under edge.
    pub overflow_under: f32,
    /// Unoccupied leading between the over edge and content/annotations.
    pub space_over: f32,
    /// Unoccupied leading between the under edge and content/annotations.
    pub space_under: f32,
}

/// Fixed-size cached values: the enclosing Line header owns all storage.
#[derive(Clone, Copy, Default)]
pub(crate) struct Geometry {
    pub(crate) start: LayoutUnit,
    pub(crate) end: LayoutUnit,
    overflow: [LayoutUnit; 2],
    space: [LayoutUnit; 2],
    /// The block-start and block-end edges of the content and annotations,
    /// which bound the reusable space.
    pub(crate) content: (LayoutUnit, LayoutUnit),
}

impl Line {
    /// Returns cached layout annotation overflow and reusable leading.
    ///
    /// For consecutive lines using the same writing mode and coordinate units,
    /// in horizontal or vertical-rl block progression a caller may borrow
    /// `min(previous.space_under, next.overflow_over)` from the preceding line.
    /// Swap over/under for vertical-lr progression. This is a policy input, not
    /// automatic collapsing or a promise about painted ink. Ordinary font
    /// content outside a short box is excluded from annotation overflow and
    /// prevents reusable space on that side. Space is contained in both the
    /// accepted and unannotated boxes, whose rounding can differ. Negative
    /// leading remains meaningful in the unannotated coordinates.
    pub fn annotation_metrics(&self) -> AnnotationMetrics {
        let g = self.annotation_geometry;
        AnnotationMetrics {
            unannotated_block_start: g.start.to_f32(),
            unannotated_block_end: g.end.to_f32(),
            overflow_over: g.overflow[0].to_f32(),
            overflow_under: g.overflow[1].to_f32(),
            space_over: g.space[0].to_f32(),
            space_under: g.space[1].to_f32(),
        }
    }

    pub(crate) fn measure_annotations(
        &mut self,
        mut annotation: [Option<LayoutUnit>; 2],
        root_strut: bool,
        trimmed_trailing: Option<usize>,
        external: Option<crate::ExternalLineMetrics>,
        sat: &mut Saturation,
    ) {
        if self.empty {
            self.annotation_geometry = Geometry::default();
            return;
        }
        let mut content: Option<(LayoutUnit, LayoutUnit)> = None;
        for (index, record) in self.fragments.iter().enumerate() {
            #[cfg(test)]
            super::annotation_probe::record();
            if let RecordKind::Glyphs { text, .. } = &record.kind
                && trimmed_trailing.is_some_and(|trailing| {
                    crate::line::quirk::Struts::trimmed_at(&self.data, text, trailing)
                })
            {
                continue;
            }
            let center = self.baseline.add(self.block_shifts[index], sat);
            let extents = match &record.kind {
                RecordKind::Glyphs {
                    run, source, item, ..
                } => {
                    let run = match source {
                        GlyphSource::Overlay { run: Some(run), .. } => {
                            &self.overlay_runs[*run as usize]
                        }
                        _ => &self.data.runs[*run as usize],
                    };
                    let style = self.data.items[*item as usize].style;
                    let size = run.font_size;
                    let (a, d) = match run.orientation {
                        // Upright content edges are the em box (see
                        // `em_content_extents`).
                        RunOrientation::Combined | RunOrientation::Upright => {
                            (size / 2., size / 2.)
                        }
                        _ => {
                            let m = run
                                .instance
                                .metrics
                                .unwrap_or_else(|| self.data.fonts.metrics(run.font, size));
                            crate::line::metrics::em_content_extents(
                                &self.data,
                                style,
                                run.font,
                                size,
                                false,
                                (m.ascent, m.descent),
                            )
                        }
                    };
                    let extents = crate::ruby::geometry::fixed_extents(&self.data, a, d, sat);
                    let marks = crate::ruby::geometry::record_emphasis(
                        &self.data,
                        record,
                        &self.overlay_runs,
                        sat,
                    );
                    if marks.iter().any(Option::is_some) {
                        let (a, d) = crate::ruby::geometry::record_primary_extents(
                            &self.data,
                            record,
                            &self.overlay_runs,
                            sat,
                        )
                        .expect("glyph primary edges");
                        let offsets = self
                            .extras
                            .emphasis_offsets
                            .get(index)
                            .copied()
                            .unwrap_or_default();
                        if let Some(mark) = marks[0] {
                            let edge = center.sub(a, sat).sub(offsets.0, sat).add(mark.top, sat);
                            include(&mut annotation[0], edge, true);
                        }
                        if let Some(mark) = marks[1] {
                            let edge = center.add(d, sat).add(offsets.1, sat).add(mark.bottom, sat);
                            include(&mut annotation[1], edge, false);
                        }
                    }
                    Some(extents)
                }
                RecordKind::Atomic { unit, .. } => {
                    let extents = crate::ruby::geometry::record_extents(
                        &self.data,
                        record,
                        &self.overlay_runs,
                        sat,
                    )
                    .expect("atomic edges");
                    let style =
                        self.data.items[self.data.units[*unit as usize].item as usize].style;
                    if self.data.styles[style as usize]
                        .text_emphasis
                        .is_some_and(|e| {
                            crate::line::metrics::emphasis_over(
                                e.position,
                                self.data.style.writing_mode,
                            )
                        })
                    {
                        let side =
                            usize::from(self.data.style.writing_mode.line_over_is_block_end());
                        let mark = LayoutUnit::from_f32_round(
                            self.data.style_metrics[style as usize].mark_height,
                            sat,
                        );
                        let edge = if side == 0 {
                            center.sub(extents.0, sat).sub(mark, sat)
                        } else {
                            center.add(extents.1, sat).add(mark, sat)
                        };
                        include(&mut annotation[side], edge, side == 0);
                    }
                    Some(extents)
                }
                RecordKind::InlineBox { .. } | RecordKind::Anchor { .. } => None,
            };
            if let Some((a, d)) = extents {
                let top = center.sub(a, sat);
                let bottom = center.add(d, sat);
                content =
                    Some(content.map_or((top, bottom), |old| (old.0.min(top), old.1.max(bottom))));
            }
        }
        // Combined tabs need no glyph records, but their external square and
        // one reserved mark still occupy layout space. Glyph-backed squares
        // union with the same edges; retained ruby offsets above remain outermost.
        for combination in &self.extras.combinations {
            let square = combination.square;
            let top = LayoutUnit::from_f32_round(square.block_start, sat);
            let bottom = LayoutUnit::from_f32_round(square.block_start + square.block_size, sat);
            content =
                Some(content.map_or((top, bottom), |old| (old.0.min(top), old.1.max(bottom))));
            let index = self
                .data
                .combine_spans
                .partition_point(|span| span.text.end <= combination.text_range.start as u32);
            let span = &self.data.combine_spans[index];
            let style = self.data.items[span.item as usize].style;
            if let Some(mark) = self.data.styles[style as usize].text_emphasis {
                let before = crate::line::metrics::emphasis_before(
                    mark.position,
                    self.data.style.writing_mode,
                );
                let size = LayoutUnit::from_f32_round(
                    self.data.style_metrics[style as usize].mark_height,
                    sat,
                );
                let edge = if before {
                    top.sub(size, sat)
                } else {
                    bottom.add(size, sat)
                };
                include(&mut annotation[usize::from(!before)], edge, before);
            }
        }
        if let Some(external) = external {
            let over = LayoutUnit::from_f32_round(external.line_over, sat);
            let under = LayoutUnit::from_f32_round(external.line_under, sat);
            let (before, after) = self
                .data
                .style
                .writing_mode
                .over_under_to_block((over, under));
            // Ruby may have shifted the root baseline since metric measurement.
            let start = self.baseline.sub(before, sat);
            let end = self.baseline.add(after, sat);
            content = Some(content.map_or((start, end), |(a, b)| (a.min(start), b.max(end))));
        }
        let g = &mut self.annotation_geometry;
        let mut content = content.unwrap_or((self.baseline, self.baseline));
        if let Some(edge) = annotation[0] {
            content.0 = content.0.min(edge);
        }
        if let Some(edge) = annotation[1] {
            content.1 = content.1.max(edge);
        }
        let size = LayoutUnit::from_f32_round(self.data.style_metrics[0].size, sat);
        if root_strut && content.1.sub(content.0, sat) < size {
            let leading = g.end.sub(g.start, sat).sub(size, sat).max(LayoutUnit::ZERO);
            let half = LayoutUnit::from_raw(leading.raw() / 2);
            // Secure the contributing root's em box without discarding real
            // displaced content or marks that lie beyond its centered floor.
            content = (
                content.0.min(g.start.add(half, sat)),
                content.1.max(g.end.sub(half, sat)),
            );
        }
        let overflow = [
            annotation[0].map_or(LayoutUnit::ZERO, |edge| {
                g.start.sub(edge, sat).max(LayoutUnit::ZERO)
            }),
            annotation[1].map_or(LayoutUnit::ZERO, |edge| {
                edge.sub(g.end, sat).max(LayoutUnit::ZERO)
            }),
        ];
        let mode = self.data.style.writing_mode;
        let (over, under) = mode.over_under_to_block((overflow[0], overflow[1]));
        g.overflow = [over, under];
        g.content = content;
        self.measure_annotation_space(sat);
    }

    /// Measure the reusable space between the content and the edges of the
    /// line box, which trimming the line moves.
    pub(crate) fn measure_annotation_space(&mut self, sat: &mut Saturation) {
        let g = &mut self.annotation_geometry;
        let content = g.content;
        // The block-start leading a caller added stays reserved, even where
        // trimming moved the line's own start edge into it.
        let start = g.start.max(LayoutUnit::ZERO).max(self.block_start_leading);
        let end = g.end.min(self.block_size);
        let available = end.sub(start, sat).max(LayoutUnit::ZERO);
        let space = [
            content
                .0
                .sub(start, sat)
                .max(LayoutUnit::ZERO)
                .min(available),
            end.sub(content.1, sat).max(LayoutUnit::ZERO).min(available),
        ];
        let (over, under) = self
            .data
            .style
            .writing_mode
            .over_under_to_block((space[0], space[1]));
        g.space = [over, under];
    }
}

fn include(slot: &mut Option<LayoutUnit>, edge: LayoutUnit, before: bool) {
    *slot = Some(slot.map_or(
        edge,
        |old| if before { old.min(edge) } else { old.max(edge) },
    ));
}

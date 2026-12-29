use super::{Caret, TextPosition};
use crate::geometry::LogicalRect;
use crate::mapping::Affinity;
use crate::{Fragment, GlyphRunView, Line};
use std::ops::Range;
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub(super) struct Segment {
    pub(super) text: Range<u32>,
    pub(super) from: f32,
    pub(super) to: f32,
    pub(super) rect: LogicalRect,
}
struct RawCluster {
    text: Range<u32>,
    from: f32,
    to: f32,
    rect: LogicalRect,
    natural: f32,
    carets: Option<Vec<f32>>,
    block_axis: bool,
}
struct CombineHit {
    rect: LogicalRect,
    stops: Vec<usize>,
}
pub(super) struct LineIndex {
    pub(super) stops: Vec<Caret>,
    pub(super) visual: Vec<usize>,
    pub(super) segments: Vec<Segment>,
    pub(super) source: super::source::SourceIndex,
    pub(super) selection_sorted: bool,
    range: Range<u32>,
    spatial: OnceLock<super::spatial::Tree>,
    combined: Vec<CombineHit>,
    combined_spatial: OnceLock<super::spatial::Tree>,
}

pub(super) fn visual_key(caret: &Caret) -> (f32, f32) {
    (
        caret.rect.inline_start,
        if caret.rect.block_size == 0.0 && caret.rect.inline_size > 0.0 {
            caret.rect.block_start
        } else {
            0.0
        },
    )
}
// Shared source geometry. Paint needs segments; navigation additionally keeps
// caret stops and builds its indexes after the geometry is complete.
struct LineGeometry {
    stops: Option<Vec<Caret>>,
    segments: Vec<Segment>,
}

pub(super) fn paint_segments(line: &Line) -> Vec<Segment> {
    LineGeometry::new(0, line, false).segments
}

fn combined_cluster_glyph_index(
    glyphs: &Range<u32>,
    text: &Range<u32>,
    source_clusters: &[u32],
) -> usize {
    if glyphs.start < glyphs.end {
        glyphs.start as usize
    } else {
        source_clusters.partition_point(|cluster| *cluster < text.start)
    }
}

impl LineGeometry {
    fn new(number: usize, line: &Line, retain_carets: bool) -> Self {
        #[cfg(test)]
        crate::test_support::GEOMETRY_BUILDS.with(|count| count.set(count.get() + 1));
        let mut result = Self {
            stops: retain_carets.then(Vec::new),
            segments: Vec::new(),
        };
        let mut raw = Vec::<RawCluster>::new();
        for (record_index, fragment) in line.fragments().enumerate() {
            match fragment {
                Fragment::GlyphRun(run) => {
                    if run.orientation() == crate::GlyphOrientation::Combined {
                        for cluster in run.geometry_clusters() {
                            let g = combined_cluster_glyph_index(
                                &cluster.glyphs,
                                &cluster.text,
                                &line.data.glyphs.cluster,
                            );
                            let Some(paint) =
                                line.data.combine_geometry.glyphs.get(g).copied().flatten()
                            else {
                                continue;
                            };
                            let em = line.data.combine_spans[paint.span].em;
                            // Combined text is horizontal inside a vertical
                            // square: reflect its internal x toward logical
                            // block-start in vertical-rl, independently of
                            // the line-over reflection used for font edges.
                            let sign = if line.data.style.writing_mode
                                == crate::geometry::WritingMode::VerticalRl
                            {
                                -1.0
                            } else {
                                1.0
                            };
                            let origin = line.block_offset() + run.baseline() - sign * em / 2.0;
                            let text = cluster.text;
                            let cuts = caret_cuts(line, &text);
                            let scale = line.data.combine_geometry.scales[paint.span];
                            let carets = if cluster.glyphs.end - cluster.glyphs.start == 1
                                && cuts.len() > 2
                            {
                                ligature_carets(
                                    run,
                                    cluster.first_glyph_id.expect("one glyph cluster"),
                                    cuts.len() - 2,
                                    cluster.shaping_advance,
                                )
                                .map(|carets| carets.into_iter().map(|v| v * scale).collect())
                            } else {
                                None
                            };
                            raw.push(RawCluster {
                                text,
                                from: origin + sign * paint.from,
                                to: origin + sign * paint.to,
                                rect: LogicalRect {
                                    inline_start: run.inline_start(),
                                    inline_size: em,
                                    block_start: 0.0,
                                    block_size: 0.0,
                                },
                                natural: cluster.shaping_advance * scale,
                                carets,
                                block_axis: true,
                            });
                        }
                        continue;
                    }
                    let reversed = run.bidi_level() % 2 != line.data.base_level % 2;
                    let metrics = run.metrics();
                    // Mixed styles can contain upright CJK and sideways Latin
                    // runs. Hit boxes follow the shaped run's font-content
                    // orientation; is_upright(style) describes the inline's
                    // central baseline and would incorrectly rotate Latin metrics.
                    let (over, under) = if line.writing_mode().is_typographic_vertical()
                        && run.orientation() == crate::GlyphOrientation::Upright
                    {
                        let (a, d, _) = crate::line::font_metrics::upright_or_em_box(
                            run.vertical_metrics(),
                            run.font_size(),
                        );
                        (a, d)
                    } else {
                        (metrics.ascent, metrics.descent)
                    };
                    let (before, _) = line.writing_mode().over_under_to_block((over, under));
                    let rect = LogicalRect {
                        inline_start: 0.0,
                        inline_size: 0.0,
                        block_start: line.block_offset() + run.baseline() - before,
                        block_size: (over + under).max(0.0),
                    };
                    let mut pen = 0.0;
                    for cluster in run.geometry_clusters() {
                        let from = run.inline_start()
                            + if reversed {
                                run.inline_size() - pen
                            } else {
                                pen
                            };
                        pen += cluster.advance;
                        let to = run.inline_start()
                            + if reversed {
                                run.inline_size() - pen
                            } else {
                                pen
                            };
                        let text = cluster.text;
                        let (before, after) = line.ruby_caret_padding(&text);
                        let sign = if reversed { -1.0 } else { 1.0 };
                        let from = from + sign * before;
                        let to = to - sign * after;
                        let cuts = caret_cuts(line, &text);
                        let carets =
                            if cluster.glyphs.end - cluster.glyphs.start == 1 && cuts.len() > 2 {
                                ligature_carets(
                                    run,
                                    cluster.first_glyph_id.expect("one glyph cluster"),
                                    cuts.len() - 2,
                                    cluster.shaping_advance,
                                )
                            } else {
                                None
                            };
                        raw.push(RawCluster {
                            text,
                            from,
                            to,
                            rect,
                            carets,
                            natural: cluster.shaping_advance,
                            block_axis: false,
                        });
                    }
                }
                Fragment::Atomic(atomic) => {
                    // Atomics consume one processed replacement scalar.
                    if let crate::line::fragments::RecordKind::Atomic { unit, .. } =
                        line.fragments[record_index].kind
                    {
                        let unit = &line.data.units[unit as usize];
                        let reversed = unit.level % 2 != line.data.base_level % 2;
                        let mut rect = atomic.margin_rect;
                        // Signed margins reserve inline space, but the painted
                        // border box supplies the caret's vertical extent.
                        rect.block_start = atomic.border_rect.block_start + line.block_offset();
                        rect.block_size = atomic.border_rect.block_size.max(0.0);
                        let (from, to) = (rect.inline_start, rect.inline_start + rect.inline_size);
                        result.add(
                            number,
                            &[unit.text.start, unit.text.end],
                            if reversed { to } else { from },
                            if reversed { from } else { to },
                            rect,
                            None,
                            rect.inline_size,
                            false,
                        );
                    }
                }
                _ => {}
            }
        }
        for tab in line.fragments.tabs() {
            let unit = &line.data.units[tab.unit as usize];
            let tabs = &line.data.combine_geometry.tabs;
            let index = tabs.partition_point(|(text, _)| text.end <= unit.text.start);
            if let Some((text, paint)) = tabs
                .get(index)
                .filter(|(text, _)| text.start == unit.text.start)
            {
                let span = &line.data.combine_spans[paint.span];
                // As with combined glyphs, this converts the square's internal
                // horizontal x axis, not the line-over/under metric axes.
                let sign =
                    if line.data.style.writing_mode == crate::geometry::WritingMode::VerticalRl {
                        -1.0
                    } else {
                        1.0
                    };
                let square = line
                    .combination_at(unit.text.start)
                    .expect("accepted tab composition")
                    .square;
                let baseline = square.block_start + square.block_size / 2.0;
                let origin = line.block_offset() + baseline - sign * span.em / 2.0;
                raw.push(RawCluster {
                    text: text.clone(),
                    from: origin + sign * paint.from,
                    to: origin + sign * paint.to,
                    rect: LogicalRect {
                        inline_start: tab.start.to_f32(),
                        inline_size: span.em,
                        block_start: 0.0,
                        block_size: 0.0,
                    },
                    natural: (paint.to - paint.from).abs(),
                    carets: None,
                    block_axis: true,
                });
                continue;
            }
            let rect = LogicalRect {
                inline_start: tab.start.to_f32(),
                inline_size: tab.width.to_f32(),
                block_start: line.block_offset(),
                block_size: line.block_size(),
            };
            result.add(
                number,
                &[unit.text.start, unit.text.end],
                rect.inline_start,
                rect.inline_start + rect.inline_size,
                rect,
                None,
                rect.inline_size,
                false,
            );
        }
        raw.sort_by_key(|r| r.text.start);
        raw.dedup_by(|cluster, previous| {
            if previous.text.end == cluster.text.start
                && previous.block_axis == cluster.block_axis
                && line
                    .data
                    .breaks
                    .caret_cuts()
                    .binary_search(&previous.text.end)
                    .is_err()
            {
                previous.text.end = cluster.text.end;
                previous.to = cluster.to;
                previous.natural += cluster.natural;
                previous.carets = None;
                let end = (previous.rect.block_start + previous.rect.block_size)
                    .max(cluster.rect.block_start + cluster.rect.block_size);
                previous.rect.block_start = previous.rect.block_start.min(cluster.rect.block_start);
                previous.rect.block_size = end - previous.rect.block_start;
                true
            } else {
                false
            }
        });
        for cluster in raw {
            let cuts = caret_cuts(line, &cluster.text);
            result.add(
                number,
                cuts,
                cluster.from,
                cluster.to,
                cluster.rect,
                cluster.carets.as_deref(),
                cluster.natural,
                cluster.block_axis,
            );
        }
        result
    }
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        line: usize,
        cuts: &[u32],
        from: f32,
        to: f32,
        rect: LogicalRect,
        gdef: Option<&[f32]>,
        natural: f32,
        block_axis: bool,
    ) {
        if cuts.len() < 2 {
            return;
        }
        let n = cuts.len() - 1;
        let mut previous = None;
        for (i, offset) in cuts.iter().copied().enumerate() {
            // Distribute layout expansion over the grapheme intervals while
            // retaining the font's natural caret coordinate when provided.
            let natural_caret = (i > 0 && i < n)
                .then(|| gdef.and_then(|g| g.get(i - 1)))
                .flatten();
            let distance = match natural_caret {
                Some(v) => {
                    (to - from).signum()
                        * (*v + ((to - from).abs() - natural) * i as f32 / n as f32)
                }
                None => (to - from) * (i as f32 / n as f32),
            };
            let x = from + distance;
            let caret_rect = if block_axis {
                LogicalRect {
                    block_start: x,
                    block_size: 0.0,
                    ..rect
                }
            } else {
                LogicalRect {
                    inline_start: x,
                    inline_size: 0.0,
                    ..rect
                }
            };
            if let Some(stops) = &mut self.stops {
                if i < n {
                    stops.push(Caret {
                        position: TextPosition {
                            line,
                            offset,
                            affinity: Affinity::Downstream,
                        },
                        rect: caret_rect,
                    });
                }
                if i > 0 {
                    stops.push(Caret {
                        position: TextPosition {
                            line,
                            offset,
                            affinity: Affinity::Upstream,
                        },
                        rect: caret_rect,
                    });
                }
            }
            if let Some((before, bx)) = previous {
                self.segments.push(Segment {
                    text: before..offset,
                    from: bx,
                    to: x,
                    rect: if block_axis {
                        LogicalRect {
                            block_start: bx.min(x),
                            block_size: (x - bx).abs(),
                            ..rect
                        }
                    } else {
                        LogicalRect {
                            inline_start: bx.min(x),
                            inline_size: (x - bx).abs(),
                            ..rect
                        }
                    },
                });
            }
            previous = Some((offset, x));
        }
    }
}

fn caret_cuts<'a>(line: &'a Line, text: &Range<u32>) -> &'a [u32] {
    let all = line.data.breaks.caret_cuts();
    let start = all.partition_point(|c| *c < text.start);
    let end = all.partition_point(|c| *c <= text.end);
    &all[start..end]
}

impl LineIndex {
    pub(super) fn new(number: usize, line: &Line) -> Self {
        #[cfg(test)]
        tests::INDEX_BUILDS.with(|count| count.set(count.get() + 1));
        let geometry = LineGeometry::new(number, line, true);
        let range = line.text_range();
        let mut result = Self {
            stops: geometry.stops.expect("hit geometry retains carets"),
            visual: Vec::new(),
            segments: geometry.segments,
            source: super::source::SourceIndex::Ordered,
            selection_sorted: false,
            range: range.start as u32..range.end as u32,
            spatial: OnceLock::new(),
            combined: Vec::new(),
            combined_spatial: OnceLock::new(),
        };
        let mut fallback_positions = Vec::new();
        // Empty lines and nonpainting source at their ends still have stops.
        for (offset, affinity) in [
            (result.range.start, Affinity::Downstream),
            (result.range.end, Affinity::Upstream),
        ] {
            if !result.stops.iter().any(|s| s.position.offset == offset) {
                let nearest = result
                    .stops
                    .iter()
                    .min_by_key(|s| s.position.offset.abs_diff(offset));
                let rect = nearest.map_or(
                    LogicalRect {
                        inline_start: line
                            .fragments
                            .first()
                            .map_or(0.0, |r| r.inline_start.to_f32()),
                        inline_size: 0.0,
                        block_start: line.block_offset(),
                        block_size: line.block_size(),
                    },
                    |s| s.rect,
                );
                let position = TextPosition {
                    line: number,
                    offset,
                    affinity,
                };
                fallback_positions.push(position);
                result.stops.push(Caret { position, rect });
            }
        }
        result.stops.sort_by(|a, b| {
            a.position
                .offset
                .cmp(&b.position.offset)
                .then(affinity_key(a.position.affinity).cmp(&affinity_key(b.position.affinity)))
                .then(a.rect.inline_start.total_cmp(&b.rect.inline_start))
        });
        result
            .stops
            .dedup_by(|a, b| a.position == b.position && a.rect == b.rect);
        result.visual = (0..result.stops.len()).collect();
        result.visual.sort_by(|a, b| {
            let a_key = visual_key(&result.stops[*a]);
            let b_key = visual_key(&result.stops[*b]);
            a_key
                .0
                .total_cmp(&b_key.0)
                .then(a_key.1.total_cmp(&b_key.1))
                // Synthetic source-end stops remain available to logical
                // navigation, but a coordinate hit belongs to painted source
                // when an actual stop shares the same visual coordinate.
                .then_with(|| {
                    fallback_positions
                        .contains(&result.stops[*a].position)
                        .cmp(&fallback_positions.contains(&result.stops[*b].position))
                })
                .then(
                    affinity_key(result.stops[*a].position.affinity)
                        .cmp(&affinity_key(result.stops[*b].position.affinity)),
                )
                .then(
                    result.stops[*a]
                        .position
                        .offset
                        .cmp(&result.stops[*b].position.offset),
                )
        });
        result
            .visual
            .dedup_by(|a, b| visual_key(&result.stops[*a]) == visual_key(&result.stops[*b]));
        // Sorted, nonoverlapping spans only contribute if their closed range
        // reaches a caret on this line. Keep touching endpoint spans too.
        let first = result
            .stops
            .first()
            .map_or(result.range.start, |stop| stop.position.offset);
        let last = result
            .stops
            .last()
            .map_or(result.range.end, |stop| stop.position.offset);
        let spans = &line.data.combine_spans;
        let begin = spans.partition_point(|span| {
            #[cfg(test)]
            tests::range_visit();
            span.text.end < first
        });
        let end = spans.partition_point(|span| {
            #[cfg(test)]
            tests::range_visit();
            span.text.start <= last
        });
        for span in &spans[begin..end] {
            #[cfg(test)]
            tests::span_visit();
            let begin = result
                .stops
                .partition_point(|stop| stop.position.offset < span.text.start);
            let end = result
                .stops
                .partition_point(|stop| stop.position.offset <= span.text.end);
            let mut stops: Vec<_> = result.stops[begin..end]
                .iter()
                .enumerate()
                .filter_map(|(index, stop)| {
                    (stop.rect.block_size == 0.0 && stop.rect.inline_size > 0.0)
                        .then_some(begin + index)
                })
                .collect();
            stops.sort_by(|a, b| {
                result.stops[*a]
                    .rect
                    .block_start
                    .total_cmp(&result.stops[*b].rect.block_start)
            });
            stops.dedup_by(|a, b| {
                result.stops[*a].rect.block_start == result.stops[*b].rect.block_start
            });
            if let (Some(&first), Some(&last)) = (stops.first(), stops.last()) {
                let mut rect = result.stops[first].rect;
                let width = result.stops[last].rect.block_start - rect.block_start;
                rect.block_start -= (span.em - width) / 2.0;
                rect.block_size = span.em;
                result.combined.push(CombineHit { rect, stops });
            }
        }
        result.source = super::source::SourceIndex::new(&result.segments);
        // Ordered source queries visit a contiguous segment slice. Only this
        // order can be merged while gathering, without buffering every glyph.
        result.selection_sorted = matches!(result.source, super::source::SourceIndex::Ordered)
            && result
                .segments
                .windows(2)
                .all(|pair| super::selection::inline_order(&pair[0].rect, &pair[1].rect).is_le());
        result
    }
    fn spatial_rects(&self) -> impl Iterator<Item = (usize, LogicalRect)> {
        self.segments
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.text.is_empty() && s.from != s.to && s.rect.block_size > 0.0)
            .map(|(i, s)| (i, s.rect))
    }
    fn spatial(&self) -> &super::spatial::Tree {
        self.spatial
            .get_or_init(|| super::spatial::Tree::new(self.spatial_rects(), false))
    }
    fn combined_spatial(&self) -> &super::spatial::Tree {
        self.combined_spatial.get_or_init(|| {
            super::spatial::Tree::new(
                self.combined
                    .iter()
                    .enumerate()
                    .map(|(i, group)| (i, group.rect)),
                false,
            )
        })
    }
    pub(super) fn caret(&self, position: TextPosition) -> Option<Caret> {
        if position.offset < self.range.start || position.offset > self.range.end {
            return None;
        }
        let begin = self
            .stops
            .partition_point(|s| s.position.offset < position.offset);
        let end = self
            .stops
            .partition_point(|s| s.position.offset <= position.offset);
        let stop = if begin < end {
            self.stops[begin..end]
                .iter()
                .find(|s| s.position.affinity == position.affinity)
                .unwrap_or(&self.stops[begin])
        } else {
            match position.affinity {
                Affinity::Upstream => self.stops.get(begin.checked_sub(1)?)?,
                Affinity::Downstream => self.stops.get(begin)?,
            }
        };
        Some(*stop)
    }
    pub(super) fn hit(&self, inline: f32, block: f32) -> Option<&Caret> {
        if let Some(group) = self
            .combined_spatial()
            .containing(inline, block)
            .map(|i| &self.combined[i])
        {
            let at = group
                .stops
                .partition_point(|i| self.stops[*i].rect.block_start < block);
            let a = at
                .checked_sub(1)
                .and_then(|i| group.stops.get(i))
                .map(|i| &self.stops[*i]);
            let b = group.stops.get(at).map(|i| &self.stops[*i]);
            return match (a, b) {
                (Some(a), Some(b)) => Some(
                    if block - a.rect.block_start <= b.rect.block_start - block {
                        a
                    } else {
                        b
                    },
                ),
                (a, b) => a.or(b),
            };
        }
        let at = self
            .visual
            .partition_point(|i| self.stops[*i].rect.inline_start < inline);
        let a = at
            .checked_sub(1)
            .and_then(|i| self.visual.get(i))
            .map(|i| &self.stops[*i]);
        let b = self.visual.get(at).map(|i| &self.stops[*i]);
        match (a, b) {
            (Some(a), Some(b)) => Some(
                if inline - a.rect.inline_start <= b.rect.inline_start - inline {
                    a
                } else {
                    b
                },
            ),
            (a, b) => a.or(b),
        }
    }
    pub(super) fn inside(&self, inline: f32, block: f32) -> bool {
        self.spatial().contains(inline, block)
    }
    pub(super) fn hit_bounds(&self) -> Option<LogicalRect> {
        self.spatial.get().map_or_else(
            || super::spatial::enclosing(self.spatial_rects().map(|(_, rect)| rect)),
            super::spatial::Tree::bounds,
        )
    }
}
fn affinity_key(a: Affinity) -> u8 {
    match a {
        Affinity::Downstream => 0,
        Affinity::Upstream => 1,
    }
}

fn ligature_carets(
    run: GlyphRunView<'_>,
    glyph: u32,
    count: usize,
    natural: f32,
) -> Option<Vec<f32>> {
    use skrifa::raw::{
        TableProvider,
        tables::{gdef::CaretValue, layout::DeviceOrVariationIndex, variations::DeltaSetIndex},
        types::GlyphId,
    };
    let data = run.font_data()?;
    let font = skrifa::FontRef::from_index(data.data.as_ref(), data.index).ok()?;
    let gdef = font.gdef().ok()?;
    let list = gdef.lig_caret_list()?.ok()?;
    let index = list.coverage().ok()?.get(GlyphId::new(glyph))? as usize;
    let lig = list.lig_glyphs().get(index).ok()?;
    if lig.caret_count() as usize != count {
        return None;
    }
    let scale = run.font_size() / font.head().ok()?.units_per_em() as f32;
    let mut result = Vec::with_capacity(count);
    for value in lig.caret_values().iter() {
        let coordinate = match value.ok()? {
            CaretValue::Format1(v) => v.coordinate() as f32 * scale,
            CaretValue::Format2(_) => return None,
            CaretValue::Format3(v) => {
                let base = v.coordinate() as f32 * scale;
                if v.device_offset().is_null() {
                    base
                } else {
                    match v.device().ok()? {
                        DeviceOrVariationIndex::VariationIndex(v) => {
                            let delta = gdef.item_var_store()?.ok()?.compute_delta(
                                DeltaSetIndex {
                                    outer: v.delta_set_outer_index(),
                                    inner: v.delta_set_inner_index(),
                                },
                                run.normalized_coords(),
                            )?;
                            // Keep the previous whole-design-unit rounding;
                            // read-fonts now returns the fractional delta too.
                            base + delta.to_i32() as f32 * scale
                        }
                        DeviceOrVariationIndex::Device(v) => {
                            let ppem = run.font_size().round() as u16;
                            base + if ppem >= v.start_size() && ppem <= v.end_size() {
                                v.iter().nth((ppem - v.start_size()) as usize)? as f32
                            } else {
                                0.0
                            }
                        }
                    }
                }
            }
        };
        if !coordinate.is_finite()
            || coordinate <= 0.0
            || coordinate >= natural
            || result.last().is_some_and(|last| *last >= coordinate)
        {
            return None;
        }
        result.push(coordinate);
    }
    Some(result)
}

#[cfg(test)]
mod tests;

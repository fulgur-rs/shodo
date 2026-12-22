//! Block geometry shared by scalar candidate probes and retained output.
//! Annotation ink may overflow available leading without increasing advance.
use super::measure::{RubyFragmentMeasure, RubyMeasure};
#[cfg(test)]
use crate::geometry::WritingMode;
use crate::geometry::{LayoutUnit, Saturation};
use crate::hashing::FastMap;
use crate::limits::ledger::LimitsLedger;
use crate::limits::{LimitExceeded, LimitKind};
use crate::line::fragments::{FragmentRecord, GlyphSource, RecordKind};
use crate::paragraph::ParagraphData;
use crate::shape::ShapedRun;
use crate::style::LineHeight;
use crate::{RubyAlign, RubyPosition};
use std::ops::Range;

#[path = "geometry_index.rs"]
mod index;

#[cfg(test)]
#[path = "tests/bounds.rs"]
mod bounds_tests;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    pub(crate) top: LayoutUnit,
    pub(crate) bottom: LayoutUnit,
}
impl Bounds {
    pub(crate) fn height(self, sat: &mut Saturation) -> LayoutUnit {
        self.bottom.sub(self.top, sat).max(LayoutUnit::ZERO)
    }
    pub(crate) fn union(self, other: Self) -> Self {
        Self {
            top: self.top.min(other.top),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

pub(crate) struct Frame<'a> {
    data: &'a ParagraphData,
    records: &'a [FragmentRecord],
    runs: &'a [ShapedRun],
    baseline: LayoutUnit,
    shifts: &'a [LayoutUnit],
    pub(crate) block_size: LayoutUnit,
    boxes: FastMap<u32, usize>,
    parents: FastMap<u32, Option<u32>>,
}
impl<'a> Frame<'a> {
    pub(crate) fn new(
        data: &'a ParagraphData,
        units: Range<usize>,
        records: &'a [FragmentRecord],
        runs: &'a [ShapedRun],
        baseline: LayoutUnit,
        shifts: &'a [LayoutUnit],
        block_size: LayoutUnit,
    ) -> Self {
        let boxes = records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match r.kind {
                RecordKind::InlineBox { box_index, .. } => Some((box_index, i)),
                _ => None,
            })
            .collect();
        let units = &data.units[units];
        // Same single up-front reservation as collecting every unit.
        let mut parents = FastMap::with_capacity_and_hasher(units.len(), Default::default());
        let mut previous = None;
        for u in units {
            let parent = (u.item, u.parent_box);
            // Consecutive clusters of one item repeat the same parent. Keep
            // last-write semantics when either component changes.
            if previous != Some(parent) {
                parents.insert(u.item, u.parent_box);
                previous = Some(parent);
            }
        }
        Self {
            data,
            records,
            runs,
            baseline,
            shifts,
            block_size,
            boxes,
            parents,
        }
    }

    fn font_bounds(&self, style: u32, center: LayoutUnit, sat: &mut Saturation) -> Bounds {
        let (a, d) = font_extents(self.data, style, sat);
        Bounds {
            top: center.sub(a, sat),
            bottom: center.add(d, sat),
        }
    }

    pub(crate) fn box_content(&self, box_index: Option<u32>, sat: &mut Saturation) -> Bounds {
        let style = box_index.map_or(0, |b| self.data.boxes[b as usize].style);
        let shift = box_index
            .and_then(|b| self.boxes.get(&b))
            .map_or(LayoutUnit::ZERO, |i| self.shifts[*i]);
        self.font_bounds(style, self.baseline.add(shift, sat), sat)
    }

    pub(crate) fn column_content(
        &self,
        fragment: &RubyFragmentMeasure,
        column: usize,
        sat: &mut Saturation,
    ) -> Bounds {
        let ruby = &self.data.ruby.containers[fragment.container];
        self.box_content(
            ruby.columns[fragment.column_start + column]
                .box_index
                .or(ruby.box_index),
            sat,
        )
    }

    fn owner(&self, record: &FragmentRecord) -> Option<u32> {
        match record.kind {
            RecordKind::InlineBox { box_index, .. } => Some(box_index),
            RecordKind::Glyphs { item, .. } => self.parents.get(&item).copied().flatten(),
            RecordKind::Atomic { unit, .. } => self.data.units[unit as usize].parent_box,
            RecordKind::Anchor { .. } => None,
        }
    }

    pub(crate) fn record_bounds(&self, index: usize, sat: &mut Saturation) -> Option<Bounds> {
        let center = self.baseline.add(self.shifts[index], sat);
        let record = &self.records[index];
        let (above, below) = record_em_extents(self.data, record, self.runs, sat)
            .or_else(|| record_extents(self.data, record, self.runs, sat))?;
        Some(Bounds {
            top: center.sub(above, sat),
            bottom: center.add(below, sat),
        })
    }
}

/// Actual font-content extents in logical block coordinates, before displacement.
pub(crate) fn font_extents(
    data: &ParagraphData,
    style: u32,
    sat: &mut Saturation,
) -> (LayoutUnit, LayoutUnit) {
    let s = &data.styles[style as usize];
    let m = data.style_metrics[style as usize];
    let upright = data.style.writing_mode.is_upright(s.text_orientation);
    let (a, d) = if upright {
        upright_em_box(m.size)
    } else {
        (m.metrics.ascent, m.metrics.descent)
    };
    fixed_extents(data, a, d, sat)
}
/// Upright edges annotations stack against: the em box centered on the
/// central baseline, as Blink's `ComputeEmHeight` normalizes the typographic
/// ascent and descent to 1em around it. The line's own upright struts use
/// the taller font height instead.
fn upright_em_box(size: f32) -> (f32, f32) {
    (size / 2.0, size / 2.0)
}
pub(crate) fn fixed_extents(
    data: &ParagraphData,
    a: f32,
    d: f32,
    sat: &mut Saturation,
) -> (LayoutUnit, LayoutUnit) {
    let (a, d) = data.style.writing_mode.over_under_to_block((a, d));
    (
        LayoutUnit::from_f32_round(a, sat),
        LayoutUnit::from_f32_round(d, sat),
    )
}
pub(crate) fn record_extents(
    data: &ParagraphData,
    record: &FragmentRecord,
    runs: &[ShapedRun],
    sat: &mut Saturation,
) -> Option<(LayoutUnit, LayoutUnit)> {
    Some(match &record.kind {
        RecordKind::Glyphs {
            run, source, item, ..
        } => {
            let run = match source {
                GlyphSource::Overlay { run: Some(i), .. } => &runs[*i as usize],
                _ => &data.runs[*run as usize],
            };
            let m = run
                .instance
                .metrics
                .unwrap_or_else(|| data.fonts.metrics(run.font, run.font_size));
            let (a, d) = match run.orientation {
                crate::shape::orientation::RunOrientation::Upright => upright_em_box(run.font_size),
                crate::shape::orientation::RunOrientation::Combined => {
                    let size = data.styles[data.items[*item as usize].style as usize].font_size;
                    (size / 2.0, size / 2.0)
                }
                _ => (m.ascent, m.descent),
            };
            fixed_extents(data, a, d, sat)
        }
        RecordKind::InlineBox { box_index, .. } => {
            let b = &data.boxes[*box_index as usize];
            let (a, d) = font_extents(data, b.style, sat);
            (
                a.add(
                    LayoutUnit::from_f32_round(
                        b.edges.padding.block_start + b.edges.border.block_start,
                        sat,
                    ),
                    sat,
                ),
                d.add(
                    LayoutUnit::from_f32_round(
                        b.edges.padding.block_end + b.edges.border.block_end,
                        sat,
                    ),
                    sat,
                ),
            )
        }
        RecordKind::Atomic {
            size,
            baseline_kind,
            ..
        } => {
            let height = size.block_size + size.margins.block_start + size.margins.block_end;
            let baseline = size.baseline.unwrap_or(
                if *baseline_kind == crate::geometry::BaselineKind::Central {
                    height / 2.0
                } else {
                    height
                },
            );
            fixed_extents(data, baseline, height - baseline, sat)
        }
        RecordKind::Anchor { .. } => return None,
    })
}

/// Reserved mark outsets from the primary font edge. Before-side outsets
/// are negative, so ordinary bounds unions aggregate the outward extremes.
pub(crate) fn record_emphasis(
    data: &ParagraphData,
    record: &FragmentRecord,
    runs: &[ShapedRun],
    sat: &mut Saturation,
) -> [Option<Bounds>; 2] {
    let RecordKind::Glyphs {
        run, source, item, ..
    } = &record.kind
    else {
        return [None, None];
    };
    let style = data.items[*item as usize].style;
    let Some(mark) = data.styles[style as usize].text_emphasis else {
        return [None, None];
    };
    let run = match source {
        GlyphSource::Overlay { run: Some(i), .. } => &runs[*i as usize],
        _ => &data.runs[*run as usize],
    };
    let upright = run.orientation == crate::shape::orientation::RunOrientation::Upright;
    let metrics = data.style_metrics[style as usize];
    let (a, d) = if run.orientation == crate::shape::orientation::RunOrientation::Combined {
        let half = metrics.size / 2.0;
        let marked = half + metrics.mark_height;
        if crate::line::metrics::emphasis_over(mark.position, data.style.writing_mode) {
            (marked, half)
        } else {
            (half, marked)
        }
    } else {
        crate::line::metrics::emphasized(data, style, run.font, upright, (0.0, 0.0))
    };
    let before = crate::line::metrics::emphasis_before(mark.position, data.style.writing_mode);
    let (a, d) = fixed_extents(data, a, d, sat);
    let (primary_a, primary_d) =
        record_primary_extents(data, record, runs, sat).expect("glyph primary edges");
    if before {
        let edge = primary_a.sub(a, sat);
        [
            Some(Bounds {
                top: edge,
                bottom: edge,
            }),
            None,
        ]
    } else {
        let edge = d.sub(primary_d, sat);
        [
            None,
            Some(Bounds {
                top: edge,
                bottom: edge,
            }),
        ]
    }
}

/// Primary font edges used by emphasis painting, in logical block coordinates.
pub(crate) fn record_primary_extents(
    data: &ParagraphData,
    record: &FragmentRecord,
    runs: &[ShapedRun],
    sat: &mut Saturation,
) -> Option<(LayoutUnit, LayoutUnit)> {
    let RecordKind::Glyphs {
        run, source, item, ..
    } = &record.kind
    else {
        return None;
    };
    let run = match source {
        GlyphSource::Overlay { run: Some(i), .. } => &runs[*i as usize],
        _ => &data.runs[*run as usize],
    };
    let metrics = data.style_metrics[data.items[*item as usize].style as usize];
    let half = metrics.size / 2.0;
    let (a, d) = match run.orientation {
        crate::shape::orientation::RunOrientation::Combined => (half, half),
        // Upright text rests on the em box, as marks do (see
        // `crate::line::metrics::em_content_extents`).
        crate::shape::orientation::RunOrientation::Upright => (half, half),
        _ => metrics.ascent_descent(false),
    };
    Some(fixed_extents(data, a, d, sat))
}

/// Horizontal glyph edges of a ruby base, as [`em_extents`]. Vertical lines
/// keep the run font edges.
pub(crate) fn record_em_extents(
    data: &ParagraphData,
    record: &FragmentRecord,
    runs: &[ShapedRun],
    sat: &mut Saturation,
) -> Option<(LayoutUnit, LayoutUnit)> {
    if data.style.writing_mode != crate::geometry::WritingMode::HorizontalTb {
        return None;
    }
    em_extents(data, record, runs, sat)
}

/// Glyph edges after Blink's `ComputeEmHeight`: the used face's normalized
/// em edges rounded up to whole pixels and capped at the style's
/// primary-font edges.
fn em_extents(
    data: &ParagraphData,
    record: &FragmentRecord,
    runs: &[ShapedRun],
    sat: &mut Saturation,
) -> Option<(LayoutUnit, LayoutUnit)> {
    let RecordKind::Glyphs {
        run, source, item, ..
    } = &record.kind
    else {
        return None;
    };
    let run = match source {
        GlyphSource::Overlay { run: Some(i), .. } => &runs[*i as usize],
        _ => &data.runs[*run as usize],
    };
    let metrics = data.style_metrics[data.items[*item as usize].style as usize];
    let primary = metrics.ascent_descent(false);
    let size = run.font_size;
    let em = if run.font == metrics.font && size == metrics.size {
        metrics.em_ascent
    } else {
        crate::line::font_metrics::em_ascent(&data.fonts, run.font, size)
            .unwrap_or(metrics.em_ascent)
    };
    let a = em.ceil().min(primary.0);
    let d = (size - em).ceil().min(primary.1);
    Some(fixed_extents(data, a, d, sat))
}

/// Edges an annotation stacks against, after Blink's `ComputeEmHeight`:
/// the em edges of a glyph record and the margin box of an atomic inline.
/// Inline boxes and anchors have none.
pub(crate) fn record_stack_extents(
    data: &ParagraphData,
    record: &FragmentRecord,
    runs: &[ShapedRun],
    sat: &mut Saturation,
) -> Option<(LayoutUnit, LayoutUnit)> {
    match record.kind {
        // Typographic vertical lines, whose central baseline Blink centers
        // on the em box, keep the run font edges; sideways lines keep the
        // alphabetic baseline and its em edges.
        RecordKind::Glyphs { .. } if !data.style.writing_mode.is_typographic_vertical() => {
            em_extents(data, record, runs, sat)
        }
        RecordKind::Glyphs { .. } | RecordKind::Atomic { .. } => {
            record_extents(data, record, runs, sat)
        }
        RecordKind::InlineBox { .. } | RecordKind::Anchor { .. } => None,
    }
}

/// Emphasis mark thickness of a glyph record, before and after it in the
/// block direction: the mark font's height on the marked side, as Blink's
/// `ComputeEmphasisHeights` adds it.
pub(crate) fn record_mark_extents(
    data: &ParagraphData,
    record: &FragmentRecord,
    sat: &mut Saturation,
) -> (LayoutUnit, LayoutUnit) {
    let RecordKind::Glyphs { item, .. } = &record.kind else {
        return (LayoutUnit::ZERO, LayoutUnit::ZERO);
    };
    let style = data.items[*item as usize].style;
    let Some(mark) = data.styles[style as usize].text_emphasis else {
        return (LayoutUnit::ZERO, LayoutUnit::ZERO);
    };
    let size = data.style_metrics[style as usize].mark_height;
    if crate::line::metrics::emphasis_over(mark.position, data.style.writing_mode) {
        fixed_extents(data, size, 0.0, sat)
    } else {
        fixed_extents(data, 0.0, size, sat)
    }
}

/// Paragraph-wide range maxima for moved marks. The line's record bounds
/// tell us which sides have visible marks, but the thickness comes from
/// unit styles, independent of glyph placement and baseline shifts.
#[derive(Default)]
pub(super) struct MarkHeights(Vec<[f32; 2]>);

impl MarkHeights {
    pub(super) fn new(
        data: &ParagraphData,
        ledger: &mut LimitsLedger,
    ) -> Result<Self, LimitExceeded> {
        if !data
            .styles
            .iter()
            .any(|style| style.text_emphasis.is_some())
        {
            return Ok(Self::default());
        }
        // Reserve one leaf and one internal slot per unit, including the
        // unused slot at zero. Imported bases also have local byte limits.
        const BYTES_PER_UNIT: u64 = 2 * size_of::<[f32; 2]>() as u64;
        for units in data.units.chunk_by(|a, b| a.item == b.item) {
            ledger.item(
                units[0].item as usize,
                LimitKind::AnalysisBytes,
                (units.len() as u64).saturating_mul(BYTES_PER_UNIT),
            )?;
        }
        let n = data.units.len();
        let mut tree = vec![[0.0_f32; 2]; 2 * n];
        for (leaf, unit) in tree[n..].iter_mut().zip(&data.units) {
            let style = data.items[unit.item as usize].style as usize;
            if let Some(mark) = data.styles[style].text_emphasis {
                let before =
                    crate::line::metrics::emphasis_before(mark.position, data.style.writing_mode);
                leaf[usize::from(!before)] = data.style_metrics[style].mark_height;
            }
        }
        for i in (1..n).rev() {
            tree[i] = std::array::from_fn(|side| tree[2 * i][side].max(tree[2 * i + 1][side]));
        }
        Ok(Self(tree))
    }

    fn maximum(&self, range: &Range<usize>, side: usize) -> f32 {
        let n = self.0.len() / 2;
        if n == 0 {
            return 0.0;
        }
        let (mut left, mut right) = (n + range.start, n + range.end);
        let mut height = 0.0_f32;
        while left < right {
            #[cfg(test)]
            bounds_tests::visit();
            if left % 2 == 1 {
                height = height.max(self.0[left][side]);
                left += 1;
            }
            if right % 2 == 1 {
                right -= 1;
                height = height.max(self.0[right][side]);
            }
            left /= 2;
            right /= 2;
        }
        height
    }
}

fn mark_thickness(
    data: &ParagraphData,
    bases: &[Range<usize>],
    start: bool,
    sat: &mut Saturation,
) -> LayoutUnit {
    let thickness = bases
        .iter()
        .map(|range| data.ruby.mark_heights.maximum(range, usize::from(!start)))
        .fold(0.0_f32, f32::max);
    LayoutUnit::from_f32_round(thickness, sat)
}

/// One annotation line as the track stack sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LaneStack {
    /// Its baseline, from its block start.
    pub(crate) baseline: LayoutUnit,
    /// Em edges of its glyphs and atomic inlines, from its baseline.
    pub(crate) em: Option<Bounds>,
}

pub(crate) struct LaneBlock {
    pub(crate) block: LayoutUnit,
    pub(crate) inline_size: Option<LayoutUnit>,
}
pub(crate) struct BlockLayout {
    pub(crate) lanes: Vec<Vec<LaneBlock>>,
    pub(crate) shift: LayoutUnit,
    pub(crate) advance: LayoutUnit,
    pub(crate) emphasis_offsets: Vec<(LayoutUnit, LayoutUnit)>,
    pub(crate) annotation_edges: [Option<LayoutUnit>; 2],
}

/// Resolve line-relative sides once for both width allowances and placement.
/// Horizontal InterCharacter levels do not consume an alternating side.
pub(crate) fn level_sides(data: &ParagraphData, ruby: &super::prepare::PreparedRuby) -> Vec<bool> {
    let mut before = vec![true; ruby.levels.len()];
    let mut previous = None;
    for (i, style) in ruby.levels.iter().enumerate() {
        if super::measure::inter_character(data, *style) {
            continue;
        }
        let over = match style.position {
            RubyPosition::Under => false,
            RubyPosition::Alternate | RubyPosition::AlternateUnder => {
                previous.map_or(style.position == RubyPosition::Alternate, |p: bool| !p)
            }
            _ => true,
        };
        previous = Some(over);
        before[i] = over != data.style.writing_mode.line_over_is_block_end();
    }
    before
}

fn line_height(
    data: &ParagraphData,
    ruby: &super::prepare::PreparedRuby,
    sat: &mut Saturation,
) -> LayoutUnit {
    let style = ruby.box_index.map_or(0, |b| data.boxes[b as usize].style) as usize;
    let s = &data.styles[style];
    let m = data.style_metrics[style];
    let height = match s.line_height {
        LineHeight::Px(v) => v,
        LineHeight::Number(n) => n * s.font_size,
        LineHeight::Normal => {
            if data.style.writing_mode.is_upright(s.text_orientation) {
                m.vertical_metrics
                    .map_or(s.font_size, |v| v.ascent + v.descent + v.line_gap)
            } else {
                m.metrics.ascent + m.metrics.descent + m.metrics.line_gap
            }
        }
    };
    LayoutUnit::from_f32_ceil(height, sat)
}

pub(crate) struct Tracks {
    pub(crate) lanes: Vec<LaneBlock>,
    pub(crate) base: Bounds,
    pub(crate) whole: Bounds,
    pub(crate) contribution: Bounds,
    pub(crate) annotation_extents: (LayoutUnit, LayoutUnit),
    annotation_edges: [Option<LayoutUnit>; 2],
    /// The em edges the ruby's annotations stack out to (its base em edges
    /// without annotations). A container ruby's base em includes them, so
    /// its levels rest outside a nested ruby's readings; it moves the
    /// nested base's marks again itself.
    pub(crate) stack: Bounds,
    /// [`Self::stack`] with the base's emphasis marks moved outside the
    /// annotations. An annotation line's em includes them, so outer levels
    /// rest outside the marks of a ruby nested in a reading.
    pub(crate) marked_stack: Bounds,
}

/// The same track stack serves indexed clearance and retained child output.
///
/// As in Blink's `RubyBlockPositionCalculator`, each level rests on the em
/// edges of the content inside it (`em_base` for the first level, the outer
/// em edge of the previous level after that), and annotations widen the line
/// only where their em edges pass the ruby's own leaded box
/// (`ComputeAnnotationOverflow`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn tracks(
    data: &ParagraphData,
    ruby: &super::prepare::PreparedRuby,
    column_start: usize,
    bases: &[Range<usize>],
    lanes: &[super::measure::LaneMeasure],
    mut base: Bounds,
    em_base: Option<Bounds>,
    contents: &[Bounds],
    right_columns: &std::collections::HashMap<(usize, usize), usize>,
    stacks: &[LaneStack],
    before: &[bool],
    has_content: bool,
    original_base: Bounds,
    emphasis: [Option<Bounds>; 2],
    sat: &mut Saturation,
) -> Tracks {
    let mut selected: Vec<_> = lanes
        .iter()
        .map(|_| LaneBlock {
            block: LayoutUnit::ZERO,
            inline_size: None,
        })
        .collect();
    if !has_content {
        let empty = Bounds {
            top: LayoutUnit::ZERO,
            bottom: LayoutUnit::ZERO,
        };
        return Tracks {
            lanes: selected,
            base: empty,
            whole: empty,
            contribution: empty,
            annotation_extents: (LayoutUnit::ZERO, LayoutUnit::ZERO),
            annotation_edges: [None, None],
            stack: empty,
            marked_stack: empty,
        };
    }
    let mut stack_base = em_base.unwrap_or(base);
    // Em ascent and descent of each level, as the union of its lanes.
    let mut levels: Vec<Option<(LayoutUnit, LayoutUnit)>> = vec![None; ruby.levels.len()];
    for (i, (lane, stack)) in lanes.iter().zip(stacks).enumerate() {
        let source = &ruby.lanes[lane.lane];
        let style = ruby.levels[source.level];
        if super::measure::inter_character(data, style) {
            let columns = super::measure::local_columns(&source.columns, column_start, bases.len());
            let right = super::measure::rightmost(right_columns, &columns);
            let content = contents[right];
            let height = lane.width.max(content.height(sat));
            let centered = if style.align == RubyAlign::Start {
                LayoutUnit::ZERO
            } else {
                LayoutUnit::from_raw(content.height(sat).sub(height, sat).raw() / 2)
            };
            let top = content.top.add(centered, sat);
            selected[i] = LaneBlock {
                block: top,
                inline_size: Some(height),
            };
            let beside = Bounds {
                top,
                bottom: top.add(height, sat),
            };
            base = base.union(beside);
            stack_base = stack_base.union(beside);
        } else if let Some(em) = stack.em {
            let (a, d) = (LayoutUnit::ZERO.sub(em.top, sat), em.bottom);
            let level = &mut levels[source.level];
            *level = Some(level.map_or((a, d), |(la, ld)| (la.max(a), ld.max(d))));
        }
    }
    let mut over = stack_base.top;
    let mut under = stack_base.bottom;
    // Keep each side's stack separate: empty levels still affect the side
    // alternation, and inter-character lanes have already expanded the base.
    let mut baselines = Vec::with_capacity(levels.len());
    for (level, metrics) in levels.iter().enumerate() {
        #[cfg(test)]
        track_tests::visit();
        let (a, d) = metrics.unwrap_or((LayoutUnit::ZERO, LayoutUnit::ZERO));
        if before[level] {
            let baseline = over.sub(d, sat);
            over = baseline.sub(a, sat);
            baselines.push(baseline);
        } else {
            let baseline = under.add(a, sat);
            under = baseline.add(d, sat);
            baselines.push(baseline);
        }
    }
    for (i, (lane, stack)) in lanes.iter().zip(stacks).enumerate() {
        #[cfg(test)]
        track_tests::visit();
        if selected[i].inline_size.is_some() {
            continue;
        }
        let level = ruby.lanes[lane.lane].level;
        selected[i].block = baselines[level].sub(stack.baseline, sat);
    }
    let has_over = over < stack_base.top;
    let has_under = under > stack_base.bottom;
    let whole = Bounds {
        top: if has_over {
            over.min(base.top)
        } else {
            base.top
        },
        bottom: if has_under {
            under.max(base.bottom)
        } else {
            base.bottom
        },
    };
    let leading = line_height(data, ruby, sat)
        .sub(base.height(sat), sat)
        .max(LayoutUnit::ZERO);
    let half = LayoutUnit::from_raw(leading.raw() / 2);
    let remainder = leading.sub(half, sat);
    let mut own = Bounds {
        top: base.top.sub(half, sat),
        bottom: base.bottom.add(remainder, sat),
    };
    if has_over {
        own.top = own.top.min(over);
    }
    if has_under {
        own.bottom = own.bottom.max(under);
    }
    let annotation_extents = (
        original_base.top.sub(whole.top, sat).max(LayoutUnit::ZERO),
        whole
            .bottom
            .sub(original_base.bottom, sat)
            .max(LayoutUnit::ZERO),
    );
    let mut annotation_edges = [
        (annotation_extents.0 != LayoutUnit::ZERO).then_some(whole.top),
        (annotation_extents.1 != LayoutUnit::ZERO).then_some(whole.bottom),
    ];
    // Only the occupied side moves its marks to the outer annotation edge.
    // Independent marks are already included by the ordinary line profile.
    // Moved marks also bound the stack that an annotation line occupies.
    let stack = Bounds {
        top: over,
        bottom: under,
    };
    let mut marked_stack = Bounds {
        top: over,
        bottom: under,
    };
    if annotation_extents.0 != LayoutUnit::ZERO && emphasis[0].is_some() {
        let edge = whole.top.sub(mark_thickness(data, bases, true, sat), sat);
        annotation_edges[0] = Some(edge);
        let edge = Bounds {
            top: edge,
            bottom: edge,
        };
        own = own.union(edge);
        marked_stack = marked_stack.union(edge);
    }
    if annotation_extents.1 != LayoutUnit::ZERO && emphasis[1].is_some() {
        let edge = whole
            .bottom
            .add(mark_thickness(data, bases, false, sat), sat);
        annotation_edges[1] = Some(edge);
        let edge = Bounds {
            top: edge,
            bottom: edge,
        };
        own = own.union(edge);
        marked_stack = marked_stack.union(edge);
    }
    Tracks {
        lanes: selected,
        base,
        whole,
        contribution: own,
        annotation_extents,
        annotation_edges,
        stack,
        marked_stack,
    }
}

/// `stacks` describe the retained child lines of each fragment's lanes.
pub(crate) fn layout(
    frame: &Frame<'_>,
    measure: &RubyMeasure,
    stacks: &[Vec<LaneStack>],
    sat: &mut Saturation,
) -> BlockLayout {
    let data = frame.data;
    let mut lanes = Vec::with_capacity(measure.fragments.len());
    let mut offsets = Vec::new();
    let mut annotation_edges: [Option<LayoutUnit>; 2] = [None, None];
    let bounds = index::RecordBounds::new(frame, sat);
    let mut whole = index::CompletedBounds::default();
    let mut contribution = Bounds {
        top: LayoutUnit::ZERO,
        bottom: frame.block_size,
    };
    for (fragment, stacks) in measure.fragments.iter().zip(stacks) {
        let ruby = &data.ruby.containers[fragment.container];
        let mut base: Option<Bounds> = None;
        // The measured em edges, so that retained layout and line probes
        // stack on the same edges.
        let mut em = fragment.em.map(|em| Bounds {
            top: frame.baseline.add(em.top, sat),
            bottom: frame.baseline.add(em.bottom, sat),
        });
        for (i, units) in fragment.bases.iter().enumerate() {
            if units.is_empty() {
                continue;
            }
            let mut area = frame.column_content(fragment, i, sat);
            if let Some(other) = bounds.column(
                frame,
                ruby.columns[fragment.column_start + i].box_index,
                units,
            ) {
                area = area.union(other);
            }
            base = Some(base.map_or(area, |b| b.union(area)));
        }
        let mut base = base.unwrap_or_else(|| frame.box_content(ruby.box_index, sat));
        let original_base = base;
        let emphasis = bounds.emphasis(frame, &fragment.units);
        if fragment.has_content
            && let Some((children, stack)) = whole.take_children(&fragment.units)
        {
            base = base.union(children);
            em = em.map(|e| e.union(stack));
        }
        let contents: Vec<_> = (0..fragment.bases.len())
            .map(|i| frame.column_content(fragment, i, sat))
            .collect();
        let sides = if fragment.has_content {
            level_sides(data, ruby)
        } else {
            Vec::new()
        };
        let result = tracks(
            data,
            ruby,
            fragment.column_start,
            &fragment.bases,
            &fragment.lanes,
            base,
            em,
            &contents,
            &fragment.right_columns,
            stacks,
            &sides,
            fragment.has_content,
            original_base,
            emphasis,
            sat,
        );
        if fragment.has_content {
            whole.insert(
                fragment.units.clone(),
                fragment.container,
                result.whole,
                result.stack,
            );
            contribution = contribution.union(result.contribution);
            for (side, edge) in result.annotation_edges.into_iter().enumerate() {
                if let Some(edge) = edge {
                    annotation_edges[side] = Some(annotation_edges[side].map_or(edge, |old| {
                        if side == 0 {
                            old.min(edge)
                        } else {
                            old.max(edge)
                        }
                    }));
                }
            }
        }
        if emphasis.iter().any(Option::is_some) {
            offsets.push((
                fragment.units.clone(),
                [
                    (result.annotation_extents.0 != LayoutUnit::ZERO).then_some(result.whole.top),
                    (result.annotation_extents.1 != LayoutUnit::ZERO)
                        .then_some(result.whole.bottom),
                ],
            ));
        }
        lanes.push(result.lanes);
    }
    BlockLayout {
        lanes,
        shift: LayoutUnit::ZERO.sub(contribution.top, sat),
        advance: contribution.height(sat),
        emphasis_offsets: index::emphasis_offsets(frame, offsets, sat),
        annotation_edges,
    }
}

#[cfg(test)]
#[path = "tests/tracks.rs"]
mod track_tests;

//! Materialize each accepted source lane once, then use shared block geometry.
use super::align::AnnotationAlign;
use super::geometry::Frame;
use super::measure::RubyMeasure;
use crate::geometry::{Direction, LayoutUnit, Saturation};
use crate::hashing::FastMap;
use crate::output::ruby::RubyAnnotationRecord;
use crate::paragraph::ParagraphData;
use crate::{AtomicSizes, LayoutContext, Line, RubyTransform};
use std::ops::Range;

fn span_width(
    fragment: &super::measure::RubyFragmentMeasure,
    columns: &Range<usize>,
    sat: &mut Saturation,
) -> LayoutUnit {
    let base = columns.clone().fold(LayoutUnit::ZERO, |w, i| {
        w.add(fragment.base_columns[i], sat)
    });
    base.add(
        super::measure::internal_cross(
            &fragment.right_columns,
            &fragment.cross_columns,
            columns,
            sat,
        ),
        sat,
    )
}

fn span_origin(origins: &[f32], columns: &Range<usize>) -> f32 {
    columns
        .clone()
        .map(|i| origins[i])
        .min_by(f32::total_cmp)
        .unwrap_or(0.0)
}

pub(crate) fn format(
    data: &ParagraphData,
    measure: &RubyMeasure,
    line: &mut Line,
    atomics: &AtomicSizes,
    external: Option<crate::ExternalLineMetrics>,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> [Option<LayoutUnit>; 2] {
    let box_origins: FastMap<_, _> = line
        .fragments
        .iter()
        .filter_map(|r| match r.kind {
            crate::line::fragments::RecordKind::InlineBox { box_index, .. } => {
                Some((box_index, r.inline_start.to_f32()))
            }
            _ => None,
        })
        .collect();
    let frame = Frame::new(
        data,
        line.units.start as usize..line.units.end as usize,
        &line.fragments,
        &line.overlay_runs,
        line.baseline,
        &line.block_shifts,
        line.block_size,
    );
    let mut retained = Vec::with_capacity(measure.fragments.len());
    let mut heights = Vec::with_capacity(measure.fragments.len());
    for fragment in &measure.fragments {
        let ruby = &data.ruby.containers[fragment.container];
        let mut origins = Vec::with_capacity(fragment.bases.len());
        let mut fallback = ruby
            .box_index
            .and_then(|b| box_origins.get(&b).copied())
            .unwrap_or_else(|| {
                line.fragments
                    .first()
                    .map_or(0.0, |r| r.inline_start.to_f32())
            });
        let rtl = line.used_direction() == Direction::Rtl;
        for (i, (column, selected)) in ruby.columns
            [fragment.column_start..fragment.column_start + fragment.bases.len()]
            .iter()
            .zip(&fragment.bases)
            .enumerate()
        {
            let raw_origin = column
                .box_index
                .and_then(|b| box_origins.get(&b).copied())
                .unwrap_or(fallback);
            let content_origin = raw_origin
                + if rtl {
                    fragment.cross_columns[i].to_f32()
                } else {
                    0.0
                };
            origins.push(content_origin);
            if !selected.is_empty() {
                fallback = raw_origin + fragment.columns[i].to_f32();
            }
        }
        let mut merged = FastMap::default();
        let mut merged_gaps = Vec::new();
        let mut level_lanes = vec![Vec::new(); ruby.levels.len()];
        for lane in &fragment.lanes {
            level_lanes[ruby.lanes[lane.lane].level].push(lane);
        }
        for (level, style) in ruby.levels.iter().enumerate() {
            if !super::measure::merging(data, *style) {
                continue;
            }
            let lanes = &mut level_lanes[level];
            lanes.sort_by(|a, b| {
                let a = fragment.local_columns(&ruby.lanes[a.lane].columns);
                let b = fragment.local_columns(&ruby.lanes[b.lane].columns);
                span_origin(&origins, &a).total_cmp(&span_origin(&origins, &b))
            });
            let natural = lanes
                .iter()
                .fold(LayoutUnit::ZERO, |w, l| w.add(l.width, sat));
            let columns = 0..fragment.bases.len();
            let overhang = fragment.level_overhang[level];
            let width = span_width(fragment, &columns, sat)
                .add(overhang.0, sat)
                .add(overhang.1, sat);
            let counts: Vec<_> = lanes
                .iter()
                .map(|l| super::align::count(&ruby.lanes[l.lane].paragraph.data, l.units.clone()))
                .collect();
            let gap_start = merged_gaps.len();
            super::align::append_gaps(
                style.align,
                counts.iter().sum(),
                width.sub(natural, sat).max(LayoutUnit::ZERO),
                &mut merged_gaps,
            );
            let mut pen = span_origin(&origins, &columns) - overhang.0.to_f32();
            let mut cursor = gap_start;
            for (lane, count) in lanes.iter().zip(counts) {
                let slice = cursor..cursor + count;
                cursor += count;
                let width = merged_gaps[slice.clone()]
                    .iter()
                    .fold(lane.width, |w, (before, after)| {
                        w.add(*before, sat).add(*after, sat)
                    });
                merged.insert(lane.lane, (pen, width.to_f32(), slice));
                pen += width.to_f32();
            }
        }
        let mut children = Vec::with_capacity(fragment.lanes.len());
        let mut child_heights = Vec::with_capacity(fragment.lanes.len());
        let mut cross_used = vec![LayoutUnit::ZERO; fragment.bases.len()];
        for measured in &fragment.lanes {
            let lane = &ruby.lanes[measured.lane];
            let style = ruby.levels[lane.level];
            let columns = fragment.local_columns(&lane.columns);
            let cross = super::measure::inter_character(data, style);
            let right = super::measure::rightmost(&fragment.right_columns, &columns);
            let (origin, width, alignment) = if cross {
                let base = frame.column_content(fragment, right, sat);
                (
                    origins[right],
                    measured.width.max(base.height(sat)).to_f32(),
                    AnnotationAlign::Policy(style.align),
                )
            } else {
                let width = span_width(fragment, &columns, sat)
                    .add(measured.overhang.0, sat)
                    .add(measured.overhang.1, sat)
                    .to_f32();
                merged.remove(&measured.lane).map_or_else(
                    || {
                        (
                            span_origin(&origins, &columns) - measured.overhang.0.to_f32(),
                            width,
                            AnnotationAlign::Policy(style.align),
                        )
                    },
                    |(origin, width, gaps)| {
                        (origin, width, AnnotationAlign::Gaps(&merged_gaps[gaps]))
                    },
                )
            };
            let child =
                lane.paragraph
                    .ruby_line(cx, measured.units.clone(), width, atomics, alignment);
            let child_height = child.block_size;
            // The measured em edges, placed by the retained line's baseline.
            child_heights.push(super::geometry::LaneStack {
                baseline: child.baseline,
                em: measured.stack.em,
            });
            let inline = if cross {
                let prior = cross_used[right];
                cross_used[right] = prior.add(child_height, sat);
                if rtl {
                    origin - prior.to_f32() - child_height.to_f32()
                } else {
                    origin
                        + fragment.base_columns[right].to_f32()
                        + prior.to_f32()
                        + child_height.to_f32()
                }
            } else {
                origin + (width - child.inline_size()) / 2.0
            };
            let base_text = columns
                .clone()
                .flat_map(|i| fragment.bases[i].clone())
                .fold(None, |range, i| {
                    let text = &data.units[i].text;
                    Some(
                        range.map_or(text.start as usize..text.end as usize, |r: Range<usize>| {
                            r.start.min(text.start as usize)..r.end.max(text.end as usize)
                        }),
                    )
                })
                .unwrap_or(0..0);
            let transform = if cross {
                RubyTransform {
                    inline_inline: 0.0,
                    inline_block: if rtl { 1.0 } else { -1.0 },
                    block_inline: if child.used_direction() == Direction::Ltr {
                        1.0
                    } else {
                        -1.0
                    },
                    block_block: 0.0,
                    inline_offset: inline,
                    block_offset: 0.0,
                }
            } else {
                let reversed = child.used_direction() != line.used_direction();
                RubyTransform {
                    inline_inline: if reversed { -1.0 } else { 1.0 },
                    inline_block: 0.0,
                    block_inline: 0.0,
                    block_block: 1.0,
                    inline_offset: inline + if reversed { child.inline_size() } else { 0.0 },
                    block_offset: 0.0,
                }
            };
            children.push(RubyAnnotationRecord {
                container: ruby.node,
                base_nodes: columns
                    .filter_map(|i| ruby.columns[fragment.column_start + i].node)
                    .collect(),
                node: lane.node,
                level: lane.level,
                base_text,
                paragraph: lane.paragraph.clone(),
                transform,
                line: child,
                visibility: lane.visibility,
            });
        }
        retained.push(children);
        heights.push(child_heights);
    }
    let frame = if line.empty
        && external.is_some()
        && retained.iter().flatten().any(|child| {
            child.visibility == super::RubyVisibility::Visible && !child.line.is_empty()
        }) {
        // A visible reading can make an otherwise empty base line nonempty.
        // Recompute only the parent profiles, using the already retained child
        // lines to establish visibility before external sizing and ruby layout.
        drop(frame);
        line.measure_metrics(external, true, sat);
        Frame::new(
            data,
            line.units.start as usize..line.units.end as usize,
            &line.fragments,
            &line.overlay_runs,
            line.baseline,
            &line.block_shifts,
            line.block_size,
        )
    } else {
        frame
    };
    let layout = super::geometry::layout(&frame, measure, &heights, sat);
    line.extras.emphasis_offsets = layout.emphasis_offsets;
    let mut annotations = Vec::new();
    for (children, blocks) in retained.into_iter().zip(layout.lanes) {
        for (mut child, block) in children.into_iter().zip(blocks) {
            let reverse_inline =
                block.inline_size.is_some() && child.line.used_direction() == Direction::Rtl;
            child.transform.block_offset = block.block.add(layout.shift, sat).to_f32()
                + if reverse_inline {
                    child.line.inline_size()
                } else {
                    0.0
                };
            annotations.push(child);
        }
    }
    line.baseline = line.baseline.add(layout.shift, sat);
    for combination in &mut line.extras.combinations {
        combination.square.block_start += layout.shift.to_f32();
    }
    line.annotation_geometry.start = line.annotation_geometry.start.add(layout.shift, sat);
    line.annotation_geometry.end = line.annotation_geometry.end.add(layout.shift, sat);
    line.block_size = layout.advance;
    if annotations
        .iter()
        .any(|a| a.visibility == super::RubyVisibility::Visible && !a.line.is_empty())
    {
        line.empty = false;
    }
    line.extras.ruby = annotations;
    layout
        .annotation_edges
        .map(|edge| edge.map(|edge| edge.add(layout.shift, sat)))
}

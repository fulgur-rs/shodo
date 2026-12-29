//! Typographic character costs shared by scanning and selected placement.
mod storage;
use super::spacing_summary::{Cursor, Edge, Kind, Summary};
use crate::analysis::units::UnitKind;
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::ParagraphData;
use crate::sorted::partition;
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, Script},
};
pub(crate) use storage::Summaries;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UnitSpacing {
    pub(crate) word: LayoutUnit,
    /// Visible end for a discretionary hyphen at the cut after this unit.
    /// Set after first-line and ruby coordination finalize break classes.
    pub(super) hyphen_end: Option<std::num::NonZeroU32>,
    /// Last storage piece of the same source grapheme. Mark-only pieces may
    /// be split into another run when a shaping resource budget is small.
    pub(crate) tail: usize,
}

pub(crate) fn word_separator(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\u{a0}' | '\u{1361}' | '\u{10100}' | '\u{10101}' | '\u{1039f}' | '\u{1091f}'
    )
}

/// A letter of a cursive script, whose joined letters take no letter
/// spacing or justification gaps between them.
fn is_cursive_letter(ch: char, gc: GeneralCategory) -> bool {
    !ch.is_ascii()
        && matches!(
            CodePointMapData::<Script>::new().get(ch),
            Script::Arabic
                | Script::HanifiRohingya
                | Script::Mandaic
                | Script::Mongolian
                | Script::Nko
                | Script::PhagsPa
                | Script::Syriac
        )
        && matches!(
            gc,
            GeneralCategory::UppercaseLetter
                | GeneralCategory::LowercaseLetter
                | GeneralCategory::TitlecaseLetter
                | GeneralCategory::ModifierLetter
                | GeneralCategory::OtherLetter
        )
}

// Units and their source characters often share the same letter spacing.
// Reuse only warning-free conversions within this build. Both signed zeros
// map to zero, and NaN never hits.
fn tracking_raw(spacing: f32, sat: &mut Saturation, last: &mut (f32, i32)) -> i32 {
    if spacing == last.0 {
        return last.1;
    }
    let before = *sat;
    let raw = LayoutUnit::from_f32_round(spacing, sat).raw();
    if *sat == before {
        *last = (spacing, raw);
    }
    raw
}

pub(crate) fn build(
    data: &ParagraphData,
    sat: &mut Saturation,
) -> (Vec<UnitSpacing>, Summaries, Vec<super::autospace::Gap>) {
    let category = CodePointMapData::<GeneralCategory>::new();
    let mut summaries = Summaries::with_capacity(data.units.len());
    let mut previous_text = None;
    let mut gaps = Vec::new();
    // Resolve each language tag once. Keep small style tables on the stack
    // and use the same indexed lookup for paragraphs with more styles.
    let mut inline = [false; 16];
    let mut heap;
    let chinese = if let Some(flags) = inline.get_mut(..data.styles.len()) {
        flags
    } else {
        heap = vec![false; data.styles.len()];
        &mut heap[..]
    };
    for (flag, style) in chinese.iter_mut().zip(data.styles.iter()) {
        *flag = super::autospace::chinese(style.lang.as_deref());
    }
    // `data.units` and each unit's `typographic_starts` sub-range advance
    // `offset` monotonically, so `item_cursor` tracks
    // `partition_point(|item| item.text.end <= offset)` instead of
    // re-searching `data.items` from the start for every character.
    let mut item_cursor = 0usize;
    let starts = data.breaks.typographic_starts();
    let mut cursor = 0;
    let mut last_tracking = (0.0, 0);
    let mut result: Vec<_> = data
        .units
        .iter()
        .enumerate()
        .map(|(index, unit)| {
            let style = &data.styles[data.items[unit.item as usize].style as usize];
            let tracking = tracking_raw(style.letter_spacing, sat, &mut last_tracking);
            let mut summary = Summary::default();
            let mut value = UnitSpacing {
                tail: index,
                ..Default::default()
            };
            if let Some(combine) = unit.combine {
                let span = &data.combine_spans[combine as usize];
                if index == span.units.start {
                    summary = Summary::leaf(
                        Edge {
                            tracking,
                            kind: Kind::Atomic,
                            unit: index as u32,
                            box_node: data.spacing_tree.item_node(unit.item as usize),
                            ..Default::default()
                        },
                        Some(data),
                    );
                }
                previous_text = Some(unit.text.clone());
                summaries.push(summary);
                return value;
            }
            match unit.kind {
                UnitKind::Cluster { .. } => {
                    if previous_text.as_ref() == Some(&unit.text) {
                        summaries.push(summary);
                        return value;
                    }
                    previous_text = Some(unit.text.clone());
                    let start = partition(starts, &mut cursor, |g| g < unit.text.start);
                    let end = partition(starts, &mut cursor, |g| g < unit.text.end);
                    for (character, &offset) in starts[start..end]
                        .iter()
                        .enumerate()
                    {
                        let Some(ch) = data.text[offset as usize..].chars().next() else {
                            continue;
                        };
                        if ch == '\u{200b}' {
                            // U+200B stays zero-width and transparent to
                            // tracking, but separates its neighbors for
                            // text-autospace (WPT text-autospace-no-001).
                            if summary.last.is_none() {
                                summary.autospace_before = true;
                            }
                            summary.autospace_after = true;
                            continue;
                        }
                        let gc = category.get(ch);
                        if matches!(
                            gc,
                            GeneralCategory::Format | GeneralCategory::Control
                        ) {
                            continue;
                        }
                        let cursive = is_cursive_letter(ch, gc);
                        // A resource-limited cluster can span source items and
                        // inline markers; ownership comes from the character,
                        // not the cluster's first shaping slice.
                        while item_cursor < data.items.len()
                            && data.items[item_cursor].text.end <= offset
                        {
                            item_cursor += 1;
                        }
                        let source = item_cursor;
                        debug_assert_eq!(
                            source,
                            data.items.partition_point(|item| item.text.end <= offset),
                            "item_cursor must track partition_point(|item| item.text.end <= offset); \
                             data.items is not text-ascending"
                        );
                        let style_index = data.items[source].style as usize;
                        let style = &data.styles[style_index];
                        let edge = Edge {
                            tracking: tracking_raw(style.letter_spacing, sat, &mut last_tracking),
                            kind: if cursive { Kind::Cursive } else { Kind::Text },
                            unit: index as u32,
                            box_node: data.spacing_tree.item_node(source),
                            class: super::autospace::classify(
                                ch,
                                gc,
                                data.style.writing_mode,
                                style.text_orientation,
                                chinese[style_index],
                            ),
                            punct: (start + character) as u32,
                        };
                        if let Some(previous) = summary.last {
                            let amount = super::autospace::gap(
                                data,
                                previous,
                                edge,
                                summary.autospace_after,
                            );
                            if amount != 0 {
                                gaps.push(super::autospace::Gap {
                                    assigned: index as u32,
                                    owner: super::autospace::owner(data, previous, edge),
                                    amount: super::spacing_summary::raw(amount, sat),
                                });
                            }
                        }
                        let leaf = Summary::leaf(edge, Some(data));
                        summary = if character == 0 {
                            leaf
                        } else {
                            summary.join(leaf, Some(data))
                        };
                        if word_separator(ch) {
                            let used = style
                                .used_word_spacing(data.style_metrics[style_index].space);
                            value.word = value
                                .word
                                .add(LayoutUnit::from_f32_round(used, sat), sat);
                        }
                    }
                }
                UnitKind::Atomic { .. } => {
                    summary = Summary::leaf(
                        Edge {
                            tracking,
                            kind: Kind::Atomic,
                            unit: index as u32,
                            ..Default::default()
                        },
                        Some(data),
                    )
                }
                UnitKind::Tab | UnitKind::ForcedBreak | UnitKind::BlockInInline { .. } => {
                    summary = Summary::leaf(
                        Edge {
                            tracking: 0,
                            kind: Kind::Barrier,
                            unit: index as u32,
                            ..Default::default()
                        },
                        Some(data),
                    )
                }
                UnitKind::Open { box_index } | UnitKind::Close { box_index }
                    if !data.spacing_tree.has_content(box_index as usize + 1) =>
                {
                    let edges = data.boxes[box_index as usize].edges;
                    let parts = if matches!(unit.kind, UnitKind::Open { .. }) {
                        [
                            edges.margin.inline_start,
                            edges.border.inline_start,
                            edges.padding.inline_start,
                        ]
                    } else {
                        [
                            edges.margin.inline_end,
                            edges.border.inline_end,
                            edges.padding.inline_end,
                        ]
                    };
                    if parts.iter().any(|v| *v != 0.0) {
                        summary = Summary::barrier();
                    }
                }
                UnitKind::Open { box_index } | UnitKind::Close { box_index } => {
                    let edges = data.boxes[box_index as usize].edges;
                    let (border, padding) = if matches!(unit.kind, UnitKind::Open { .. }) {
                        (edges.border.inline_start, edges.padding.inline_start)
                    } else {
                        (edges.border.inline_end, edges.padding.inline_end)
                    };
                    if border != 0.0 || padding != 0.0 {
                        // Nonempty inline boundaries are checked physically
                        // by the indexed tree for inter-character spacing.
                        // Record their presence separately for line edges.
                        summary.hang_before = true;
                        summary.hang_after = true;
                    }
                }
                _ => {}
            }
            summaries.push(summary);
            value
        })
        .collect();
    let mut owner: Option<(usize, usize)> = None;
    let mut cursor = 0;
    for (i, unit) in data.units.iter().enumerate() {
        if !matches!(unit.kind, UnitKind::Cluster { .. }) {
            continue;
        }
        if let Some((first, end)) = owner
            && end == partition(starts, &mut cursor, |g| g <= unit.text.start)
        {
            result[first].tail = i;
        } else {
            owner = Some((i, partition(starts, &mut cursor, |g| g < unit.text.end)));
        }
    }
    for span in &data.combine_spans {
        if !span.units.is_empty() {
            result[span.units.start].tail = span.units.end - 1;
        }
    }
    (result, summaries, gaps)
}

pub(crate) fn needed(data: &ParagraphData) -> bool {
    !data.autospace_spaces.is_empty()
        || !data.styles.iter().all(|s| {
            #[cfg(test)]
            data.spacing_setup_visits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            s.letter_spacing == 0.0 && s.word_spacing == 0.0 && s.word_spacing_percent == 0.0
        })
        || data.unit_spacing.iter().enumerate().any(|(index, _)| {
            #[cfg(test)]
            data.spacing_setup_visits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let summary = data.spacing_summaries.get(index);
            summary.cost != 0
                || [summary.first, summary.last]
                    .into_iter()
                    .flatten()
                    .any(|e| {
                        let p = e.punctuation(data);
                        e.class == super::autospace::Class::Ideograph
                            || p.trim != crate::style::TextSpacingTrim::SpaceAll
                                && (p.left != LayoutUnit::ZERO || p.right != LayoutUnit::ZERO)
                    })
        })
}

pub(crate) fn last_content(data: &ParagraphData) -> Option<usize> {
    data.unit_spacing
        .iter()
        .enumerate()
        .rposition(|(index, _)| {
            data.spacing_summaries
                .get(index)
                .last
                .is_some_and(|e| e.kind != Kind::Barrier)
        })
}

pub(super) fn push(data: &ParagraphData, cursor: &mut Cursor, index: usize) {
    let level = spacing_level(data, index);
    // `needed` proves there is no boundary contribution between this
    // dataset's edges. First-line intrinsic sizing can carry earlier edges
    // into the normal dataset, so it must keep general composition.
    if !data.needs_spacing
        && data.first_line.is_none()
        && data.spacing_summaries.push_neutral(index, level, cursor)
    {
        return;
    }
    cursor.push(level, data.spacing_summaries.get(index), Some(data));
}

/// Bidi level a unit's spacing is resolved at: an uncombined tab takes the
/// paragraph level.
pub(super) fn spacing_level(data: &ParagraphData, index: usize) -> u8 {
    let unit = &data.units[index];
    if matches!(unit.kind, UnitKind::Tab) && unit.combine.is_none() {
        data.base_level
    } else {
        unit.level
    }
}

#[cfg(test)]
fn push_summary(data: &ParagraphData, cursor: &mut Cursor, index: usize, summary: Summary) {
    cursor.push(spacing_level(data, index), summary, Some(data));
}

/// A typographic edge's kind and source offset.
type JustificationEdge = (Kind, u32);

/// Legal typographic starts in a final shaping cluster. Keeping source cuts
/// excludes combining continuations and indivisible transform expansions.
pub(super) fn justification_metadata(
    data: &ParagraphData,
    text: std::ops::Range<u32>,
    visible_hyphen: Option<u32>,
) -> (usize, Option<JustificationEdge>, Option<JustificationEdge>) {
    if text.start >= text.end {
        return (0, None, None);
    }
    if let Some(span) = data.combine_at_text(text.start) {
        return (
            0,
            Some((Kind::Atomic, span.text.start)),
            Some((Kind::Atomic, span.text.end - 1)),
        );
    }
    let category = CodePointMapData::<GeneralCategory>::new();
    let cuts = data.breaks.caret_cuts();
    let begin = cuts.partition_point(|c| *c < text.start);
    let end = cuts.partition_point(|c| *c < text.end);
    let (mut count, mut first, mut last) = (0, None, None);
    for &offset in &cuts[begin..end] {
        let Some(ch) = data.text[offset as usize..].chars().next() else {
            continue;
        };
        let gc = category.get(ch);
        if matches!(gc, GeneralCategory::Format | GeneralCategory::Control)
            && visible_hyphen != Some(offset)
        {
            continue;
        }
        let cursive = is_cursive_letter(ch, gc);
        let kind = if cursive { Kind::Cursive } else { Kind::Text };
        if let Some((previous, previous_offset)) = last
            && !(previous == Kind::Cursive && kind == Kind::Cursive)
            && super::punctuation::justify_boundary(data, previous_offset, offset)
        {
            count += 1;
        }
        first.get_or_insert((kind, offset));
        last = Some((kind, offset));
    }
    (count, first, last)
}

pub(super) fn hyphen_summary<'a>(
    data: &'a ParagraphData,
    cursor: &Cursor<'a>,
    index: usize,
    end: usize,
    sat: &mut Saturation,
) -> Summary {
    let mut cursor = cursor.clone();
    let after = index + 1;
    let index = super::cut_before_pulled(data, 0, index + 1).unwrap_or(index);
    cursor.push(
        data.units[index].level,
        hyphen_leaf(data, index, sat),
        Some(data),
    );
    // The visible hyphen belongs inside its bidi/inline boundaries. Append
    // the pulled closing units only after inserting it, as materialization does.
    for at in after..end {
        push(data, &mut cursor, at);
    }
    cursor.summary(Some(data))
}

pub(super) fn hyphen_leaf(data: &ParagraphData, index: usize, sat: &mut Saturation) -> Summary {
    let unit = &data.units[index];
    let offset = data.text[unit.text.start as usize..unit.text.end as usize]
        .char_indices()
        .next_back()
        .filter(|(_, ch)| *ch == '\u{ad}')
        .map_or(unit.text.start, |(relative, _)| {
            unit.text.start + relative as u32
        });
    let end = data.items.partition_point(|item| item.text.start <= offset);
    let source = data.items[..end]
        .iter()
        .rev()
        .find(|item| item.text.contains(&offset))
        .unwrap_or(&data.items[unit.item as usize]);
    let style = &data.styles[source.style as usize];
    Summary::leaf(
        Edge {
            tracking: LayoutUnit::from_f32_round(style.letter_spacing, sat).raw(),
            kind: Kind::Text,
            unit: index as u32,
            ..Default::default()
        },
        Some(data),
    )
}

// Removal can leave SHY inside its preceding cluster. Its visible edge
// contributes tracking in addition to that cluster's ordinary text edges.
pub(super) fn hyphen_unit_summary(
    data: &ParagraphData,
    index: usize,
    sat: &mut Saturation,
) -> Summary {
    data.spacing_summaries
        .get(index)
        .join(hyphen_leaf(data, index, sat), Some(data))
}

fn visible_summary(
    data: &ParagraphData,
    index: usize,
    visible_hyphen: Option<u32>,
    sat: &mut Saturation,
) -> Summary {
    let unit = &data.units[index];
    let summary = data.spacing_summaries.get(index);
    if visible_hyphen.is_some_and(|offset| {
        unit.text.contains(&offset) && data.text[offset as usize..].starts_with('\u{ad}')
    }) {
        hyphen_unit_summary(data, index, sat)
    } else {
        summary
    }
}

#[cfg(test)]
pub(super) fn width(
    data: &ParagraphData,
    start: usize,
    end: usize,
    visible_hyphen: Option<u32>,
    sat: &mut Saturation,
) -> LayoutUnit {
    let mut cursor = Cursor::default();
    for i in start..end {
        if visible_hyphen.is_some() {
            push_summary(
                data,
                &mut cursor,
                i,
                visible_summary(data, i, visible_hyphen, sat),
            );
        } else {
            push(data, &mut cursor, i);
        }
    }
    cursor.summary(Some(data)).width(sat)
}

// Build appends internal gaps in unit order, including multiple gaps for
// a single cluster. Select the logical line before visual reordering.
fn internal_gaps(
    gaps: &[super::autospace::Gap],
    start: usize,
    end: usize,
) -> &[super::autospace::Gap] {
    let first = gaps.partition_point(|gap| (gap.assigned as usize) < start);
    let rest = &gaps[first..];
    &rest[..rest.partition_point(|gap| (gap.assigned as usize) < end)]
}

/// Return visual indices from inline-start. A run at the base level
/// stays in logical order: the two reversals cancel for RTL. L1 resets
/// trailing whitespace to that level, so only reorder the content prefix.
fn visual_indices(
    range: std::ops::Range<usize>,
    trailing: usize,
    base: u8,
    level: impl Fn(usize) -> u8,
) -> impl Iterator<Item = usize> {
    let content = range.start..trailing;
    let order = if content.clone().all(|i| level(i) == base) {
        Vec::new()
    } else {
        let levels: Vec<_> = content
            .map(|i| unicode_bidi::Level::new(level(i)).unwrap())
            .collect();
        let mut order = unicode_bidi::BidiInfo::reorder_visual(&levels);
        if base % 2 == 1 {
            order.reverse();
        }
        order
    };
    (0..range.len()).map(move |i| range.start + order.get(i).copied().unwrap_or(i))
}

/// Allocate gaps only after one visual reorder of the selected line.
/// Before-pens belong to RTL clusters so added advance never moves their ink
/// away from attached marks or introduces spacing at the visual line edge.
pub(super) fn apply(
    data: &ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    sat: &mut Saturation,
) {
    if !data.needs_spacing {
        return;
    }
    let mut leading: Vec<_> = data.unit_spacing[start..scan.end]
        .iter()
        .map(|u| u.word.div_i32(2))
        .collect();
    let visible = scan
        .overlays
        .iter()
        .find_map(|w| w.hyphen.as_ref().map(|t| t.start));
    // Ordinary lines can read the paragraph summaries directly in both
    // passes. Save visible hyphen summaries so resolving them only charges
    // saturation once, in logical order.
    let mut metadata = visible.map(|_| Vec::with_capacity(scan.end - start));
    if !data.internal_autospace_gaps.is_empty() {
        scan.autospace_gaps.extend_from_slice(internal_gaps(
            &data.internal_autospace_gaps,
            start,
            scan.end,
        ));
    }
    let mut all_base = true;
    for (k, unit) in data.units[start..scan.end].iter().enumerate() {
        all_base &= unit.level == data.base_level;
        let tail = data.unit_spacing[start + k].tail.min(scan.end - 1);
        if tail > start + k {
            let after = data.unit_spacing[start + k].word.sub(leading[k], sat);
            scan.widths[k] = scan.widths[k].sub(after, sat);
            scan.widths[tail - start] = scan.widths[tail - start].add(after, sat);
        }
        let (cost, first) = if let Some(metadata) = &mut metadata {
            let summary = visible_summary(data, start + k, visible, sat);
            metadata.push(summary);
            (summary.cost, summary.first)
        } else {
            let summary = data.spacing_summaries.get(start + k);
            (summary.cost, summary.first)
        };
        scan.widths[k] = scan.widths[k].add(super::spacing_summary::raw(cost, sat), sat);
        if let Some(first) = first {
            let (left, right) = first.punctuation(data).own_blanks();
            leading[k] = leading[k].sub(if unit.level % 2 == 1 { right } else { left }, sat);
        }
    }
    let mut previous: Option<(usize, Edge)> = None;
    let mut barrier = false;
    let mut autospace_barrier = false;
    // L1 cannot change any levels on an all-base line. The entire line
    // can use the same constant-level traversal as the trailing suffix.
    let bidi_start = if all_base {
        start
    } else {
        super::whitespace::bidi_trailing(data, start, scan.end)
    };
    let level = |i: usize| {
        if i >= bidi_start {
            data.base_level
        } else {
            spacing_level(data, i)
        }
    };
    for i in visual_indices(start..scan.end, bidi_start, data.base_level, level) {
        let summary = match &metadata {
            Some(metadata) => metadata[i - start],
            None => data.spacing_summaries.get(i),
        };
        let reversed = level(i) % 2 != data.base_level % 2;
        let (first, last) = if reversed {
            (summary.last, summary.first)
        } else {
            (summary.first, summary.last)
        };
        // The side met first in visual traversal, then the other side.
        let (autospace_facing, autospace_trailing) = if reversed {
            (summary.autospace_after, summary.autospace_before)
        } else {
            (summary.autospace_before, summary.autospace_after)
        };
        let Some(first) = first else {
            barrier |= summary.before || summary.after;
            autospace_barrier |= autospace_facing || autospace_trailing;
            continue;
        };
        let autospace_blocked = barrier || autospace_barrier || autospace_facing;
        if let Some((j, edge)) = previous {
            let (right, left) = if data.base_level.is_multiple_of(2) {
                super::punctuation::boundary(data, edge, first, barrier || summary.before)
            } else {
                let (right, left) =
                    super::punctuation::boundary(data, first, edge, barrier || summary.after);
                (left, right)
            };
            for (unit, amount, before) in [
                (j, right, level(j) % 2 != data.base_level % 2),
                (i, left, !reversed),
            ] {
                let target = if before {
                    unit
                } else {
                    data.unit_spacing[unit].tail.min(scan.end - 1)
                };
                scan.widths[target - start] = scan.widths[target - start].sub(amount, sat);
                if before {
                    leading[target - start] = leading[target - start].sub(amount, sat);
                }
            }
            let cost = super::spacing_summary::gap(edge, first);
            let gap = super::spacing_summary::raw(cost, sat);
            let auto = if data.base_level.is_multiple_of(2) {
                super::autospace::gap(data, edge, first, autospace_blocked || summary.before)
            } else {
                super::autospace::gap(data, first, edge, autospace_blocked || summary.after)
            };
            // Hanging whitespace takes the content→space gap itself;
            // the content width remains the trimmed candidate width.
            if i >= scan.hang_start && j < scan.hang_start {
                scan.widths[i - start] = scan.widths[i - start].add(gap, sat);
                leading[i - start] = leading[i - start].add(gap, sat);
            } else if super::spacing_summary::allowed(edge, first) {
                let left = i64::from(edge.tracking) / 2;
                let right = cost - left;
                for (unit, extra, before) in [
                    (j, left, level(j) % 2 != data.base_level % 2),
                    (i, right, !reversed),
                ] {
                    let target = if before {
                        unit
                    } else {
                        data.unit_spacing[unit].tail.min(scan.end - 1)
                    };
                    let extra = super::spacing_summary::raw(extra, sat);
                    scan.widths[target - start] = scan.widths[target - start].add(extra, sat);
                    if before {
                        leading[target - start] = leading[target - start].add(extra, sat);
                    }
                }
            }
            if auto != 0 {
                scan.autospace_gaps.push(super::autospace::Gap {
                    assigned: edge.unit,
                    owner: super::autospace::owner(data, edge, first),
                    amount: super::spacing_summary::raw(auto, sat),
                });
                let before = level(j) % 2 != data.base_level % 2;
                let target = if before {
                    j
                } else {
                    data.unit_spacing[j].tail.min(scan.end - 1)
                };
                let extra = super::spacing_summary::raw(auto, sat);
                scan.widths[target - start] = scan.widths[target - start].add(extra, sat);
                if before {
                    leading[target - start] = leading[target - start].add(extra, sat);
                }
            }
        }
        barrier = summary.after;
        autospace_barrier = autospace_trailing;
        previous = Some((i, last.unwrap()));
    }
    scan.leading = Some(leading);
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GlyphSpacing {
    pub(crate) leading: LayoutUnit,
    pub(crate) extra: LayoutUnit,
}

pub(super) type Positions = (u32, Vec<LayoutUnit>);
pub(super) type Adjustments = (u32, Vec<GlyphSpacing>);

fn line_clusters(clusters: &[u32], units: usize, start: usize, end: usize) -> &[u32] {
    // Each non-cluster unit shifts the index by at most one. Bound
    // both searches by the number of omitted units, even on long lines.
    let omitted = units - clusters.len();
    let cut = |at: usize| {
        let low = at.saturating_sub(omitted);
        low + clusters[low..at.min(clusters.len())].partition_point(|&i| (i as usize) < at)
    };
    &clusters[cut(start)..cut(end)]
}

/// Overlay glyphs and their source units are both in logical order.
/// Equal offsets belong to the last matching unit, as in window measurement.
fn owned_glyphs(clusters: &[u32], cursor: &mut usize, next: Option<u32>) -> std::ops::Range<usize> {
    let start = *cursor;
    if let Some(limit) = next {
        while *cursor < clusters.len() && clusters[*cursor] < limit {
            *cursor += 1;
        }
    } else {
        *cursor = clusters.len();
    }
    start..*cursor
}

/// Build pens once after tracking and justification, from the final advances.
pub(super) fn positions(
    data: &ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    justified: bool,
    sat: &mut Saturation,
) -> (Option<Positions>, Option<Adjustments>) {
    let leading = scan.leading.as_deref();
    if leading.is_none() && !justified {
        return (None, None);
    }
    // Cluster starts advance in unit order. Include skipped inline markers
    // and shared-cluster continuations in the same saturating sum.
    let mut pen = LayoutUnit::ZERO;
    let mut consumed = 0;
    let mut advance_to = |end: usize, sat: &mut Saturation| {
        while consumed < end {
            pen = pen.add(scan.widths[consumed], sat);
            consumed += 1;
        }
        pen
    };
    // Selection indexes every text slice in unit order, including
    // continuations sharing one shaping cluster across inline markers.
    let clusters = line_clusters(&data.selectable_clusters, data.units.len(), start, scan.end);
    let glyph_range = clusters.first().zip(clusters.last()).map(|(a, b)| {
        let UnitKind::Cluster { glyphs: a, .. } = &data.units[*a as usize].kind else {
            unreachable!()
        };
        let UnitKind::Cluster { glyphs: b, .. } = &data.units[*b as usize].kind else {
            unreachable!()
        };
        a.start..b.end
    });
    let Some(range) = glyph_range else {
        advance_to(scan.widths.len(), sat);
        return (None, None);
    };
    let mut points = vec![LayoutUnit::ZERO; (range.end - range.start) as usize];
    let mut adjustments = vec![GlyphSpacing::default(); points.len()];
    let mut cursor = 0;
    while cursor < clusters.len() {
        let i = clusters[cursor] as usize;
        let unit = &data.units[i];
        let UnitKind::Cluster { glyphs, .. } = &unit.kind else {
            unreachable!()
        };
        let mut end = cursor + 1;
        while end < clusters.len() && unit.shares_cluster(&data.units[clusters[end] as usize]) {
            end += 1;
        }
        let mut width = LayoutUnit::ZERO;
        let mut before = LayoutUnit::ZERO;
        for &index in &clusters[cursor..end] {
            let index = index as usize;
            width = width.add(scan.widths[index - start], sat);
            before = before.add(leading.map_or(LayoutUnit::ZERO, |v| v[index - start]), sat);
        }
        let natural = glyphs.clone().fold(LayoutUnit::ZERO, |p, g| {
            p.add(data.glyphs.advance[g as usize], sat)
        });
        let origin = advance_to(i - start, sat);
        for g in glyphs.clone() {
            let index = (g - range.start) as usize;
            points[index] = origin.add(
                data.glyphs.pen[g as usize].sub(data.glyphs.pen[glyphs.start as usize], sat),
                sat,
            );
            adjustments[index].leading = before;
        }
        if !glyphs.is_empty() {
            adjustments[(glyphs.end - 1 - range.start) as usize].extra = width.sub(natural, sat);
        }
        cursor = end;
    }
    // Count saturation on the remaining widths even without a later glyph.
    advance_to(scan.widths.len(), sat);
    // Reconcile each owned cluster against the unit contributions produced by
    // the same window. Several source slices can share one actual glyph.
    for window in &mut scan.overlays {
        let offset = |&i: &u32| data.units[i as usize].text.start;
        let begin = clusters.partition_point(|i| offset(i) < window.text.start);
        let end = clusters.partition_point(|i| offset(i) < window.text.end);
        let owners = &clusters[begin..end];
        if owners.is_empty() {
            continue;
        }
        let mut extra = window
            .store
            .spacing
            .take()
            .unwrap_or_else(|| vec![LayoutUnit::ZERO; window.store.len()]);
        // Justification can attach leading space to an exact owned cluster;
        // retain it when adding the original units' tracking/word spacing.
        let mut before = window
            .store
            .leading
            .take()
            .unwrap_or_else(|| vec![LayoutUnit::ZERO; window.store.len()]);
        let mut cursor = 0;
        for (owner, &index) in owners.iter().enumerate() {
            let index = index as usize;
            let next = owners.get(owner + 1).map(offset);
            let gs = owned_glyphs(&window.store.cluster, &mut cursor, next);
            // An empty continuation contributes to the preceding glyph.
            let Some(last) = cursor.checked_sub(1) else {
                continue;
            };
            let natural = window.store.advance[gs.clone()]
                .iter()
                .fold(LayoutUnit::ZERO, |p, &a| p.add(a, sat));
            let allocated = extra[gs.clone()]
                .iter()
                .fold(LayoutUnit::ZERO, |p, &a| p.add(a, sat));
            extra[last] = extra[last].add(
                scan.widths[index - start]
                    .sub(natural, sat)
                    .sub(allocated, sat),
                sat,
            );
            let first = if gs.is_empty() {
                let cluster = window.store.cluster[last];
                window.store.cluster[..=last].partition_point(|c| *c < cluster)
            } else {
                gs.start
            };
            for value in &mut before[first..=last] {
                *value = value.add(leading.map_or(LayoutUnit::ZERO, |v| v[index - start]), sat);
            }
        }
        for run in &window.runs {
            let mut shift = LayoutUnit::ZERO;
            for g in run.glyphs.clone() {
                let g = g as usize;
                window.store.pen[g] = window.store.pen[g].add(shift, sat);
                shift = shift.add(extra[g], sat);
            }
        }
        window.store.spacing = Some(extra);
        window.store.leading = Some(before);
    }
    (
        Some((range.start, points)),
        Some((range.start, adjustments)),
    )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "spacing/memory_tests.rs"]
mod memory_tests;

#[cfg(test)]
#[path = "spacing/partition_tests.rs"]
mod partition_tests;

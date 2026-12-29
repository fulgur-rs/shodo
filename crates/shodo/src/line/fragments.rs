//! Fragment records: the compact per-line table behind the public views.

use std::borrow::Cow;
use std::ops::Range;

use unicode_bidi::{BidiInfo, Level};

use crate::analysis::units::{Unit, UnitKind};
use crate::geometry::{BaselineKind, LayoutUnit};
use crate::node::{NodeId, OutOfFlowKind};
use crate::paragraph::{AtomicSize, AtomicSizes, ParagraphData};

fn normalized_size(atomics: &AtomicSizes, node: NodeId) -> AtomicSize {
    crate::sanitize::atomic(
        atomics.get(node).copied().unwrap_or_default(),
        &mut crate::limits::WarningSink::new(Some(0)),
        &mut crate::geometry::Saturation::default(),
    )
}

#[derive(Clone, Debug)]
pub(crate) struct FragmentRecord {
    pub(crate) kind: RecordKind,
    pub(crate) inline_start: LayoutUnit,
    pub(crate) inline_size: LayoutUnit,
    pub(crate) level: u8,
}

#[derive(Clone, Debug)]
pub(crate) enum RecordKind {
    Glyphs {
        source: GlyphSource,
        run: u32,
        glyphs: Range<u32>,
        item: u32,
        text: Range<u32>,
    },
    Atomic {
        node: NodeId,
        size: AtomicSize,
        unit: u32,
        baseline_kind: BaselineKind,
    },
    InlineBox {
        box_index: u32,
        start_edge: bool,
        end_edge: bool,
        slice_offset: Option<f32>,
        parent: Option<u32>,
        /// Whether the box's own `direction` opposes the paragraph's, so
        /// its start edge is on the inline-end side.
        reversed: bool,
    },
    Anchor {
        node: NodeId,
        kind: OutOfFlowKind,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum GlyphSource {
    Shared,
    Overlay {
        glyphs: (u32, u32),
        clusters: (u32, u32),
        run: Option<u32>,
    },
}

/// Whether a box's own `direction` opposes the paragraph's, so its start
/// edge (in text order) is on the inline-end side of the rendered box (CSS
/// Writing Modes 4 §2.4.1). Bidi *levels* are not a reliable proxy: an
/// isolate or embedding initiator's unit takes the level in effect just
/// before the isolate (UAX #9), not the level of the box's own content.
/// Both sides are used directions: upright text in vertical writing modes
/// is left-to-right, and the paragraph's is its base level, which runs the
/// line's visual order from the right when odd.
pub(crate) fn box_reversed(data: &ParagraphData, box_index: u32) -> bool {
    let style = &data.styles[data.boxes[box_index as usize].style as usize];
    let rtl = style.direction == crate::geometry::Direction::Rtl
        && !(data.style.writing_mode.is_typographic_vertical()
            && style.text_orientation == crate::style::TextOrientation::Upright);
    rtl != (data.base_level % 2 == 1)
}

#[derive(Clone, Debug)]
pub(crate) struct TabSlot {
    pub(crate) unit: u32,
    pub(crate) start: LayoutUnit,
    pub(crate) width: LayoutUnit,
}
type Built = (Vec<FragmentRecord>, Vec<TabSlot>);

pub(super) fn adjusted_glyph_starts<'a>(
    starts: &'a [LayoutUnit],
    continuations: &[(usize, usize)],
) -> Cow<'a, [LayoutUnit]> {
    if continuations.is_empty() {
        return Cow::Borrowed(starts);
    }
    #[cfg(test)]
    glyph_start_copy_probe::record();
    let mut glyph_starts = starts.to_vec();
    for &(owner, continuation) in continuations {
        glyph_starts[owner] = glyph_starts[owner].min(starts[continuation]);
    }
    Cow::Owned(glyph_starts)
}

/// Collapsible terminal spaces retain their source/glyph advance, but are
/// removed from inline background and border geometry (CSS Text 3 §4.1.2).
/// `trim_start` is the line's `whitespace::trim_start`.
fn trims_box(data: &ParagraphData, i: usize, trim_start: usize) -> bool {
    i >= trim_start && super::quirk::trims(data, i)
}

/// Builds the records of one line in logical order.
fn build_logical(
    data: &ParagraphData,
    units: Range<usize>,
    hang_start: usize,
    widths: &[LayoutUnit],
    origin: LayoutUnit,
    atomics: &AtomicSizes,
    visible_hyphen: Option<u32>,
) -> Built {
    let trim_start = super::whitespace::trim_start(data, hang_start, units.end);
    let hidden_hyphen = |unit: &Unit| {
        data.text
            .get(unit.text.start as usize..unit.text.end as usize)
            == Some("\u{ad}")
            && visible_hyphen != Some(unit.text.start)
    };
    let mut out: Vec<FragmentRecord> = Vec::new();
    let mut tabs = Vec::new();
    let mut open: Vec<(usize, LayoutUnit)> = Vec::new();
    let mut shared_record: Option<(usize, usize)> = None;
    let mut pos = origin;
    let mut trimmed = LayoutUnit::ZERO;
    let level_at_start = data
        .units
        .get(units.start)
        .map_or(data.base_level, |u| u.level);

    // Boxes that are still open from the previous line continue here,
    // without their start edge. A line can start on the `Close` of a box
    // that was still open at the previous line's end (for example after a
    // forced break inside it); that box's own index, not its parent's, is
    // where the continuation chain begins.
    // Stage the innermost-first box chain in the open stack. Replace
    // each box index with its record index as we emit from the outside in.
    for b in super::decoration::ancestors(data, units.start) {
        open.push((b as usize, trimmed));
    }
    open.reverse();
    for (slot, _) in &mut open {
        let box_index = std::mem::replace(slot, out.len()) as u32;
        let cloned = super::decoration::cloned(data, box_index);
        let parent = out.len().checked_sub(1).map(|i| i as u32);
        out.push(FragmentRecord {
            kind: RecordKind::InlineBox {
                box_index,
                start_edge: cloned,
                end_edge: false,
                slice_offset: None,
                parent,
                reversed: box_reversed(data, box_index),
            },
            inline_start: pos,
            inline_size: LayoutUnit::ZERO,
            level: level_at_start,
        });
        if cloned {
            pos = pos
                + LayoutUnit::from_f32_round(
                    data.boxes[box_index as usize].edges.inline_start_total(),
                    &mut Default::default(),
                );
        }
    }

    for (k, i) in units.enumerate() {
        let unit = &data.units[i];
        let w = widths[k];
        if trims_box(data, i, trim_start) && !super::whitespace::removed_ogham(data, i, trim_start)
        {
            trimmed = trimmed + w;
        }
        match &unit.kind {
            UnitKind::Open { box_index } => {
                let parent = open.last().map(|&(r, _)| r as u32);
                out.push(FragmentRecord {
                    kind: RecordKind::InlineBox {
                        box_index: *box_index,
                        start_edge: true,
                        end_edge: false,
                        slice_offset: None,
                        parent,
                        reversed: box_reversed(data, *box_index),
                    },
                    inline_start: pos,
                    inline_size: LayoutUnit::ZERO,
                    level: unit.level,
                });
                open.push((out.len() - 1, trimmed));
                pos = pos + w;
            }
            UnitKind::Close { .. } => {
                pos = pos + w;
                if let Some((r, before)) = open.pop() {
                    out[r].inline_size = pos - out[r].inline_start - (trimmed - before);
                    if let RecordKind::InlineBox { end_edge, .. } = &mut out[r].kind {
                        *end_edge = true;
                    }
                }
            }
            UnitKind::Cluster { run, glyphs, .. } => {
                if let Some((previous, record)) = shared_record
                    && unit.shares_cluster(&data.units[previous])
                {
                    out[record].inline_size = out[record].inline_size + w;
                    if let RecordKind::Glyphs { text, .. } = &mut out[record].kind {
                        text.end = unit.text.end;
                    }
                    pos = pos + w;
                    continue;
                }
                if hidden_hyphen(unit) || super::whitespace::removed_ogham(data, i, trim_start) {
                    continue;
                }
                if let Some(last) = out.last_mut()
                    && last.level == unit.level
                    && let RecordKind::Glyphs {
                        run: r,
                        glyphs: g,
                        item,
                        text,
                        ..
                    } = &mut last.kind
                    && *r == *run
                    && *item == unit.item
                    && (g.end == glyphs.start
                        || unit.shared_cluster.as_ref().is_some_and(|shared| {
                            g.end == shared.glyphs.end && g.start <= shared.glyphs.start
                        }))
                {
                    g.end = glyphs.end;
                    text.end = unit.text.end;
                    last.inline_size = last.inline_size + w;
                } else {
                    out.push(FragmentRecord {
                        kind: RecordKind::Glyphs {
                            run: *run,
                            glyphs: glyphs.clone(),
                            item: unit.item,
                            text: unit.text.clone(),
                            source: GlyphSource::Shared,
                        },
                        inline_start: pos,
                        inline_size: w,
                        level: unit.level,
                    });
                }
                shared_record = unit.shared_cluster.as_ref().map(|_| (i, out.len() - 1));
                pos = pos + w;
            }
            UnitKind::Atomic { node } => {
                let size = normalized_size(atomics, *node);
                out.push(FragmentRecord {
                    kind: RecordKind::Atomic {
                        node: *node,
                        size,
                        unit: i as u32,
                        baseline_kind: data
                            .baseline_kind(*node)
                            .unwrap_or(BaselineKind::Alphabetic),
                    },
                    inline_start: pos,
                    inline_size: w,
                    level: unit.level,
                });
                pos = pos + w;
            }
            UnitKind::Float { node, .. } | UnitKind::Absolute { node } => {
                let kind = if matches!(unit.kind, UnitKind::Float { .. }) {
                    OutOfFlowKind::Float
                } else {
                    OutOfFlowKind::Absolute
                };
                out.push(FragmentRecord {
                    kind: RecordKind::Anchor { node: *node, kind },
                    inline_start: pos,
                    inline_size: LayoutUnit::ZERO,
                    level: unit.level,
                });
            }
            UnitKind::Tab => {
                tabs.push(TabSlot {
                    unit: i as u32,
                    start: pos,
                    width: w,
                });
                pos = pos + w;
            }
            // Anonymous ruby bases reserve space on their source-free marker.
            // Ordinary bidi controls retain their zero width.
            UnitKind::BidiControl => pos = pos + w,
            UnitKind::ForcedBreak | UnitKind::BlockInInline { .. } => {}
        }
    }
    // Boxes that continue on the next line end here without their end edge.
    for (r, before) in open.into_iter().rev() {
        if let RecordKind::InlineBox {
            box_index,
            end_edge,
            ..
        } = &mut out[r].kind
            && super::decoration::cloned(data, *box_index)
        {
            *end_edge = true;
            pos = pos
                + LayoutUnit::from_f32_round(
                    data.boxes[*box_index as usize].edges.inline_end_total(),
                    &mut Default::default(),
                );
        }
        out[r].inline_size = pos - out[r].inline_start - (trimmed - before);
    }
    (out, tabs)
}

/// Builds the records of one line in visual order (UAX #9 L2). Units from
/// `hang_start` on are the line's hanging trailing spaces and what follows
/// them (see `Scan::hang_start`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build(
    data: &ParagraphData,
    units: Range<usize>,
    hang_start: usize,
    widths: &[LayoutUnit],
    origin: LayoutUnit,
    atomics: &AtomicSizes,
    visible_hyphen: Option<u32>,
    leading: Option<&[LayoutUnit]>,
) -> Built {
    let base = data.base_level;
    // A box whose direction opposes the paragraph's puts its start edge on
    // the far side of its content even when no level changes on the line;
    // only the reordering path moves edges to the box's own sides.
    let plain = units.clone().zip(widths).all(|(i, w)| {
        let u = &data.units[i];
        u.level == base
            && !(*w != LayoutUnit::ZERO
                && matches!(u.kind, UnitKind::Open { box_index } | UnitKind::Close { box_index }
                    if box_reversed(data, box_index)))
    }) && !super::decoration::ancestors(data, units.start)
        .chain(super::decoration::ancestors(data, units.end))
        .any(|b| {
            let edges = &data.boxes[b as usize].edges;
            super::decoration::cloned(data, b)
                && box_reversed(data, b)
                && (edges.inline_start_total() != 0.0 || edges.inline_end_total() != 0.0)
        });
    let (mut records, mut tabs) = if plain {
        build_logical(
            data,
            units.clone(),
            hang_start,
            widths,
            origin,
            atomics,
            visible_hyphen,
        )
    } else {
        build_bidi(
            data,
            units.clone(),
            hang_start,
            widths,
            origin,
            atomics,
            visible_hyphen,
        )
    };
    // Ruby alignment can pad a nested container as one typographic group.
    // Edge-unit advances move all descendants; remove these external gaps
    // from the wrapper's own geometry so its annotation shares that move.
    if let Some(leading) = leading {
        let mut gaps: crate::hashing::FastMap<u32, (LayoutUnit, LayoutUnit)> =
            crate::hashing::FastMap::default();
        for (k, i) in units.clone().enumerate() {
            if leading[k] == LayoutUnit::ZERO {
                continue;
            }
            match data.units[i].kind {
                UnitKind::Open { box_index } => {
                    gaps.entry(box_index)
                        .or_insert((LayoutUnit::ZERO, LayoutUnit::ZERO))
                        .0 = leading[k]
                }
                UnitKind::Close { box_index } => {
                    gaps.entry(box_index)
                        .or_insert((LayoutUnit::ZERO, LayoutUnit::ZERO))
                        .1 = leading[k]
                }
                _ => {}
            }
        }
        for record in &mut records {
            if let RecordKind::InlineBox {
                box_index,
                reversed,
                ..
            } = record.kind
                && let Some((before, after)) = gaps.get(&box_index)
            {
                record.inline_start = record.inline_start + if reversed { *after } else { *before };
                record.inline_size = record.inline_size - *before - *after;
            }
        }
    }
    if data.combine_spans.is_empty() {
        return (records, tabs);
    }
    // Selectable source slices paint from a single composition origin.
    // Before-spacing belongs ahead of that square; after-spacing belongs
    // after its last unit, regardless of source fragmentation or bidi order.
    let mut starts = crate::hashing::FastMap::default();
    let mut before = crate::hashing::FastMap::default();
    for (k, i) in units.enumerate() {
        if let Some(span) = data.combine_at_text(data.units[i].text.start) {
            let amount = leading.map_or(LayoutUnit::ZERO, |values| values[k]);
            let value = before.entry(span.text.start).or_insert(LayoutUnit::ZERO);
            *value = *value + amount;
        }
    }
    for record in &records {
        if let RecordKind::Glyphs { text, .. } = &record.kind
            && let Some(span) = data.combine_at_text(text.start)
        {
            let start = starts.entry(span.text.start).or_insert(record.inline_start);
            *start = (*start).min(record.inline_start);
        }
    }
    for tab in &tabs {
        if let Some(span) = data.combine_at_text(data.units[tab.unit as usize].text.start) {
            let start = starts.entry(span.text.start).or_insert(tab.start);
            *start = (*start).min(tab.start);
        }
    }
    for record in &mut records {
        if let RecordKind::Glyphs { text, .. } = &record.kind
            && let Some(span) = data.combine_at_text(text.start)
        {
            record.inline_start = starts[&span.text.start] + before[&span.text.start];
        }
    }
    for tab in &mut tabs {
        if let Some(span) = data.combine_at_text(data.units[tab.unit as usize].text.start) {
            tab.start = starts[&span.text.start] + before[&span.text.start];
        }
    }
    (records, tabs)
}

/// A reorderable piece of a line: a glyph run segment, an atomic, an
/// anchor, a tab, or an inline box edge.
struct Piece {
    record: Option<FragmentRecord>,
    width: LayoutUnit,
    level: u8,
    /// Innermost inline box the piece belongs to (the box itself for edges).
    owner: Option<u32>,
    /// `(box, is_start)` for inline box edges.
    edge: Option<(u32, bool)>,
    tab: Option<u32>,
}

/// For an isolate initiator (LRI, RLI, FSI) `Some(true)`, for a PDI
/// `Some(false)`, and `None` for any other bidi control unit.
pub(crate) fn isolate_control(data: &ParagraphData, unit: &Unit) -> Option<bool> {
    match &data.text[unit.text.start as usize..unit.text.end as usize] {
        "\u{2066}" | "\u{2067}" | "\u{2068}" => Some(true),
        "\u{2069}" => Some(false),
        _ => None,
    }
}

/// Reissued controls after a forced break share the innermost open box.
/// Resolve their nodes against one ancestor chain, innermost match first.
#[derive(Default)]
struct IsolateScopes {
    parent: Option<u32>,
    by_node: crate::hashing::FastMap<NodeId, u32>,
}

impl IsolateScopes {
    fn resolve(&mut self, data: &ParagraphData, index: usize) -> Option<u32> {
        let unit = &data.units[index];
        let node = data.items[unit.item as usize].node?;
        let parent = unit.parent_box?;
        #[cfg(test)]
        ISOLATE_WORK.with(|n| n.set(n.get() + 1));
        // Ordinary opens and closes need neither a walk nor an allocation.
        if data.boxes[parent as usize].node == node {
            return Some(parent);
        }
        if self.parent != Some(parent) {
            self.parent = Some(parent);
            self.by_node.clear();
            for b in super::decoration::ancestors(data, index) {
                #[cfg(test)]
                ISOLATE_WORK.with(|n| n.set(n.get() + 1));
                self.by_node.entry(data.boxes[b as usize].node).or_insert(b);
            }
        }
        self.by_node.get(&node).copied()
    }
}

fn inside(data: &ParagraphData, mut b: Option<u32>, target: u32) -> bool {
    while let Some(x) = b {
        #[cfg(test)]
        ANCESTOR_VISITS.with(|n| n.set(n.get() + 1));
        if x == target {
            return true;
        }
        b = data.boxes[x as usize].parent;
    }
    false
}

/// Appends a cluster to `list`, extending the last glyph piece when it
/// continues the same run, item, level and owner. Returns the piece receiving
/// this unit's advance (a shared cluster continuation can be a separate piece).
fn push_cluster(
    list: &mut Vec<Piece>,
    unit: &Unit,
    width: LayoutUnit,
    level: u8,
    owner: Option<u32>,
    shared_record: &mut Option<(std::sync::Arc<crate::analysis::units::SharedCluster>, usize)>,
    continuations: &mut Vec<(usize, usize)>,
) -> usize {
    let UnitKind::Cluster { run, glyphs, .. } = &unit.kind else {
        unreachable!("cluster piece requires a cluster unit");
    };
    let (run, item, text) = (*run, unit.item, &unit.text);
    if let Some(shared) = &unit.shared_cluster
        && let Some((previous, record)) = shared_record.as_ref()
        && std::sync::Arc::ptr_eq(shared, previous)
    {
        let record = *record;
        if let Some(glyph) = &mut list[record].record {
            glyph.inline_size = glyph.inline_size + width;
            if let RecordKind::Glyphs { text, .. } = &mut glyph.kind {
                text.end = unit.text.end;
            }
        }
        continuations.push((record, list.len()));
        list.push(Piece {
            record: None,
            width,
            level,
            owner,
            edge: None,
            tab: None,
        });
        return list.len() - 1;
    }
    if let Some(last) = list.last_mut()
        && last.level == level
        && last.owner == owner
        && let Some(FragmentRecord {
            kind:
                RecordKind::Glyphs {
                    run: r,
                    glyphs: g,
                    item: it,
                    text: t,
                    ..
                },
            inline_size,
            ..
        }) = &mut last.record
        && *r == run
        && *it == item
        && (g.end == glyphs.start
            || unit
                .shared_cluster
                .as_ref()
                .is_some_and(|shared| g.end == shared.glyphs.end && g.start <= shared.glyphs.start))
    {
        g.end = glyphs.end;
        t.end = text.end;
        *inline_size = *inline_size + width;
        last.width = last.width + width;
        *shared_record = unit
            .shared_cluster
            .as_ref()
            .map(|c| (std::sync::Arc::clone(c), list.len() - 1));
        return list.len() - 1;
    }
    list.push(Piece {
        record: Some(FragmentRecord {
            kind: RecordKind::Glyphs {
                run,
                glyphs: glyphs.clone(),
                item,
                text: text.clone(),
                source: GlyphSource::Shared,
            },
            inline_start: LayoutUnit::ZERO,
            inline_size: width,
            level,
        }),
        width,
        level,
        owner,
        edge: None,
        tab: None,
    });
    *shared_record = unit
        .shared_cluster
        .as_ref()
        .map(|c| (std::sync::Arc::clone(c), list.len() - 1));
    list.len() - 1
}

/// Return the open prefix to retain and collect only newly entered boxes.
/// Box indices increase from parent to child (assigned at OpenInline), so
/// walking the two paths backwards meets at their deepest common ancestor.
fn box_transition(
    mut keep: usize,
    open_at: impl Fn(usize) -> u32,
    mut owner: Option<u32>,
    mut parent: impl FnMut(u32) -> Option<u32>,
    entering: &mut Vec<u32>,
) -> usize {
    entering.clear();
    while let Some(b) = owner {
        while keep > 0 && open_at(keep - 1) > b {
            keep -= 1;
        }
        if keep > 0 && open_at(keep - 1) == b {
            break;
        }
        entering.push(b);
        owner = parent(b);
    }
    entering.reverse();
    if owner.is_some() { keep } else { 0 }
}

fn build_bidi(
    data: &ParagraphData,
    units: Range<usize>,
    hang_start: usize,
    widths: &[LayoutUnit],
    origin: LayoutUnit,
    atomics: &AtomicSizes,
    visible_hyphen: Option<u32>,
) -> Built {
    let trim_start = super::whitespace::trim_start(data, hang_start, units.end);
    let base = data
        .bidi_paragraph_at_unit(units.start)
        .map_or(data.base_level, |p| p.base_level);
    let bidi_start = super::whitespace::bidi_trailing(data, units.start, units.end);
    let mut pieces: Vec<Piece> = Vec::new();
    let mut box_trims: crate::hashing::FastMap<usize, LayoutUnit> =
        crate::hashing::FastMap::default();
    // Hanging trailing spaces, placed after everything else on the line.
    let mut hanging: Vec<Piece> = Vec::new();
    // Level and owner of the last piece that is neither a hanging space nor
    // an out-of-flow anchor.
    let mut last_kept: Option<(u8, Option<u32>)> = None;
    // Cloned start edges take the level of the line's first content, as an
    // `Open` does; a reissued isolate initiator there has the outer level.
    let start_level = data.units[units.clone()]
        .iter()
        .find(|u| !matches!(u.kind, UnitKind::BidiControl))
        .map_or(data.units[units.start].level, |u| u.level);
    // The chain is innermost first. Merge its start edges with reissued
    // initiators from the outside in, so each edge is emitted just once.
    let mut starts = super::decoration::chain(data, units.start);
    let mut emit_starts = |pieces: &mut Vec<Piece>, before: Option<u32>| {
        while let Some(&b) = starts.last()
            && before.is_none_or(|scope| b < scope)
        {
            starts.pop();
            #[cfg(test)]
            ISOLATE_WORK.with(|n| n.set(n.get() + 1));
            if super::decoration::cloned(data, b) {
                pieces.push(Piece {
                    record: None,
                    width: LayoutUnit::from_f32_round(
                        data.boxes[b as usize].edges.inline_start_total(),
                        &mut Default::default(),
                    ),
                    level: start_level,
                    owner: Some(b),
                    edge: Some((b, true)),
                    tab: None,
                });
            }
        }
    };
    let mut scopes = IsolateScopes::default();
    let mut shared_record = None;
    let mut hanging_shared = None;
    let mut continuations = Vec::new();
    let mut hanging_continuations = Vec::new();
    // A PDI held back for the `Close` right after it, to go after that edge.
    let mut pending_pdi: Option<Piece> = None;
    // Separators that go after the line's cloned end edges.
    let mut line_end_seps: Vec<Piece> = Vec::new();
    for (k, i) in units.clone().enumerate() {
        let unit = &data.units[i];
        let w = widths[k];
        let trailing = i >= hang_start;
        // UAX #9 L1: trailing whitespace and segment separators (tabs) take
        // the paragraph embedding level. `BidiInfo` levels are resolved
        // before L1, so it is applied here, per line and per unit.
        let level = match &unit.kind {
            UnitKind::Cluster { .. } if i >= bidi_start => base,
            // The zero-width isolate controls `bidi_trailing` takes in.
            UnitKind::BidiControl if i >= bidi_start && w == LayoutUnit::ZERO => base,
            UnitKind::Tab if data.combine_at_text(unit.text.start).is_none() => base,
            // A box end after the hanging spaces stays with the box's
            // content: it takes the level of the box's last piece before
            // them rather than the pre-L1 level of the spaces.
            UnitKind::Close { box_index } if trailing => match last_kept {
                Some((level, owner)) if inside(data, owner, *box_index) => level,
                _ => unit.level,
            },
            _ => unit.level,
        };
        // UAX #9 keeps isolate initiators and PDI (X9 removes only the
        // embedding and override controls), at the level outside their
        // isolate. As zero-width pieces they keep the isolate's content
        // apart from neighbours of the same level when L2 reverses runs;
        // without them the isolate would be reversed together with the text
        // beside it. The controls of an isolating box sit outside that box's
        // edges, so the box stays one visual group.
        if matches!(unit.kind, UnitKind::BidiControl) && w == LayoutUnit::ZERO {
            let Some(initiator) = isolate_control(data, unit) else {
                continue;
            };
            let mut sep = Piece {
                record: None,
                width: LayoutUnit::ZERO,
                level,
                owner: None,
                edge: None,
                tab: None,
            };
            if i >= bidi_start {
                // L1 sends these controls after every closing edge, including
                // cloned edges. They belong to no box there.
                line_end_seps.push(sep);
                continue;
            }
            let scope = scopes.resolve(data, i);
            sep.owner = scope.map_or(unit.parent_box, |b| data.boxes[b as usize].parent);
            if initiator {
                // Open ancestor indices increase inward. Emit only edges
                // outside this isolate, keeping its own edge for later.
                emit_starts(&mut pieces, scope);
                // An ordinary initiator follows its own Open directly.
                if let Some(b) = scope
                    && let Some(last) = pieces.last_mut()
                    && last.edge == Some((b, true))
                {
                    #[cfg(test)]
                    ISOLATE_WORK.with(|n| n.set(n.get() + 1));
                    std::mem::swap(last, &mut sep);
                }
            } else {
                emit_starts(&mut pieces, None);
                if let Some(b) = scope
                    && i + 1 < units.end
                    && matches!(data.units[i + 1].kind, UnitKind::Close { box_index } if box_index == b)
                {
                    pending_pdi = Some(sep);
                    continue;
                }
            }
            pieces.push(sep);
            continue;
        }
        emit_starts(&mut pieces, None);
        let record = |kind: RecordKind| FragmentRecord {
            kind,
            inline_start: LayoutUnit::ZERO,
            inline_size: w,
            level,
        };
        let piece = match &unit.kind {
            UnitKind::Open { box_index } => Piece {
                record: None,
                width: w,
                level,
                owner: Some(*box_index),
                edge: Some((*box_index, true)),
                tab: None,
            },
            UnitKind::Close { box_index } => Piece {
                record: None,
                width: w,
                level,
                owner: Some(*box_index),
                edge: Some((*box_index, false)),
                tab: None,
            },
            UnitKind::Cluster { space, .. } => {
                if data
                    .text
                    .get(unit.text.start as usize..unit.text.end as usize)
                    == Some("\u{ad}")
                    && visible_hyphen != Some(unit.text.start)
                    || super::whitespace::removed_ogham(data, i, trim_start)
                {
                    continue;
                }
                if trailing
                    && (*space || super::whitespace::other_space(data, i))
                    && unit.level != base
                {
                    // L1 moves hanging spaces, and the other space separators
                    // among them, to the paragraph level in logical order.
                    // Collapsible spaces no longer paint their box and can
                    // leave its owner to avoid splitting it around the space.
                    // Preserved spaces still belong to the painted box.
                    push_cluster(
                        &mut hanging,
                        unit,
                        w,
                        level,
                        if trims_box(data, i, trim_start) {
                            None
                        } else {
                            unit.parent_box
                        },
                        &mut hanging_shared,
                        &mut hanging_continuations,
                    );
                } else {
                    let piece = push_cluster(
                        &mut pieces,
                        unit,
                        w,
                        level,
                        unit.parent_box,
                        &mut shared_record,
                        &mut continuations,
                    );
                    if trims_box(data, i, trim_start) {
                        let amount = box_trims.entry(piece).or_insert(LayoutUnit::ZERO);
                        *amount = *amount + w;
                    }
                    last_kept = Some((level, unit.parent_box));
                }
                continue;
            }
            UnitKind::Atomic { node } => {
                let size = normalized_size(atomics, *node);
                let kind = RecordKind::Atomic {
                    node: *node,
                    size,
                    unit: i as u32,
                    baseline_kind: data
                        .baseline_kind(*node)
                        .unwrap_or(BaselineKind::Alphabetic),
                };
                Piece {
                    record: Some(record(kind)),
                    width: w,
                    level,
                    owner: unit.parent_box,
                    edge: None,
                    tab: None,
                }
            }
            UnitKind::Float { node, .. } | UnitKind::Absolute { node } => {
                let kind = if matches!(unit.kind, UnitKind::Float { .. }) {
                    OutOfFlowKind::Float
                } else {
                    OutOfFlowKind::Absolute
                };
                let mut r = record(RecordKind::Anchor { node: *node, kind });
                r.inline_size = LayoutUnit::ZERO;
                pieces.push(Piece {
                    record: Some(r),
                    width: LayoutUnit::ZERO,
                    level,
                    owner: unit.parent_box,
                    edge: None,
                    tab: None,
                });
                continue;
            }
            UnitKind::Tab => Piece {
                record: None,
                width: w,
                level,
                owner: unit.parent_box,
                edge: None,
                tab: Some(i as u32),
            },
            UnitKind::BidiControl if w != LayoutUnit::ZERO => Piece {
                record: None,
                width: w,
                level,
                owner: unit.parent_box,
                edge: None,
                tab: None,
            },
            UnitKind::ForcedBreak | UnitKind::BidiControl | UnitKind::BlockInInline { .. } => {
                continue;
            }
        };
        last_kept = Some((piece.level, piece.owner));
        pieces.push(piece);
        // Only the `Close` after a held PDI gets here with one pending.
        if let Some(sep) = pending_pdi.take() {
            pieces.push(sep);
        }
    }
    emit_starts(&mut pieces, None);
    for b in super::decoration::ancestors(data, units.end)
        .filter(|b| super::decoration::cloned(data, *b))
    {
        pieces.push(Piece {
            record: None,
            width: LayoutUnit::from_f32_round(
                data.boxes[b as usize].edges.inline_end_total(),
                &mut Default::default(),
            ),
            level: last_kept.map_or(base, |v| v.0),
            owner: Some(b),
            edge: Some((b, false)),
            tab: None,
        });
    }
    pieces.append(&mut line_end_seps);
    let hang_from = pieces.len();
    continuations.extend(
        hanging_continuations
            .into_iter()
            .map(|(a, b)| (a + pieces.len(), b + pieces.len())),
    );
    pieces.append(&mut hanging);

    // Visual order, left to right; from the inline-start edge that is the
    // reverse order when the paragraph is right-to-left.
    let levels: Vec<Level> = pieces
        .iter()
        .map(|p| Level::new(p.level).unwrap_or_else(|_| Level::ltr()))
        .collect();
    let mut order = BidiInfo::reorder_visual(&levels);
    if data.base_level % 2 == 1 {
        order.reverse();
    }
    let order = place_edges(data, &pieces, hang_from, order);
    let mut starts = vec![LayoutUnit::ZERO; pieces.len()];
    let mut pos = origin;
    for &p in &order {
        starts[p] = pos;
        pos = pos + pieces[p].width;
    }

    let glyph_starts = adjusted_glyph_starts(&starts, &continuations);
    // Inline boxes: one fragment per visually contiguous group of members,
    // found in a single pass over the visual order. `open` holds the groups
    // of the boxes enclosing the previous piece, outermost first; a piece
    // keeps the common prefix of its own box chain open, closes the rest
    // and opens groups for the boxes it enters.
    let mut groups: Vec<Group> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut chain: Vec<u32> = Vec::new();
    let mut end = origin;
    let mut trimmed = LayoutUnit::ZERO;
    for &p in &order {
        let piece = &pieces[p];
        let top = open.last().map(|&g| groups[g].box_index);
        if piece.owner != top {
            let keep = box_transition(
                open.len(),
                |i| groups[open[i]].box_index,
                piece.owner,
                |x| data.boxes[x as usize].parent,
                &mut chain,
            );
            for g in open.drain(keep..) {
                groups[g].size = end - groups[g].start - (trimmed - groups[g].trimmed_before);
            }
            for &b in &chain {
                groups.push(Group {
                    box_index: b,
                    start: starts[p],
                    trimmed_before: trimmed,
                    size: LayoutUnit::ZERO,
                    start_edge: false,
                    end_edge: false,
                    level: piece.level,
                    parent: open.last().copied(),
                    depth: open.len() as u32,
                });
                open.push(groups.len() - 1);
            }
        }
        if let Some((b, is_start)) = piece.edge
            && let Some(&g) = open.last()
            && groups[g].box_index == b
        {
            if is_start {
                groups[g].start_edge = true;
            } else {
                groups[g].end_edge = true;
            }
        }
        trimmed = trimmed + box_trims.get(&p).copied().unwrap_or(LayoutUnit::ZERO);
        end = starts[p] + piece.width;
    }
    for g in open.drain(..) {
        groups[g].size = end - groups[g].start - (trimmed - groups[g].trimmed_before);
    }

    // Output: boxes and content sorted by position; a box precedes the
    // content it starts with, and an outer box precedes an inner one. Among
    // boxes at the same position and depth, the lower box index comes first.
    let mut group_order: Vec<usize> = (0..groups.len()).collect();
    group_order.sort_by_key(|&g| groups[g].box_index);
    let mut out: Vec<(FragmentRecord, Option<usize>, u32)> =
        Vec::with_capacity(groups.len() + pieces.len());
    for g in group_order {
        let group = &groups[g];
        let kind = RecordKind::InlineBox {
            box_index: group.box_index,
            start_edge: group.start_edge,
            end_edge: group.end_edge,
            slice_offset: None,
            parent: None,
            reversed: box_reversed(data, group.box_index),
        };
        let record = FragmentRecord {
            kind,
            inline_start: group.start,
            inline_size: group.size,
            level: group.level,
        };
        out.push((record, Some(g), group.depth));
    }
    for &p in &order {
        if let Some(mut r) = pieces[p].record.clone() {
            r.inline_start = glyph_starts[p];
            out.push((r, None, u32::MAX));
        }
    }
    out.sort_by_key(|(r, _, d)| (r.inline_start, *d));

    // Parent links: the fragment of the group that was open around a group
    // when it started.
    let mut index_of_group = vec![0usize; groups.len()];
    for (i, (_, g, _)) in out.iter().enumerate() {
        if let Some(g) = g {
            index_of_group[*g] = i;
        }
    }
    for (r, g, _) in &mut out {
        let Some(g) = *g else { continue };
        if let RecordKind::InlineBox { parent: slot, .. } = &mut r.kind {
            *slot = groups[g].parent.map(|p| index_of_group[p] as u32);
        }
    }
    let tabs = pieces
        .iter()
        .enumerate()
        .filter_map(|(p, piece)| {
            piece.tab.map(|unit| TabSlot {
                unit,
                start: starts[p],
                width: piece.width,
            })
        })
        .collect();
    (out.into_iter().map(|(r, _, _)| r).collect(), tabs)
}

/// Moves the edge pieces of each visually contiguous part of an inline box
/// to the sides its own `direction` gives them: the start edge first (in
/// `order`, which runs from the line's inline-start) unless the box opposes
/// the paragraph's direction, then last (CSS Writing Modes 4 §2.4.1). L2
/// reorders an edge by its bidi level, which is the level around the box,
/// so the reordered edge can land on the side of the box's other edge.
/// Zero-width edges are left where they are: moving one inside its part
/// changes no position and no part. Pieces from `hang_from` on are the
/// line's hanging spaces, which stay after everything else, so they belong
/// to no part here.
fn place_edges(
    data: &ParagraphData,
    pieces: &[Piece],
    hang_from: usize,
    mut order: Vec<usize>,
) -> Vec<usize> {
    let owner = |p: usize| if p < hang_from { pieces[p].owner } else { None };
    // Moving an outer box's edge out from between two parts of an inner box
    // joins those parts, which can leave the inner box's edge inside the
    // joined part; another pass moves it. Every pass that moves anything
    // joins parts or ends one with its edge; a pass that changes nothing
    // would change nothing again.
    while misplaced(data, pieces, &owner, &order) {
        let next = move_edges(data, pieces, &owner, &order);
        if next == order {
            break;
        }
        order = next;
    }
    order
}

/// Whether a nonzero edge does not end its part: the piece beyond it on its
/// side is in the box too. Parts are the maximal runs of the box's pieces.
fn misplaced(
    data: &ParagraphData,
    pieces: &[Piece],
    owner: &impl Fn(usize) -> Option<u32>,
    order: &[usize],
) -> bool {
    order.iter().enumerate().any(|(k, &p)| {
        let piece = &pieces[p];
        let Some((b, is_start)) = piece.edge else {
            return false;
        };
        if piece.width == LayoutUnit::ZERO || owner(p) != Some(b) {
            return false;
        }
        let beyond = if is_start != box_reversed(data, b) {
            k.checked_sub(1)
        } else {
            Some(k + 1)
        };
        beyond
            .and_then(|k| order.get(k))
            .is_some_and(|&q| inside(data, owner(q), b))
    })
}

fn move_edges(
    data: &ParagraphData,
    pieces: &[Piece],
    owner: &impl Fn(usize) -> Option<u32>,
    order: &[usize],
) -> Vec<usize> {
    struct Part {
        first: Option<usize>,
        last: Option<usize>,
    }
    let mut parts: Vec<Part> = Vec::new();
    // Per position in `order`: parts closed before it, parts opened at it.
    let mut events: Vec<(u32, u32)> = Vec::with_capacity(order.len());
    let mut moved = vec![false; pieces.len()];
    let mut open: Vec<(u32, usize)> = Vec::new();
    let mut chain: Vec<u32> = Vec::new();
    for &p in order {
        let piece = &pieces[p];
        let own = owner(p);
        if own == open.last().map(|&(b, _)| b) {
            events.push((0, 0));
        } else {
            let keep = box_transition(
                open.len(),
                |i| open[i].0,
                own,
                |x| data.boxes[x as usize].parent,
                &mut chain,
            );
            let closes = open.len() - keep;
            open.truncate(keep);
            for &b in &chain {
                parts.push(Part {
                    first: None,
                    last: None,
                });
                open.push((b, parts.len() - 1));
            }
            events.push((closes as u32, chain.len() as u32));
        }
        if let Some((b, is_start)) = piece.edge
            && piece.width != LayoutUnit::ZERO
            && own == Some(b)
            && let Some(&(top, n)) = open.last()
            && top == b
        {
            let part = &mut parts[n];
            let slot = if is_start != box_reversed(data, b) {
                &mut part.first
            } else {
                &mut part.last
            };
            if slot.is_none() {
                *slot = Some(p);
                moved[p] = true;
            }
        }
    }
    let mut out = Vec::with_capacity(order.len());
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0;
    for (&p, &(closes, opens)) in order.iter().zip(&events) {
        for _ in 0..closes {
            if let Some(n) = stack.pop() {
                out.extend(parts[n].last);
            }
        }
        for _ in 0..opens {
            out.extend(parts[next].first);
            stack.push(next);
            next += 1;
        }
        if !moved[p] {
            out.push(p);
        }
    }
    while let Some(n) = stack.pop() {
        out.extend(parts[n].last);
    }
    out
}

/// A visually contiguous part of an inline box on one reordered line.
struct Group {
    box_index: u32,
    start: LayoutUnit,
    trimmed_before: LayoutUnit,
    size: LayoutUnit,
    start_edge: bool,
    end_edge: bool,
    level: u8,
    /// The group of the enclosing box that was open when this one started.
    parent: Option<usize>,
    /// Nesting depth of the box among the boxes on the line.
    depth: u32,
}

#[cfg(test)]
pub(crate) mod glyph_start_copy_probe {
    use std::cell::Cell;
    thread_local! { static COUNT: Cell<usize> = const { Cell::new(0) }; }
    pub(crate) fn record() {
        COUNT.with(|count| count.set(count.get() + 1));
    }
    pub(crate) fn reset() {
        COUNT.with(|count| count.set(0));
    }
    pub(crate) fn count() -> usize {
        COUNT.with(Cell::get)
    }
}

#[test]
fn bounded_walk_between_deep_siblings() {
    let mut entering = Vec::new();
    for depth in [16, 256] {
        let mut visits = 0;
        let keep = box_transition(
            depth + 1,
            |i| i as u32,
            Some(depth as u32 + 1),
            |b| {
                visits += 1;
                b.min(depth as u32).checked_sub(1)
            },
            &mut entering,
        );
        assert_eq!(keep, depth);
        assert_eq!(entering, [depth as u32 + 1]);
        assert_eq!(visits, 1);
    }
}

#[test]
fn box_transitions_match_full_paths_in_both_directions() {
    let parents = [None, Some(0), Some(1), Some(0), Some(3), None, Some(5)];
    let path = |owner| {
        let mut path: Vec<_> = std::iter::successors(owner, |&i| parents[i as usize]).collect();
        path.reverse();
        path
    };
    let owners = || std::iter::once(None).chain((0..parents.len() as u32).map(Some));
    let mut entering = Vec::new();
    for from in owners() {
        let open = path(from);
        for to in owners() {
            let next = path(to);
            let common = open.iter().zip(&next).take_while(|(a, b)| a == b).count();
            let keep = box_transition(
                open.len(),
                |i| open[i],
                to,
                |i| parents[i as usize],
                &mut entering,
            );
            assert_eq!(keep, common);
            assert_eq!(entering, next[common..]);
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static ISOLATE_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ANCESTOR_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn cloned_edges_after_forced_break_have_bounded_ancestor_work() {
    check_cloned_edges(false);
}

#[test]
fn reissued_controls_use_the_innermost_box_with_the_same_node() {
    use crate::{
        LayoutContext, ParagraphBuilder,
        limits::Limits,
        node::{InlineEdges, TextSource},
        style::{InlineStyle, ParagraphStyle, UnicodeBidi},
    };
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
    for (node, unicode_bidi) in [
        (1, UnicodeBidi::Isolate),
        (1, UnicodeBidi::IsolateOverride),
        (2, UnicodeBidi::Normal),
    ] {
        let style = InlineStyle {
            unicode_bidi,
            ..Default::default()
        };
        b.open_inline(NodeId(node), &style, InlineEdges::default());
    }
    let source = TextSource::Generated { node: NodeId(3) };
    b.push_text(source, "ab")
        .push_forced_break(NodeId(4))
        .push_text(source, "cd");
    b.close_inline().close_inline().close_inline();
    let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
    let mut scopes = IsolateScopes::default();
    let resolved: Vec<_> = p
        .data
        .units
        .iter()
        .enumerate()
        .filter(|(_, u)| {
            matches!(u.kind, UnitKind::BidiControl)
                && u.parent_box == Some(2)
                && isolate_control(&p.data, u) == Some(true)
        })
        .map(|(i, _)| scopes.resolve(&p.data, i))
        .collect();
    assert_eq!(resolved, [Some(1), Some(1)]);
}

#[test]
fn nested_isolates_after_forced_break_have_bounded_work() {
    check_cloned_edges(true);
}

#[cfg(test)]
fn check_cloned_edges(nested: bool) {
    use crate::{
        LayoutContext, ParagraphBuilder,
        limits::Limits,
        node::{InlineEdges, TextSource},
        style::{BoxDecorationBreak, InlineStyle, ParagraphStyle, UnicodeBidi},
    };
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    for depth in [16, 32, 64, 128] {
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        for i in 0..depth {
            let style = InlineStyle {
                box_decoration_break: BoxDecorationBreak::Clone,
                unicode_bidi: if nested || i == 0 {
                    UnicodeBidi::Isolate
                } else {
                    UnicodeBidi::Normal
                },
                ..Default::default()
            };
            b.open_inline(NodeId(i as u64 + 1), &style, InlineEdges::default());
        }
        let source = TextSource::Generated { node: NodeId(300) };
        b.push_text(source, "אב")
            .push_forced_break(NodeId(301))
            .push_text(source, "אב");
        for _ in 0..depth {
            b.close_inline();
        }
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts).unwrap();
        ANCESTOR_VISITS.with(|c| c.set(0));
        ISOLATE_WORK.with(|c| c.set(0));
        let lines = p.break_all(&mut cx, &Default::default(), 1000.0, &AtomicSizes::EMPTY);
        assert_eq!(lines.len(), 2);
        for (i, line) in lines.iter().enumerate() {
            let mut seen = vec![false; depth];
            let mut count = 0;
            for fragment in &line.fragments {
                if let RecordKind::InlineBox { box_index, .. } = fragment.kind {
                    seen[box_index as usize] = true;
                    count += 1;
                }
            }
            assert!(seen.into_iter().all(|present| present));
            // Nested isolates can split boxes on the first line. On the
            // second line each cloned box still has one fragment.
            if !nested || i == 1 {
                assert_eq!(count, depth);
            }
        }
        let visits = ANCESTOR_VISITS.with(|c| c.get());
        let work = ISOLATE_WORK.with(|c| c.get());
        eprintln!("depth={depth} ancestor visits={visits} isolate work={work}");
        assert!(work <= 6 * depth);
        assert!(visits <= 2 * depth);
    }
}

#[test]
fn logical_continuation_keeps_parent_records_when_inner_box_closes_first() {
    use crate::{
        LayoutContext, ParagraphBuilder,
        limits::Limits,
        node::{InlineEdges, TextSource},
        style::{InlineStyle, ParagraphStyle},
    };
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut builder = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
    let style = InlineStyle::default();
    let source = TextSource::Generated { node: NodeId(4) };
    builder
        .open_inline(NodeId(1), &style, InlineEdges::default())
        .open_inline(NodeId(2), &style, InlineEdges::default())
        .push_text(source, "a")
        .push_forced_break(NodeId(3))
        .close_inline()
        .push_text(source, "b")
        .close_inline();
    let mut cx = LayoutContext::new();
    let paragraph = builder.build(&mut cx, &fonts).unwrap();
    let lines = paragraph.break_all(&mut cx, &Default::default(), 1000.0, &AtomicSizes::EMPTY);
    assert_eq!(lines.len(), 2);
    let boxes: Vec<_> = lines[1]
        .fragments
        .iter()
        .filter_map(|record| match record.kind {
            RecordKind::InlineBox {
                box_index, parent, ..
            } => Some((box_index, parent)),
            _ => None,
        })
        .collect();
    assert_eq!(boxes, [(0, None), (1, Some(0))]);
}

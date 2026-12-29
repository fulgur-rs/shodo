//! Mapping between caller text offsets (UTF-8 bytes within a node's text)
//! and offsets in the processed text shodo lays out. White-space collapsing
//! removes characters and text-transform can change lengths, so the mapping
//! is a list of runs.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::OnceLock;

use crate::limits::LimitExceeded;
#[cfg(test)]
use crate::limits::LimitKind;
#[cfg(test)]
use crate::limits::Limits;
use crate::node::NodeId;

/// Logical producer payload plus reservations for private query indexes.
/// Records retired during processing remain charged. Capacity/allocator
/// overhead is excluded, as with the resolved-style payload budget.
#[derive(Clone, Default)]
pub(crate) struct MappingCost {
    pub(crate) used: u64,
}

impl MappingCost {
    pub(crate) fn charge_with(
        &mut self,
        amount: u64,
        mut charge_owner: impl FnMut(u64) -> Result<(), LimitExceeded>,
    ) -> Result<(), LimitExceeded> {
        charge_owner(amount)?;
        self.used = self.used.saturating_add(amount);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingKind {
    /// Same length on both sides.
    Identity,
    /// Removed by white-space collapsing; `text` is empty.
    Collapsed,
    /// Length changed (for example `ß` to `SS`); indivisible.
    Expanded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappingUnit {
    pub kind: MappingKind,
    pub node: NodeId,
    pub dom: Range<u32>,
    pub text: Range<u32>,
}

/// Which side of a boundary a position belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affinity {
    Upstream,
    Downstream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOrigin {
    Dom {
        node: NodeId,
        offset: u32,
    },
    /// Generated content, atomics and control characters have no DOM offset.
    Generated {
        node: NodeId,
    },
}

#[derive(Default)]
/// Offset queries lazily retain private interval indexes. Original record order
/// decides ambiguous source overlaps; clones start without retained indexes.
pub struct OffsetMapping {
    units: Vec<MappingUnit>,
    generated: Vec<(Range<u32>, NodeId)>,
    index: OnceLock<MappingIndex>,
    generated_by_node: OnceLock<Box<[GeneratedSourceRange]>>,
}

impl std::fmt::Debug for OffsetMapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OffsetMapping")
            .field("units", &self.units)
            .field("generated", &self.generated)
            .field("index", &self.index)
            .finish()
    }
}

impl Clone for OffsetMapping {
    fn clone(&self) -> Self {
        Self {
            units: self.units.clone(),
            generated: self.generated.clone(),
            index: OnceLock::new(),
            generated_by_node: OnceLock::new(),
        }
    }
}

impl PartialEq for OffsetMapping {
    fn eq(&self, other: &Self) -> bool {
        self.units == other.units && self.generated == other.generated
    }
}
impl Eq for OffsetMapping {}

#[derive(Debug, Default)]
struct MappingIndex {
    dom: BTreeMap<NodeId, RangeIndex>,
    text: RangeIndex,
    generated: RangeIndex,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GeneratedSourceRange {
    pub(crate) node: NodeId,
    pub(crate) start: u32,
    pub(crate) end: u32,
}

#[derive(Debug)]
struct IndexedRange {
    start: u32,
    end: u32,
    ordinal: usize,
    subtree_end: u32,
    subtree_first: usize,
}

/// Balanced interval tree in start order. Source offsets can be reused or
/// supplied out of order, and transform spans can overlap. Subtree bounds
/// prune unrelated ranges while original ordinals preserve tie-breaking.
#[derive(Debug, Default)]
struct RangeIndex {
    ranges: Vec<IndexedRange>,
    ends: Vec<(u32, usize)>,
}

// Reserve the original record, both DOM/text range and end arrays, source
// grouping scratch and logical BTreeMap entries. Charging entries per unit
// conservatively covers both repeated and distinct source nodes. Query
// construction stays lazy and infallible after producer admission.
const INDEX_RANGE_BYTES: u64 = INDEXED_RANGE_BYTES + RANGE_END_BYTES;
const UNIT_BYTES: u64 = std::mem::size_of::<MappingUnit>() as u64
    + SOURCE_RECORD_BYTES
    + SOURCE_GROUP_BYTES
    + DOM_INDEX_BYTES
    + 2 * INDEX_RANGE_BYTES;

crate::logical::logical_sizes! {
    INDEXED_RANGE_BYTES: IndexedRange = 32;
    RANGE_END_BYTES: (u32, usize) = 16;
    SOURCE_RECORD_BYTES: (Range<u32>, usize) = 16;
    SOURCE_GROUP_BYTES: (NodeId, Vec<(Range<u32>, usize)>) = 32;
    DOM_INDEX_BYTES: (NodeId, RangeIndex) = 56;
}
// Reserve the source record, its text interval index, and the lazy node-ordered
// ranges used by accessibility source inversion.
const GENERATED_BYTES: u64 = std::mem::size_of::<(Range<u32>, NodeId)>() as u64
    + INDEX_RANGE_BYTES
    + std::mem::size_of::<GeneratedSourceRange>() as u64;

pub(crate) const TRANSFORM_SPAN_BYTES: u64 = std::mem::size_of::<TransformSpan>() as u64;
pub(crate) const INDIVISIBLE_BYTES: u64 = std::mem::size_of::<Range<u32>>() as u64;

impl RangeIndex {
    fn new(records: impl IntoIterator<Item = (Range<u32>, usize)>) -> Self {
        let mut ranges: Vec<_> = records
            .into_iter()
            .map(|(range, ordinal)| IndexedRange {
                start: range.start,
                end: range.end,
                ordinal,
                subtree_end: range.end,
                subtree_first: ordinal,
            })
            .collect();
        let mut ends: Vec<_> = ranges.iter().map(|r| (r.end, r.ordinal)).collect();
        ends.sort_unstable();
        ranges.sort_unstable_by_key(|r| (r.start, r.ordinal));
        Self::annotate(&mut ranges);
        Self { ranges, ends }
    }

    fn annotate(ranges: &mut [IndexedRange]) -> (u32, usize) {
        if ranges.is_empty() {
            return (0, usize::MAX);
        }
        let middle = ranges.len() / 2;
        let (left, rest) = ranges.split_at_mut(middle);
        let (root, right) = rest.split_first_mut().unwrap();
        let (left_end, left_first) = Self::annotate(left);
        let (right_end, right_first) = Self::annotate(right);
        root.subtree_end = root.end.max(left_end).max(right_end);
        root.subtree_first = root.ordinal.min(left_first).min(right_first);
        (root.subtree_end, root.subtree_first)
    }

    fn first_containing(&self, offset: u32, strict_start: bool) -> Option<usize> {
        let through = self.ranges.partition_point(|r| {
            #[cfg(test)]
            tests::visit();
            r.start < offset || !strict_start && r.start == offset
        });
        let mut found = usize::MAX;
        self.find(0, self.ranges.len(), through, offset, &mut found);
        (found != usize::MAX).then_some(found)
    }

    fn find(&self, begin: usize, end: usize, through: usize, offset: u32, found: &mut usize) {
        if begin >= end || begin >= through {
            return;
        }
        #[cfg(test)]
        tests::visit();
        let middle = begin + (end - begin) / 2;
        let root = &self.ranges[middle];
        if root.subtree_end <= offset || root.subtree_first >= *found {
            return;
        }
        if middle < through && offset < root.end {
            *found = (*found).min(root.ordinal);
        }
        self.find(begin, middle, through, offset, found);
        self.find(middle + 1, end, through, offset, found);
    }

    /// All closed intervals, including source endpoints and empty ranges.
    fn for_each_closed(&self, offset: u32, mut visit: impl FnMut(usize)) {
        let through = self.ranges.partition_point(|r| {
            #[cfg(test)]
            tests::visit();
            r.start <= offset
        });
        self.visit_closed(0, self.ranges.len(), through, offset, &mut visit);
    }

    fn visit_closed(
        &self,
        begin: usize,
        end: usize,
        through: usize,
        offset: u32,
        visit: &mut impl FnMut(usize),
    ) {
        if begin >= end || begin >= through {
            return;
        }
        #[cfg(test)]
        tests::visit();
        let middle = begin + (end - begin) / 2;
        let root = &self.ranges[middle];
        if root.subtree_end < offset {
            return;
        }
        if middle < through && offset <= root.end {
            visit(root.ordinal);
        }
        self.visit_closed(begin, middle, through, offset, visit);
        self.visit_closed(middle + 1, end, through, offset, visit);
    }

    fn last_end(&self, offset: u32) -> Option<usize> {
        let through = self.ends.partition_point(|(end, _)| {
            #[cfg(test)]
            tests::visit();
            *end <= offset
        });
        self.ends
            .get(through.checked_sub(1)?)
            .filter(|(end, _)| *end == offset)
            .map(|(_, ordinal)| *ordinal)
    }

    fn last_start(&self, offset: u32) -> Option<usize> {
        let through = self.ranges.partition_point(|r| {
            #[cfg(test)]
            tests::visit();
            r.start <= offset
        });
        self.ranges
            .get(through.checked_sub(1)?)
            .filter(|r| r.start == offset)
            .map(|r| r.ordinal)
    }
}

/// A scalar transform, or a coalesced byte-preserving sequence. Expanded
/// spans also cover one-to-many scalar changes with equal UTF-8 byte lengths.
#[derive(Clone)]
pub(crate) struct TransformSpan {
    pub(crate) old: Range<u32>,
    pub(crate) new: Range<u32>,
    pub(crate) kind: MappingKind,
}

impl TransformSpan {
    pub(crate) fn source_position(spans: &[Self], pos: u32) -> u32 {
        let index = spans.partition_point(|s| s.new.end <= pos);
        let Some(span) = spans.get(index) else {
            return spans.last().map_or(0, |s| s.old.end);
        };
        match span.kind {
            MappingKind::Identity => span.old.start + pos.saturating_sub(span.new.start),
            _ => span.old.start,
        }
    }

    pub(crate) fn map_position(spans: &[Self], pos: u32) -> u32 {
        let index = spans.partition_point(|s| s.old.end <= pos);
        let Some(span) = spans.get(index) else {
            return spans.last().map_or(0, |s| s.new.end);
        };
        match span.kind {
            MappingKind::Identity => span.new.start + pos.saturating_sub(span.old.start),
            _ => span.new.start,
        }
    }
}

impl OffsetMapping {
    pub(crate) fn single_cost(source: crate::node::TextSource) -> u64 {
        match source {
            crate::node::TextSource::Dom { .. } => UNIT_BYTES,
            crate::node::TextSource::Generated { .. } => GENERATED_BYTES,
        }
    }

    /// One nonempty, untransformed input whose mapping was admitted at build.
    pub(crate) fn single(source: crate::node::TextSource, len: u32) -> Self {
        match source {
            crate::node::TextSource::Dom { node, offset } => Self {
                units: vec![MappingUnit {
                    kind: MappingKind::Identity,
                    node,
                    dom: offset..offset.saturating_add(len),
                    text: 0..len,
                }],
                ..Default::default()
            },
            crate::node::TextSource::Generated { node } => Self {
                generated: vec![(0..len, node)],
                ..Default::default()
            },
        }
    }

    pub(crate) fn rebind_nodes(
        &self,
        mut map: impl FnMut(NodeId) -> Option<NodeId>,
    ) -> Option<Self> {
        // Cloning discards both indexes keyed by the original node IDs.
        let mut rebound = self.clone();
        for unit in &mut rebound.units {
            unit.node = map(unit.node)?;
        }
        for (_, node) in &mut rebound.generated {
            *node = map(*node)?;
        }
        Some(rebound)
    }

    /// Generated ranges for one node touching the closed line interval.
    /// Build the index lazily so DOM-only mappings pay no index-build
    /// or retained-allocation cost.
    pub(crate) fn generated_source_ranges(
        &self,
        node: NodeId,
        line: &Range<u32>,
    ) -> &[GeneratedSourceRange] {
        let ranges = self.generated_by_node.get_or_init(|| {
            let mut ranges = self
                .generated
                .iter()
                .filter(|(range, _)| !range.is_empty())
                .map(|(range, node)| GeneratedSourceRange {
                    node: *node,
                    start: range.start,
                    end: range.end,
                })
                .collect::<Vec<_>>();
            ranges.sort_unstable_by_key(|range| (range.node, range.start, range.end));
            let mut merged = 0;
            for read in 0..ranges.len() {
                let range = ranges[read];
                if merged > 0
                    && ranges[merged - 1].node == range.node
                    && range.start <= ranges[merged - 1].end
                {
                    ranges[merged - 1].end = ranges[merged - 1].end.max(range.end);
                } else {
                    ranges[merged] = range;
                    merged += 1;
                }
            }
            ranges.truncate(merged);
            ranges.into_boxed_slice()
        });
        // Merging makes both endpoints monotone within each node. Keep
        // touching endpoints for carets on either side of a line break.
        let first = ranges.partition_point(|r| (r.node, r.end) < (node, line.start));
        let last = ranges.partition_point(|r| (r.node, r.start) <= (node, line.end));
        &ranges[first..last]
    }

    fn index(&self) -> &MappingIndex {
        self.index.get_or_init(|| {
            let mut sources: BTreeMap<NodeId, Vec<(Range<u32>, usize)>> = BTreeMap::new();
            for (i, unit) in self.units.iter().enumerate() {
                sources
                    .entry(unit.node)
                    .or_default()
                    .push((unit.dom.clone(), i));
            }
            MappingIndex {
                dom: sources
                    .into_iter()
                    .map(|(node, ranges)| (node, RangeIndex::new(ranges)))
                    .collect(),
                text: RangeIndex::new(
                    self.units
                        .iter()
                        .enumerate()
                        .filter(|(_, u)| u.kind != MappingKind::Collapsed)
                        .map(|(i, u)| (u.text.clone(), i)),
                ),
                generated: RangeIndex::new(
                    self.generated
                        .iter()
                        .enumerate()
                        .filter(|(_, (range, _))| !range.is_empty())
                        .map(|(i, (range, _))| (range.clone(), i)),
                ),
            }
        })
    }

    /// Every inverse candidate in this dataset, normalized to the requested
    /// source side before a caller restricts candidates to accepted lines.
    pub(crate) fn source_candidates(
        &self,
        node: NodeId,
        offset: u32,
        requested: Affinity,
    ) -> Vec<(u32, Affinity)> {
        let mut candidates = Vec::new();
        let Some(ranges) = self.index().dom.get(&node) else {
            return candidates;
        };
        let candidate = |ordinal: usize| {
            let unit = &self.units[ordinal];
            let interior = unit.dom.start < offset && offset < unit.dom.end;
            let (text, affinity) = if offset == unit.dom.end {
                (unit.text.end, Affinity::Upstream)
            } else {
                match unit.kind {
                    MappingKind::Identity => (
                        unit.text.start.saturating_add(offset - unit.dom.start),
                        if interior {
                            requested
                        } else {
                            Affinity::Downstream
                        },
                    ),
                    MappingKind::Collapsed => (unit.text.end, Affinity::Downstream),
                    MappingKind::Expanded => (unit.text.start, Affinity::Downstream),
                }
            };
            (text, affinity, interior)
        };
        let mut preferred = false;
        ranges.for_each_closed(offset, |ordinal| {
            let (_, affinity, interior) = candidate(ordinal);
            preferred |= interior || affinity == requested;
        });
        ranges.for_each_closed(offset, |ordinal| {
            let (text, affinity, interior) = candidate(ordinal);
            if interior || affinity == requested || !preferred {
                candidates.push((text, affinity));
            }
        });
        candidates.sort_unstable_by_key(|&(text, _)| text);
        candidates
    }

    pub(crate) fn remap_text(
        &mut self,
        spans: &[TransformSpan],
        mut charge: impl FnMut(u64, u32) -> Result<(), LimitExceeded>,
    ) -> Result<(), LimitExceeded> {
        self.index.take();
        let units = std::mem::take(&mut self.units);
        let generated = std::mem::take(&mut self.generated);
        for unit in units {
            if unit.kind != MappingKind::Identity {
                // Transfer an already admitted record; no new logical record
                // or index allowance is needed for this unchanged unit.
                self.append_unit(MappingUnit {
                    text: TransformSpan::map_position(spans, unit.text.start)
                        ..TransformSpan::map_position(spans, unit.text.end),
                    ..unit
                });
                continue;
            }
            let first = spans.partition_point(|s| s.old.end <= unit.text.start);
            for span in &spans[first..] {
                if span.old.start >= unit.text.end {
                    break;
                }
                let begin = span.old.start.max(unit.text.start);
                let end = span.old.end.min(unit.text.end);
                let new_text = if span.kind == MappingKind::Identity {
                    span.new.start + begin - span.old.start..span.new.start + end - span.old.start
                } else {
                    span.new.clone()
                };
                if begin == unit.text.start && end == unit.text.end {
                    // One-for-one replacement carries the original record's
                    // full index reservation; splitting requires new admission.
                    self.append_unit(MappingUnit {
                        kind: span.kind,
                        text: new_text,
                        ..unit
                    });
                    break;
                }
                self.try_push_unit(
                    MappingUnit {
                        kind: span.kind,
                        node: unit.node,
                        dom: unit.dom.start.saturating_add(begin - unit.text.start)
                            ..unit.dom.start.saturating_add(end - unit.text.start),
                        text: new_text,
                    },
                    |bytes| charge(bytes, begin),
                )?;
            }
        }
        for (range, node) in generated {
            self.append_generated(
                TransformSpan::map_position(spans, range.start)
                    ..TransformSpan::map_position(spans, range.end),
                node,
            );
        }
        Ok(())
    }

    pub(crate) fn try_push_unit(
        &mut self,
        unit: MappingUnit,
        mut charge: impl FnMut(u64) -> Result<(), LimitExceeded>,
    ) -> Result<(), LimitExceeded> {
        if !self.units.last().is_some_and(|last| {
            last.kind == unit.kind
                && unit.kind != MappingKind::Expanded
                && last.node == unit.node
                && last.dom.end == unit.dom.start
                && last.text.end == unit.text.start
        }) {
            charge(UNIT_BYTES)?;
        }
        self.append_unit(unit);
        Ok(())
    }

    fn append_unit(&mut self, unit: MappingUnit) {
        self.index.take();
        if let Some(last) = self.units.last_mut()
            && last.kind == unit.kind
            && unit.kind != MappingKind::Expanded
            && last.node == unit.node
            && last.dom.end == unit.dom.start
            && last.text.end == unit.text.start
        {
            last.dom.end = unit.dom.end;
            last.text.end = unit.text.end;
            return;
        }
        self.units.push(unit);
    }

    pub(crate) fn try_push_generated(
        &mut self,
        text: Range<u32>,
        node: NodeId,
        mut charge: impl FnMut(u64) -> Result<(), LimitExceeded>,
    ) -> Result<(), LimitExceeded> {
        if !self
            .generated
            .last()
            .is_some_and(|(last, last_node)| *last_node == node && last.end == text.start)
        {
            charge(GENERATED_BYTES)?;
        }
        self.append_generated(text, node);
        Ok(())
    }

    fn append_generated(&mut self, text: Range<u32>, node: NodeId) {
        self.index.take();
        if self.generated_by_node.get().is_some() {
            self.generated_by_node.take();
        }
        if let Some((last, last_node)) = self.generated.last_mut()
            && *last_node == node
            && last.end == text.start
        {
            last.end = text.end;
            return;
        }
        self.generated.push((text, node));
    }

    #[cfg(test)]
    pub(crate) fn push_unit(&mut self, unit: MappingUnit) {
        self.try_push_unit(unit, |_| Ok(())).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn push_generated(&mut self, text: Range<u32>, node: NodeId) {
        self.try_push_generated(text, node, |_| Ok(())).unwrap();
    }

    pub fn units(&self) -> &[MappingUnit] {
        &self.units
    }

    /// DOM ownership in processed source order. Producer records and scalar
    /// remapping keep both text endpoints nondecreasing, including collapsed
    /// gaps. Binary searches restrict each line query to its local records.
    pub(crate) fn dom_owners(
        &self,
        text: Range<u32>,
    ) -> impl Iterator<Item = (NodeId, Range<u32>)> + '_ {
        let begin = self
            .units
            .partition_point(|unit| unit.text.end < text.start);
        let end = self
            .units
            .partition_point(|unit| unit.text.start <= text.end);
        let mut sources = self.units[begin..end]
            .iter()
            .filter_map(move |unit| {
                let dom = match unit.kind {
                    MappingKind::Collapsed => {
                        let at = unit.text.start;
                        // Gaps belong upstream, except at the paragraph start.
                        if !(text.start < at && at <= text.end || text.start == 0 && at == 0) {
                            return None;
                        }
                        unit.dom.clone()
                    }
                    MappingKind::Identity | MappingKind::Expanded => {
                        let start = unit.text.start.max(text.start);
                        let end = unit.text.end.min(text.end);
                        if start >= end {
                            return None;
                        }
                        if unit.kind == MappingKind::Identity {
                            unit.dom
                                .start
                                .saturating_add(start - unit.text.start)
                                .min(unit.dom.end)
                                ..unit
                                    .dom
                                    .start
                                    .saturating_add(end - unit.text.start)
                                    .min(unit.dom.end)
                        } else {
                            unit.dom.clone()
                        }
                    }
                };
                (!dom.is_empty()).then_some((unit.node, dom))
            })
            .peekable();
        std::iter::from_fn(move || {
            let (node, mut dom) = sources.next()?;
            while let Some((next_node, next_dom)) = sources.peek()
                && *next_node == node
                && next_dom.start <= dom.end
                && dom.start <= next_dom.end
            {
                let (_, next) = sources.next().unwrap();
                dom.start = dom.start.min(next.start);
                dom.end = dom.end.max(next.end);
            }
            Some((node, dom))
        })
    }

    /// Processed-text offset of a caller offset. Offsets inside a collapsed
    /// run map to the end of the gap; offsets inside an expanded run round to
    /// its start.
    pub fn dom_to_text(&self, node: NodeId, offset: u32) -> Option<(u32, Affinity)> {
        let index = self.index().dom.get(&node)?;
        if let Some(i) = index.first_containing(offset, false) {
            let u = &self.units[i];
            // Caller offsets can already be clamped near u32::MAX.
            let text = match u.kind {
                MappingKind::Identity => u.text.start.saturating_add(offset - u.dom.start),
                MappingKind::Collapsed => u.text.end,
                MappingKind::Expanded => u.text.start,
            };
            return Some((text, Affinity::Downstream));
        }
        index
            .last_end(offset)
            .map(|i| (self.units[i].text.end, Affinity::Upstream))
    }

    /// Caller offset of a processed-text offset.
    pub fn text_to_dom(&self, offset: u32, affinity: Affinity) -> Option<TextOrigin> {
        let index = self.index();
        let generated = |i: usize| TextOrigin::Generated {
            node: self.generated[i].1,
        };
        if let Some(i) = index.generated.first_containing(offset, true) {
            return Some(generated(i));
        }
        let downstream = index
            .generated
            .last_start(offset)
            .map(generated)
            .or_else(|| {
                let u = &self.units[index.text.first_containing(offset, false)?];
                let dom = match u.kind {
                    MappingKind::Identity => u.dom.start.saturating_add(offset - u.text.start),
                    _ => u.dom.start,
                };
                Some(TextOrigin::Dom {
                    node: u.node,
                    offset: dom,
                })
            });
        let upstream = index
            .text
            .last_end(offset)
            .map(|i| {
                let u = &self.units[i];
                TextOrigin::Dom {
                    node: u.node,
                    offset: u.dom.end,
                }
            })
            .or_else(|| index.generated.last_end(offset).map(generated));
        match affinity {
            Affinity::Upstream => upstream.or(downstream),
            Affinity::Downstream => downstream.or(upstream),
        }
    }
}

#[cfg(test)]
#[path = "mapping/tests.rs"]
pub(crate) mod tests;

//! Actual retained unit advances and visual spacing indexed by source range.
//! Tabs extend a prefix cache for their actual selected start; caller atomics
//! are indexed under their revision. Source-clipped shared clusters and
//! discretionary hyphens use bounded selected windows and a replaced spacing
//! leaf. A source-clipped shaping cluster corrects its own slices, keeping the
//! remainder of the range indexed.
//!
//! Every query charges the reshape budget and `Saturation` exactly as a
//! cold query of the same paragraph and range would, whatever earlier
//! queries left in the caches (as `windows` charges edge window cache hits):
//! a `blocks` hit replays the recorded effects of its measurement, and the
//! range costs and tab prefix keep their saturation per unit and per tab
//! step, charged for the units and tabs of each query's own range.
use crate::context::count;
mod cursor;
#[cfg(test)]
#[path = "range_cursor_tests.rs"]
mod cursor_tests;
mod spacing_index;
pub(super) use cursor::Cursor;

use super::spacing_summary::raw;
use crate::LayoutContext;
use crate::analysis::units::{BreakClass, UnitKind};
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::{AtomicSizes, ParagraphData};
use spacing_index::SpacingIndex;
use std::ops::Range;

type BlockKey = (u64, usize, usize, usize);

#[derive(Debug, Default)]
pub(crate) struct RangeCache {
    pub(crate) caches: Caches,
    /// Invalidations: caches cleared (`begin` with a new root,
    /// `vacate_slots`). Fills need no counter: a query's side effects do not
    /// depend on what the caches hold, so a measurement recorded before a
    /// fill replays exactly after it. Reuse across measurements
    /// (`ruby::accumulate`) still resets on an invalidation, conservatively.
    epoch: u64,
    /// The caches of the same dataset under the previous atomic revision.
    /// `intrinsic_sizes` measures min and max content with separate atomics
    /// and switches at every forced break and cleared float. Keeping only
    /// one cache rebuilt the paragraph's indexes at every switch, making the
    /// work quadratic in paragraph size. At most one is kept, and only
    /// once the revisions alternate (holding both costs memory and fresh
    /// allocations, measurably slower for a single switch).
    alt: Option<Box<Caches>>,
    /// The root whose caches the last revision change of the same dataset
    /// dropped. Returning to it starts keeping `alt`.
    dropped: Option<(u64, usize, u64)>,
    /// Override of `MAX_BLOCKS`.
    #[cfg(test)]
    pub(crate) block_cap: Option<usize>,
}

/// The caches of one root; `RangeCache::begin` stashes them whole.
#[derive(Debug, Default)]
pub(crate) struct Caches {
    root: Option<(u64, usize, u64)>,
    sets: crate::hashing::FastMap<(u64, usize), Costs>,
    /// Value slots: a query moves the index out and back without removing the
    /// key, so the map is not rehashed per query. An empty slot is rebuilt.
    pub(super) metrics:
        crate::hashing::FastMap<(u64, usize), Option<Box<super::metric_index::MetricIndex>>>,
    /// Block sizes whose measurement had no side effects (`Effects::is_empty`).
    blocks: crate::hashing::FastMap<BlockKey, BlockMeasure>,
    /// Block sizes with the effects of their measurement, replayed on a hit
    /// through the exact `line::replay` gate. Kept apart so the common entry
    /// without effects stays as small as before.
    block_effects: crate::hashing::FastMap<BlockKey, (BlockMeasure, crate::line::replay::Effects)>,
    pub(crate) neighbors:
        crate::hashing::FastMap<(u64, usize), Option<Box<crate::ruby::overhang::NeighborIndex>>>,
}

impl Caches {
    /// Empty every map, keeping its capacity and the root.
    fn clear(&mut self) {
        self.sets.clear();
        self.metrics.clear();
        self.blocks.clear();
        self.block_effects.clear();
        self.neighbors.clear();
    }
}

/// Entries kept in `blocks` and `block_effects` together. Reaching it clears
/// both before the next insert. A hit has exactly the side effects of a
/// fresh measurement, so clearing changes no result, charge or
/// warning, only how often a block is measured. At most about 16,384 × 60
/// bytes (key, value and `Effects`), roughly 1 MiB.
const MAX_BLOCKS: usize = 16_384;

/// A clear releases maps whose capacity grew beyond this.
const RETAINED_BLOCKS: usize = 256;

impl RangeCache {
    fn block_cap(&self) -> usize {
        #[cfg(test)]
        if let Some(cap) = self.block_cap {
            return cap;
        }
        MAX_BLOCKS
    }

    /// Entries in the block caches.
    #[cfg(test)]
    pub(crate) fn block_entries(&self) -> usize {
        self.caches.blocks.len() + self.caches.block_effects.len()
    }

    /// Make room for one more block entry under `key`.
    fn reserve_block(&mut self, key: &BlockKey) {
        if self.caches.blocks.contains_key(key) || self.caches.block_effects.contains_key(key) {
            return;
        }
        if self.caches.blocks.len() + self.caches.block_effects.len() < self.block_cap() {
            return;
        }
        self.caches.blocks.clear();
        self.caches.block_effects.clear();
        if self.caches.blocks.capacity() > RETAINED_BLOCKS {
            self.caches.blocks.shrink_to(RETAINED_BLOCKS);
        }
        if self.caches.block_effects.capacity() > RETAINED_BLOCKS {
            self.caches.block_effects.shrink_to(RETAINED_BLOCKS);
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(crate) fn begin(&mut self, data: &ParagraphData, atomics: &AtomicSizes) {
        let root = (
            data.id,
            data as *const ParagraphData as usize,
            atomics.revision,
        );
        // Most line candidates revisit the root itself. Only a different
        // dataset needs the nested annotation lookups below.
        if self.caches.root == Some(root) {
            return;
        }
        // Retained nested annotation layout revisits datasets already indexed
        // as children of this root. Keep their scalar tables together, without
        // treating child materialization as a new independent paragraph. A new
        // dataset replaces the whole cache; a changed atomic revision of the
        // same dataset stashes it, and the stashed revision comes back whole.
        let key = (root.0, root.1);
        if self.caches.root.is_some_and(|owner| owner.2 == root.2)
            && (self.caches.sets.contains_key(&key)
                || self.caches.metrics.contains_key(&key)
                || self.caches.neighbors.contains_key(&key))
        {
            return;
        }
        let same_dataset = self
            .caches
            .root
            .is_some_and(|owner| (owner.0, owner.1) == (root.0, root.1));
        if same_dataset {
            if let Some(mut alt) = self.alt.take() {
                if alt.root == Some(root) {
                    // Both revisions' caches stay whole: no invalidation.
                    // Memo and accumulator keys include the atomic revision,
                    // so their entries only ever meet their own revision's
                    // caches.
                    std::mem::swap(&mut self.caches, &mut alt);
                    self.alt = Some(alt);
                    return;
                }
                // A third revision: the stashed one is dropped below.
            } else if self.dropped == Some(root) {
                // Back to the revision dropped last: the revisions alternate,
                // so keep the current caches for the next switch. A single
                // switch (the usual intrinsic call) keeps nothing extra.
                self.alt = Some(Box::new(std::mem::take(&mut self.caches)));
                self.caches.root = Some(root);
                self.invalidate();
                return;
            }
        }
        self.dropped = if same_dataset { self.caches.root } else { None };
        self.caches.clear();
        self.alt = None;
        self.caches.root = Some(root);
        self.invalidate();
    }

    /// Empty every index slot while keeping its key. The scalar caches are
    /// cleared too, so a repeated query must go through the vacated slots
    /// instead of being answered from a cached result.
    #[cfg(test)]
    pub(crate) fn vacate_slots(&mut self) {
        self.alt = None;
        self.dropped = None;
        self.caches.sets.clear();
        self.caches.blocks.clear();
        self.caches.block_effects.clear();
        self.caches
            .metrics
            .values_mut()
            .for_each(|slot| *slot = None);
        self.caches
            .neighbors
            .values_mut()
            .for_each(|slot| *slot = None);
        self.invalidate();
    }

    /// Both index maps are populated and every slot holds an index.
    #[cfg(test)]
    pub(crate) fn slots_filled(&self) -> bool {
        !self.caches.metrics.is_empty()
            && !self.caches.neighbors.is_empty()
            && self.caches.metrics.values().all(Option::is_some)
            && self.caches.neighbors.values().all(Option::is_some)
    }
}

/// Cache only scalar block measurements, never child Lines or lane cursors.
/// Actual edge-window run instances supply fallback font metrics, matching
/// retained output without constructing glyph buffers for each fit probe.
///
/// A hit has the side effects of the measurement it stands for: an entry
/// with effects replays them only when `line::replay` proves that measuring
/// again would do exactly that (same budget outcomes, no warning), and is
/// measured again otherwise. A measurement that warned is not stored.
#[cfg(test)]
pub(crate) fn block_size(
    data: &ParagraphData,
    range: Range<usize>,
    ruby: &crate::ruby::measure::RubyMeasure,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> LayoutUnit {
    block_measure(data, range, ruby, atomics, cx, sat).size
}

/// Block size, baseline and em edges of a line over `range`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlockMeasure {
    pub(crate) size: LayoutUnit,
    /// Baseline from the block start.
    pub(crate) baseline: LayoutUnit,
    /// Em edges of the glyphs and atomic inlines, from the baseline.
    pub(crate) em: Option<crate::ruby::geometry::Bounds>,
}

/// [`block_size`] with the baseline and em edges that ruby annotations stack
/// on, under the same cache.
pub(crate) fn block_measure(
    data: &ParagraphData,
    range: Range<usize>,
    ruby: &crate::ruby::measure::RubyMeasure,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> BlockMeasure {
    let key = (
        data.id,
        data as *const ParagraphData as usize,
        range.start,
        range.end,
    );
    if let Some(measure) = cx.ruby_ranges.caches.blocks.get(&key) {
        return *measure;
    }
    let lookup = cx
        .ruby_ranges
        .caches
        .block_effects
        .get(&key)
        .copied()
        .map(|(height, effects)| (height, effects, None));
    super::replay::Memo::default()
        .cached(
            cx,
            sat,
            &mut (),
            lookup,
            |_, _, _| None,
            |_, cx, sat| {
                (
                    measure_block(data, range, ruby, atomics, cx, sat),
                    super::replay::Store::All,
                )
            },
            |_, cx, height, effects| {
                let cache = &mut cx.ruby_ranges;
                if effects.is_some() {
                    cache.reserve_block(&key);
                }
                match effects {
                    Some(effects) if effects.is_empty() => {
                        cache.caches.block_effects.remove(&key);
                        cache.caches.blocks.insert(key, height);
                    }
                    Some(effects) => {
                        debug_assert!(!cache.caches.blocks.contains_key(&key));
                        cache.caches.block_effects.insert(key, (height, effects));
                    }
                    None => {
                        cache.caches.block_effects.remove(&key);
                    }
                }
                height
            },
        )
        .value
}

fn measure_block(
    data: &ParagraphData,
    range: Range<usize>,
    ruby: &crate::ruby::measure::RubyMeasure,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> BlockMeasure {
    let (metrics, mut em) = super::metric_index::measure_em(data, range, atomics, cx, sat);
    let mut bounds = crate::ruby::geometry::Bounds {
        top: LayoutUnit::ZERO.sub(metrics.baseline, sat),
        bottom: metrics.block_size.sub(metrics.baseline, sat),
    };
    for fragment in &ruby.fragments {
        if fragment.has_content {
            bounds = bounds.union(fragment.contribution);
            // Outer levels rest on a nested ruby's readings and moved marks,
            // as Blink stacks nested annotation levels above their container's.
            let stack = fragment.marked_stack;
            em = Some(em.map_or(stack, |e| e.union(stack)));
        }
    }
    BlockMeasure {
        size: bounds.height(sat),
        baseline: LayoutUnit::ZERO.sub(bounds.top, sat),
        em,
    }
}

#[derive(Debug)]
pub(crate) struct Index {
    advances: Vec<i64>,
    spacing: SpacingIndex,
    hanging_advances: Vec<i64>,
    hanging_units: Vec<usize>,
    /// Lower bound for the hanging suffix at each possible line end.
    hanging_stop: Vec<usize>,
    atomics: Vec<usize>,
    /// Absent when no inline box can obstruct preserved spaces.
    obstructed: Option<Box<[bool]>>,
    /// Units whose width saturated while the costs were built, with the
    /// running (wrapping) saturation through each: a query charges those of
    /// its own range. Empty for ordinary paragraphs.
    saturated: Vec<(usize, Saturation)>,
    tabs: Vec<usize>,
}

#[derive(Debug)]
struct Costs {
    index: std::sync::Arc<Index>,
    atomic_advances: cursor::Prefix,
    bad_atomics: Vec<usize>,
    tab_prefix: Option<TabPrefix>,
    saturated: Vec<(usize, Saturation)>,
}

impl Costs {
    fn advance(&self, end: usize) -> i64 {
        self.index.advances[end] + self.atomic_advances.before(end)
    }

    fn saturation(&self, range: &Range<usize>) -> Saturation {
        let mut value = self.index.saturation(range);
        let through = |end| match self.saturated.partition_point(|(i, _)| *i < end) {
            0 => Saturation::default(),
            k => self.saturated[k - 1].1,
        };
        value.absorb(through(range.end).since(through(range.start)));
        value
    }
}

impl Index {
    pub(super) fn unbreakable(&self) -> Option<LayoutUnit> {
        match self.spacing {
            SpacingIndex::Neutral(_, width) => width,
            _ => None,
        }
    }
    pub(super) fn unbroken_summary(&self, data: &ParagraphData) -> super::spacing_summary::Summary {
        self.spacing.summary(data, 0..data.units.len(), None)
    }

    pub(super) fn obstructed(&self, end: usize) -> bool {
        self.obstructed.as_ref().is_some_and(|table| table[end])
    }

    /// Saturation of building the units of `range`.
    fn saturation(&self, range: &Range<usize>) -> Saturation {
        let through = |end: usize| match self.saturated.partition_point(|(i, _)| *i < end) {
            0 => Saturation::default(),
            k => self.saturated[k - 1].1,
        };
        through(range.end).since(through(range.start))
    }
}

/// Extra advances of the tabs after one range start, grown as later ends
/// are asked for. Only tab units are stored, so a new start costs work in
/// the tabs it covers, not in every unit.
#[derive(Debug)]
struct TabPrefix {
    start: usize,
    /// Every tab below `through` is covered.
    through: usize,
    /// Index into `Costs::tabs` of the first tab at or after `start`.
    first: usize,
    /// `extra[k]`: the extra advance of the first `k + 1` covered tabs.
    extra: Vec<i64>,
    /// `sat[k]`: the (wrapping) saturation of computing the first `k + 1`
    /// covered tab steps. Empty while every step was clean.
    sat: Vec<Saturation>,
}

impl TabPrefix {
    /// Number of covered tabs before unit `end` (`end <= through`).
    fn count(&self, tabs: &[usize], end: usize) -> usize {
        tabs[self.first..self.first + self.extra.len()].partition_point(|t| *t < end)
    }

    /// Extra advance of the covered tabs before unit `end` (`end <= through`).
    fn before(&self, tabs: &[usize], end: usize) -> i64 {
        match self.count(tabs, end) {
            0 => 0,
            k => self.extra[k - 1],
        }
    }

    /// Saturation of the covered tab steps before unit `end`.
    fn saturation(&self, tabs: &[usize], end: usize) -> Saturation {
        match self.count(tabs, end) {
            0 => Saturation::default(),
            _ if self.sat.is_empty() => Saturation::default(),
            k => self.sat[k - 1],
        }
    }
}

/// Prepare immutable tables once, after final units and spacing are known.
/// Caller dimensions are excluded. Unit saturation stays in the tables and
/// replays only for queried units, without entering the build warning sink.
pub(crate) fn prepare(data: &mut ParagraphData, cx: &mut LayoutContext) {
    data.width_index = Some(std::sync::Arc::new(build_index(data, cx)));
}

fn build(data: &ParagraphData, atomics: &AtomicSizes, cx: &mut LayoutContext) -> Costs {
    let index = std::sync::Arc::clone(data.width_index.as_ref().expect("finalized width index"));
    let mut atomic_advances = cursor::Prefix::default();
    let mut bad_atomics = Vec::new();
    let mut saturated = Vec::new();
    let mut running = Saturation::default();
    let mut warnings = crate::limits::WarningSink::new(Some(0));
    for &i in &index.atomics {
        count!(cx.ruby_measure_visits += 1);
        let UnitKind::Atomic { node } = data.units[i].kind else {
            unreachable!()
        };
        let mut local = Saturation::default();
        let value = atomics
            .get(node)
            .map(|size| crate::sanitize::atomic(*size, &mut warnings, &mut local));
        let width = value.map_or(LayoutUnit::ZERO, |size| {
            LayoutUnit::from_f32_round(size.inline_size + size.margins.inline_sum(), &mut local)
        });
        if value.is_none() || !warnings.take().is_empty() || !local.is_clean() {
            bad_atomics.push(i);
        }
        let mut sat = Saturation::default();
        let width = width.add(data.unit_spacing[i].word, &mut sat);
        if !sat.is_clean() {
            running.absorb(sat);
            saturated.push((i, running));
        }
        let base = index.advances[i + 1] - index.advances[i];
        atomic_advances.push(i, i64::from(width.raw()) - base);
    }
    // Scalar caller dimensions replay warnings/saturation only for queried units.
    #[cfg(not(test))]
    let _ = cx;
    Costs {
        index,
        atomic_advances,
        bad_atomics,
        saturated,
        tab_prefix: None,
    }
}

fn build_index(data: &ParagraphData, cx: &mut LayoutContext) -> Index {
    count!(cx.ruby_range_build_units += data.units.len());
    // Each prefix array contains a sentinel and one entry per unit.
    // Keep sparse lists lazy.
    let len = data.units.len() + 1;
    let mut advances = Vec::with_capacity(len);
    let mut hanging_advances = Vec::new();
    let mut hanging_units = Vec::new();
    let obstructed = obstruction_index(data);
    let mut hanging_stop = Vec::new();
    let mut whole =
        !data.needs_spacing && data.clone_widths.is_empty() && data.ruby.containers.is_empty();
    let mut fixed_stop = 0;
    let mut last_preserved = 0;
    advances.push(0_i64);
    let mut atomics = Vec::new();
    let mut saturated = Vec::new();
    let mut running = Saturation::default();
    let mut tabs = Vec::new();
    for (i, unit) in data.units.iter().enumerate() {
        count!(cx.ruby_measure_visits += 1);
        let mut sat = Saturation::default();
        let width = if matches!(unit.kind, UnitKind::Atomic { .. }) {
            atomics.push(i);
            LayoutUnit::ZERO
        } else if matches!(unit.kind, UnitKind::Tab) && unit.combine.is_none() {
            tabs.push(i);
            LayoutUnit::ZERO
        } else {
            super::scan::unit_width(
                data,
                unit,
                LayoutUnit::ZERO,
                &AtomicSizes::EMPTY,
                cx,
                &mut sat,
            )
        };
        let width = width.add(data.unit_spacing[i].word, &mut sat);
        if !sat.is_clean() {
            running.absorb(sat);
            saturated.push((i, running));
        }
        // With no soft cuts, variable advances or edge reshaping, every
        // candidate prefix is bounded by the full nonnegative advance.
        whole = whole
            && width >= LayoutUnit::ZERO
            && unit.break_after == BreakClass::Prohibited
            && !unit.unsafe_to_break
            && unit.combine.is_none()
            && unit.shared_cluster.is_none()
            && matches!(
                unit.kind,
                UnitKind::Cluster { .. } | UnitKind::Open { .. } | UnitKind::Close { .. }
            );
        advances.push(advances.last().unwrap() + i64::from(width.raw()));
        let hanging = super::whitespace::hangable(data, i);
        if hanging_units.is_empty() {
            if !hanging {
                continue;
            }
            // No earlier end can contain a hanging unit. A stop of zero
            // is sufficient until a later unit can exclude this first one.
            hanging_advances.reserve_exact(len);
            hanging_advances.resize(i + 1, 0_i64);
            hanging_stop.reserve_exact(len);
            hanging_stop.resize(i + 1, 0);
        }
        hanging_advances.push(
            hanging_advances.last().unwrap() + if hanging { i64::from(width.raw()) } else { 0 },
        );
        if hanging {
            hanging_units.push(i);
        } else if !super::whitespace::transparent(data, i) {
            fixed_stop = i + 1;
        }
        // Content and crossed end edges constrain every later end. A cloned
        // or following edge at this cut only constrains this particular end.
        let stop = if let Some(table) = &obstructed {
            if hanging && super::whitespace::preserved(data, i) {
                last_preserved = i + 1;
            } else if let UnitKind::Close { box_index } = unit.kind
                && super::quirk::end_edge(data, box_index)
            {
                fixed_stop = fixed_stop.max(last_preserved);
            }
            if table[i + 1] {
                fixed_stop.max(last_preserved)
            } else {
                fixed_stop
            }
        } else {
            fixed_stop
        };
        hanging_stop.push(stop);
    }
    let mut spacing = SpacingIndex::new(data);
    if whole
        && saturated.is_empty()
        && hanging_units.is_empty()
        && let SpacingIndex::Neutral(_, width) = &mut spacing
    {
        *width = i32::try_from(*advances.last().unwrap())
            .ok()
            .map(LayoutUnit::from_raw);
    }
    Index {
        advances,
        spacing,
        hanging_advances,
        hanging_units,
        hanging_stop,
        atomics,
        obstructed,
        saturated,
        tabs,
    }
}

/// One indexed model for selected content, before edge-window replacement.
pub(super) struct Natural {
    pub(super) content: LayoutUnit,
    pub(super) summary: super::spacing_summary::Summary,
    pub(super) hang_start: usize,
    widths: Vec<LayoutUnit>,
}

impl Natural {
    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        data: &ParagraphData,
        end: usize,
        delta: LayoutUnit,
        flags: u8,
        options: Option<&crate::style::LineOptions>,
        available: LayoutUnit,
        indent: LayoutUnit,
        sat: &mut Saturation,
    ) -> (LayoutUnit, super::punctuation::EdgeAdjustment) {
        let width = self.content.add(delta, sat);
        finish_width(
            data,
            self.summary,
            flags,
            super::punctuation::last_edge(data, end),
            options,
            available,
            width,
            indent,
            sat,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_width(
    data: &ParagraphData,
    summary: super::spacing_summary::Summary,
    flags: u8,
    last: bool,
    options: Option<&crate::style::LineOptions>,
    available: LayoutUnit,
    natural: LayoutUnit,
    indent: LayoutUnit,
    sat: &mut Saturation,
) -> (LayoutUnit, super::punctuation::EdgeAdjustment) {
    let edges = super::punctuation::edges(
        data,
        summary,
        flags,
        last,
        options,
        available,
        natural.add(indent, sat),
        sat,
    );
    (natural.sub(edges.removed(sat), sat), edges)
}

pub(super) fn width(
    data: &ParagraphData,
    range: Range<usize>,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> LayoutUnit {
    count!(cx.ruby_width_calls += 1);
    let (natural, windows) = natural(data, range.clone(), atomics, cx, sat);
    let delta = match windows {
        Some(windows) => super::windows::cost(data, &windows, range.end, sat),
        None => super::windows::delta(data, range.start, range.end, cx, sat),
    };
    natural
        .finish(
            data,
            range.end,
            delta,
            0,
            None,
            LayoutUnit::MAX,
            LayoutUnit::ZERO,
            sat,
        )
        .0
}

#[allow(clippy::too_many_arguments)]
fn natural(
    data: &ParagraphData,
    range: Range<usize>,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> (Natural, Option<Vec<super::windows::Window>>) {
    let first = data
        .selectable_clusters
        .partition_point(|u| (*u as usize) < range.start);
    let shared = data
        .selectable_clusters
        .get(first)
        .map(|i| &data.units[*i as usize])
        .and_then(|u| u.shared_cluster.as_ref())
        .filter(|c| {
            data.units[range.start].text.start > c.text.start
                && data.units[range.start].text.start < c.text.end
        });
    let mut corrections = Vec::new();
    if let Some(shared) = shared {
        let begin = shared.slices.partition_point(|i| *i < range.start);
        let finish = shared.slices.partition_point(|i| *i < range.end);
        for &i in &shared.slices[begin..finish] {
            count!(cx.ruby_measure_visits += 1);
            let actual = super::scan::unit_width_from(
                data,
                &data.units[i],
                data.units[range.start].text.start,
                LayoutUnit::ZERO,
                atomics,
                cx,
                sat,
            );
            corrections.push((i, actual.sub(data.units[i].slice_advance, sat)));
        }
    }
    let clipped_delta = raw(
        corrections.iter().map(|(_, d)| i64::from(d.raw())).sum(),
        sat,
    );
    // Scalar range queries preserve their clipped-prefix-first producer order.
    // Planned selections use the opposite order through Cursor::selected_windows.
    let hyphen_end = super::plan::hyphen_end(data, range.end).filter(|end| *end > range.start);
    let windows = hyphen_end.and_then(|end| super::hyphen::line(data, range.start, end, cx, sat));
    let hyphen_leaf = windows.as_ref().and(hyphen_end).map(|end| {
        (
            end - 1,
            super::spacing::hyphen_unit_summary(data, end - 1, sat),
        )
    });
    if cx
        .ruby_ranges
        .caches
        .root
        .is_none_or(|root| root.2 != atomics.revision)
    {
        cx.ruby_ranges.begin(data, atomics);
    }
    let key = (data.id, data as *const ParagraphData as usize);
    if !cx.ruby_ranges.caches.sets.contains_key(&key) {
        let costs = build(data, atomics, cx);
        cx.ruby_ranges.caches.sets.insert(key, costs);
    }
    let costs = cx
        .ruby_ranges
        .caches
        .sets
        .get_mut(&key)
        .expect("the range costs were inserted above");
    sat.absorb(costs.saturation(&range));
    // Each tab step's value and saturation depend only on the paragraph,
    // the range start and the tab (`clipped_delta` is the same for every
    // end past the tab: a preserved tab is its own item, so no shared
    // cluster slice lies after it). Steps are stored with their saturation
    // and every query charges the steps of its tabs, computed now or
    // earlier, so replacing the prefix for another start changes no
    // query's effects.
    if !costs.index.tabs.is_empty() {
        if costs
            .tab_prefix
            .as_ref()
            .is_none_or(|p| p.start != range.start)
        {
            costs.tab_prefix = Some(TabPrefix {
                start: range.start,
                through: range.start,
                first: costs.index.tabs.partition_point(|t| *t < range.start),
                extra: Vec::new(),
                sat: Vec::new(),
            });
        }
        let index = &costs.index;
        let atomic_advances = &costs.atomic_advances;
        let prefix = costs.tab_prefix.as_mut().unwrap();
        if prefix.through < range.end {
            // The start's decoration is the same for every step: measure it
            // once and count its saturation per step, as calling it per
            // step did.
            let mut decoration: Option<(LayoutUnit, Saturation)> = None;
            let from = prefix.first + prefix.extra.len();
            let to = index.tabs.partition_point(|t| *t < range.end);
            for &i in &index.tabs[from..to] {
                count!(cx.ruby_measure_visits += 1);
                let previous = prefix.extra.last().copied().unwrap_or(0);
                let mut step = Saturation::default();
                let (start_decoration, decoration_sat) = *decoration.get_or_insert_with(|| {
                    let mut s = Saturation::default();
                    let w = super::decoration::width(data, range.start, true, &mut s);
                    (w, s)
                });
                let pos = raw(
                    index.advances[i] - index.advances[range.start] + atomic_advances.before(i)
                        - atomic_advances.before(range.start)
                        + previous,
                    &mut step,
                )
                .add(clipped_delta, &mut step)
                .add(start_decoration, &mut step)
                .add(
                    index
                        .spacing
                        .summary(data, range.start..i, None)
                        .width(&mut step),
                    &mut step,
                );
                step.absorb(decoration_sat);
                let extra =
                    i64::from(super::scan::tab_width(data, &data.units[i], pos, &mut step).raw());
                prefix.extra.push(previous + extra);
                if !step.is_clean() && prefix.sat.is_empty() {
                    // The first saturating step: earlier steps were clean.
                    prefix
                        .sat
                        .resize(prefix.extra.len() - 1, Saturation::default());
                    prefix.sat.push(step);
                } else if !prefix.sat.is_empty() {
                    let mut running = prefix.sat.last().copied().unwrap_or_default();
                    running.absorb(step);
                    prefix.sat.push(running);
                }
            }
            prefix.through = range.end;
        }
        sat.absorb(prefix.saturation(&index.tabs, range.end));
    }
    let costs = &*costs;
    let measured = geometry(
        data,
        &costs.index,
        range.clone(),
        |end| costs.advance(end),
        |end| {
            costs
                .tab_prefix
                .as_ref()
                .map_or(0, |p| p.before(&costs.index.tabs, end))
        },
        |end, sat| {
            raw(
                corrections
                    .iter()
                    .filter(|(i, _)| *i < end)
                    .map(|(_, delta)| i64::from(delta.raw()))
                    .sum(),
                sat,
            )
        },
        |range| costs.index.spacing.summary(data, range, hyphen_leaf),
        sat,
    );
    count!(cx.ruby_measure_visits += costs.index.spacing.take_visits());
    let bad_start = costs.bad_atomics.partition_point(|i| *i < range.start);
    let bad_end = costs.bad_atomics.partition_point(|i| *i < range.end);
    // Only selected invalid caller values report warnings; the sink's cap also
    // bounds work on repeated hostile candidates after its suppression marker.
    let bad: Vec<_> = costs.bad_atomics[bad_start..bad_end]
        .iter()
        .copied()
        .take(if cx.warnings.is_suppressed() {
            0
        } else {
            data.limits
                .max_warnings
                .unwrap_or(u64::MAX)
                .saturating_add(1)
                .min(usize::MAX as u64) as usize
        })
        .collect();
    for i in bad {
        if cx.warnings.is_suppressed() {
            break;
        }
        super::scan::unit_width(data, &data.units[i], LayoutUnit::ZERO, atomics, cx, sat);
    }
    (measured, windows)
}

/// End-edge barriers at every boundary, built in linear time. A candidate
/// must not rescan the rest of a long transparent suffix or all its ancestors.
fn obstruction_index(data: &ParagraphData) -> Option<Box<[bool]>> {
    use super::quirk::end_edge;
    if !(0..data.boxes.len()).any(|i| end_edge(data, i as u32)) {
        return None;
    }
    let mut cloned = vec![false; data.boxes.len()];
    for (i, b) in data.boxes.iter().enumerate() {
        cloned[i] = b.parent.is_some_and(|parent| cloned[parent as usize])
            || super::decoration::cloned(data, i as u32) && end_edge(data, i as u32);
    }
    let mut obstruction = vec![false; data.units.len() + 1];
    let mut following = false;
    for (i, unit) in data.units.iter().enumerate().rev() {
        following = match unit.kind {
            UnitKind::Close { box_index } => end_edge(data, box_index) || following,
            UnitKind::BidiControl | UnitKind::Float { .. } | UnitKind::Absolute { .. } => following,
            UnitKind::Cluster { .. } if super::whitespace::transparent(data, i) => following,
            _ => false,
        };
        let boundary = match unit.kind {
            UnitKind::Close { box_index } => Some(box_index),
            _ => unit.parent_box,
        };
        obstruction[i] = following || boundary.is_some_and(|b| cloned[b as usize]);
    }
    Some(obstruction.into_boxed_slice())
}

#[allow(clippy::too_many_arguments)]
fn geometry(
    data: &ParagraphData,
    costs: &Index,
    range: Range<usize>,
    advances_before: impl Fn(usize) -> i64,
    tabs_before: impl Fn(usize) -> i64,
    correction_before: impl Fn(usize, &mut Saturation) -> LayoutUnit,
    spacing: impl FnOnce(Range<usize>) -> super::spacing_summary::Summary,
    sat: &mut Saturation,
) -> Natural {
    let (hang, trailing) = if costs.hanging_units.is_empty() {
        (range.end, 0)
    } else {
        let stop = range.start.max(costs.hanging_stop[range.end]);
        let next = costs.hanging_units.partition_point(|u| *u < stop);
        let hang = costs
            .hanging_units
            .get(next)
            .copied()
            .filter(|i| *i < range.end)
            .unwrap_or(range.end);
        let trailing_tabs = tabs_before(range.end) - tabs_before(hang);
        let trailing =
            costs.hanging_advances[range.end] - costs.hanging_advances[hang] + trailing_tabs;
        (hang, trailing)
    };
    let natural = raw(
        advances_before(range.end) - advances_before(range.start) + tabs_before(range.end)
            - trailing,
        sat,
    );
    let natural = natural.add(correction_before(hang, sat), sat);
    let summary = spacing(range.start..hang);
    let width = natural
        .add(summary.width(sat), sat)
        .add(super::decoration::width(data, range.start, true, sat), sat)
        .add(super::decoration::width(data, range.end, false, sat), sat);
    Natural {
        content: width,
        summary,
        hang_start: hang,
        widths: Vec::new(),
    }
}

/// Materialize a selected line without introducing a second width model.
/// `hyphen` names the break actually chosen by the scanner (character-count
/// cuts and emergency breaks need not render a discretionary hyphen).
#[allow(clippy::too_many_arguments)]
pub(super) fn selected(
    data: &ParagraphData,
    start: usize,
    end: usize,
    offset: LayoutUnit,
    indent: LayoutUnit,
    flags: u8,
    options: Option<&crate::style::LineOptions>,
    available: LayoutUnit,
    hyphen: Option<usize>,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> super::Scan {
    let mut cursor = Cursor::new(data, start, offset.add(indent, sat), atomics, cx);
    let windows = hyphen.and_then(|end| super::hyphen::line(data, start, end, cx, sat));
    let mut widths = Vec::with_capacity(end - start);
    for at in start..end {
        widths.push(cursor.advance(data, at, atomics, cx, sat));
    }
    cursor.selected_windows(
        data, end, widths, indent, flags, options, available, hyphen, windows, cx, sat,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_selected(
    data: &ParagraphData,
    start: usize,
    end: usize,
    indent: LayoutUnit,
    flags: u8,
    options: Option<&crate::style::LineOptions>,
    available: LayoutUnit,
    windows: Option<Vec<super::windows::Window>>,
    mut natural: Natural,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> super::Scan {
    let reason = if end > start && matches!(data.units[end - 1].kind, UnitKind::ForcedBreak) {
        crate::output::BreakReason::Forced
    } else if end == data.units.len() {
        crate::output::BreakReason::End
    } else if matches!(data.units[end].kind, UnitKind::BlockInInline { .. }) {
        crate::output::BreakReason::BlockInInline
    } else {
        super::soft_break_reason(data, start, end)
    };
    let mut scan = super::Scan {
        ruby: None,
        ruby_caret_gaps: Vec::new(),
        prepared: false,
        overlays: Vec::new(),
        end,
        reason,
        widths: std::mem::take(&mut natural.widths),
        leading: None,
        autospace_gaps: Vec::new(),
        content: natural.content,
        hang_start: natural.hang_start,
        hanging_end: LayoutUnit::ZERO,
        punctuation_edges: Default::default(),
    };
    let windows = windows.unwrap_or_else(|| super::windows::measure(data, start, end, cx, sat));
    let delta = super::reshape::materialize_windows(data, start, &mut scan, windows, cx, sat);
    (scan.content, scan.punctuation_edges) =
        natural.finish(data, end, delta, flags, options, available, indent, sat);
    scan
}

#[cfg(test)]
mod tests;

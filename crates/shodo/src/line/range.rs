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
pub(super) use cursor::Cursor;

use super::spacing_summary::{RangeIndex, raw};
use crate::LayoutContext;
use crate::analysis::units::UnitKind;
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::{AtomicSizes, ParagraphData};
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
        if self.caches.root == Some(root) {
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
    spacing: RangeIndex,
    hanging_advances: Vec<i64>,
    hanging_units: Vec<usize>,
    last_content: Vec<usize>,
    last_preserved: Vec<usize>,
    last_blocked_preserved: Vec<usize>,
    atomics: Vec<usize>,
    obstructed: Vec<bool>,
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
    let mut advances = vec![0_i64];
    let mut hanging_advances = vec![0_i64];
    let mut hanging_units = Vec::new();
    let mut last_content = vec![0];
    let mut last_preserved = vec![0];
    let mut last_blocked_preserved = vec![0];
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
        advances.push(advances.last().unwrap() + i64::from(width.raw()));
        let hanging = super::whitespace::hangable(data, i);
        hanging_advances.push(
            hanging_advances.last().unwrap() + if hanging { i64::from(width.raw()) } else { 0 },
        );
        if hanging {
            hanging_units.push(i);
        }
        last_content.push(if !hanging && !super::whitespace::transparent(data, i) {
            i + 1
        } else {
            *last_content.last().unwrap()
        });
        last_preserved.push(if hanging && super::whitespace::preserved(data, i) {
            i + 1
        } else {
            *last_preserved.last().unwrap()
        });
        let blocks = matches!(
            unit.kind,
            UnitKind::Close { box_index } if super::quirk::end_edge(data, box_index)
        );
        last_blocked_preserved.push(if blocks {
            *last_preserved.last().unwrap()
        } else {
            *last_blocked_preserved.last().unwrap()
        });
    }
    let spacing = RangeIndex::new(
        (0..data.units.len()).map(|i| {
            (
                super::spacing::spacing_level(data, i),
                data.spacing_summaries.get(i),
            )
        }),
        Some(data),
    );
    Index {
        advances,
        spacing,
        hanging_advances,
        hanging_units,
        last_content,
        last_preserved,
        last_blocked_preserved,
        atomics,
        obstructed: obstruction_index(data),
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
                        .query(range.start..i, Some(data))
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
        hyphen_leaf,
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
fn obstruction_index(data: &ParagraphData) -> Vec<bool> {
    let blocks = |b: usize| {
        let edges = data.boxes[b].edges;
        edges.padding.inline_end != 0.0 || edges.border.inline_end != 0.0
    };
    let mut cloned = vec![false; data.boxes.len()];
    for (i, b) in data.boxes.iter().enumerate() {
        cloned[i] = b.parent.is_some_and(|parent| cloned[parent as usize])
            || super::decoration::cloned(data, i as u32) && blocks(i);
    }
    let mut obstruction = vec![false; data.units.len() + 1];
    let mut following = false;
    for (i, unit) in data.units.iter().enumerate().rev() {
        following = match unit.kind {
            UnitKind::Close { box_index } => blocks(box_index as usize) || following,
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
    obstruction
}

#[allow(clippy::too_many_arguments)]
fn geometry(
    data: &ParagraphData,
    costs: &Index,
    range: Range<usize>,
    advances_before: impl Fn(usize) -> i64,
    tabs_before: impl Fn(usize) -> i64,
    correction_before: impl Fn(usize, &mut Saturation) -> LayoutUnit,
    hyphen_leaf: Option<(usize, super::spacing_summary::Summary)>,
    sat: &mut Saturation,
) -> Natural {
    let mut stop = range
        .start
        .max(costs.last_content[range.end])
        .max(costs.last_blocked_preserved[range.end]);
    if costs.obstructed[range.end] {
        stop = stop.max(costs.last_preserved[range.end]);
    }
    let next = costs.hanging_units.partition_point(|u| *u < stop);
    let hang = costs
        .hanging_units
        .get(next)
        .copied()
        .filter(|i| *i < range.end)
        .unwrap_or(range.end);
    let trailing_tabs = tabs_before(range.end) - tabs_before(hang);
    let trailing = costs.hanging_advances[range.end] - costs.hanging_advances[hang] + trailing_tabs;
    let natural = raw(
        advances_before(range.end) - advances_before(range.start) + tabs_before(range.end)
            - trailing,
        sat,
    );
    let natural = natural.add(correction_before(hang, sat), sat);
    let summary = costs
        .spacing
        .query_replace(range.start..hang, hyphen_leaf, Some(data));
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
mod tests {
    use super::*;
    use crate::font::{FontCollection, FontFaceDescriptor};
    use crate::limits::Limits;
    use crate::node::{InlineEdges, NodeId, Sides, TextSource};
    use crate::style::{
        BoxDecorationBreak, FontFamily, InlineStyle, ParagraphStyle, UnicodeBidi,
        WhiteSpaceCollapse,
    };
    use crate::{Paragraph, ParagraphBuilder};

    fn fonts() -> FontCollection {
        let fonts = crate::test_support::fonts::collection(&Limits::default());
        fonts
            .register_face(
                crate::test_support::fonts::CJK.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture CJK".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        fonts
    }

    #[test]
    fn normal_lines_share_indexed_tab_and_atomic_widths() {
        let root = InlineStyle {
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size: crate::style::TabSize::Px(40.0),
            ..Default::default()
        };
        let mut builder = ParagraphBuilder::new(
            &ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        builder.push_atomic(NodeId(1), &root, InlineEdges::default());
        builder.push_text(TextSource::Generated { node: NodeId(2) }, "\t");
        builder.push_atomic(NodeId(3), &root, InlineEdges::default());
        let p = builder.build(&mut LayoutContext::new(), &fonts()).unwrap();
        let mut cx = LayoutContext::new();
        let mut atomics = AtomicSizes::new();
        atomics.insert(
            NodeId(1),
            crate::AtomicSize {
                inline_size: 17.0,
                ..Default::default()
            },
        );
        for (last, expected) in [(13.0, 43.0), (23.0, 53.0)] {
            atomics.insert(
                NodeId(3),
                crate::AtomicSize {
                    inline_size: last,
                    ..Default::default()
                },
            );
            let before = cx.ruby_range_build_units;
            let mut constraint = crate::LineConstraint::new(1000.0);
            constraint.inline_start_offset = 10.0;
            let crate::LineResult::Line(line) = p.next_line(
                &mut cx,
                p.start_token(),
                &Default::default(),
                &constraint,
                &atomics,
            ) else {
                panic!("expected a line")
            };
            assert_eq!(line.inline_size(), expected);
            assert_eq!(cx.ruby_range_build_units - before, 0);
            // Ruby uses a zero tab origin: the same prefix table stays valid,
            // but the tab steps must be recomputed for that origin.
            assert_eq!(
                width(
                    &p.data,
                    0..p.data.units.len(),
                    &atomics,
                    &mut cx,
                    &mut Saturation::default()
                )
                .to_f32(),
                40.0 + last
            );
            assert_eq!(cx.ruby_range_build_units - before, 0);
        }
    }

    #[test]
    fn selected_normal_line_reports_a_missing_atomic_once() {
        let mut builder = ParagraphBuilder::new(&Default::default(), &Limits::default());
        builder.push_atomic(NodeId(99), &Default::default(), InlineEdges::default());
        let p = builder.build(&mut LayoutContext::new(), &fonts()).unwrap();
        let mut cx = LayoutContext::new();
        let crate::LineResult::Line(line) = p.next_line(
            &mut cx,
            p.start_token(),
            &Default::default(),
            &crate::LineConstraint::new(100.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!("expected a line")
        };
        assert_eq!(line.inline_size(), 0.0);
        let warnings = cx.take_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(
            warnings[0].kind,
            crate::limits::WarningKind::MissingAtomicSize
        );
    }

    #[test]
    fn indexed_discretionary_hyphens_match_actual_bidi_spacing_and_edge_windows() {
        let fonts = fonts();
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        for direction in [
            crate::geometry::Direction::Ltr,
            crate::geometry::Direction::Rtl,
        ] {
            let root = InlineStyle {
                font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
                font_size: 12.0,
                letter_spacing: 1.5,
                ..Default::default()
            };
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    direction,
                    root: root.clone(),
                    ..Default::default()
                },
                &Limits::default(),
            );
            b.push_text(TextSource::Generated { node: NodeId(1) }, "ab\u{ad}");
            b.open_inline(
                NodeId(2),
                &InlineStyle {
                    unicode_bidi: UnicodeBidi::Isolate,
                    letter_spacing: 2.5,
                    box_decoration_break: BoxDecorationBreak::Clone,
                    ..root
                },
                InlineEdges {
                    padding: Sides {
                        inline_start: 3.0,
                        inline_end: 5.0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            b.push_text(TextSource::Generated { node: NodeId(3) }, "cd\u{ad}");
            b.close_inline();
            b.push_text(TextSource::Generated { node: NodeId(4) }, "ef");
            let mut cx = LayoutContext::new();
            let p = b.build(&mut cx, &fonts).unwrap();
            cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            for start in 0..p.data.units.len() {
                for end in start + 1..=p.data.units.len() {
                    let actual = width(
                        &p.data,
                        start..end,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    );
                    let expected = super::super::plan::reference_selected_raw(
                        &p.data,
                        start,
                        end,
                        LayoutUnit::ZERO,
                        LayoutUnit::ZERO,
                        0,
                        None,
                        LayoutUnit::MAX,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    )
                    .content;
                    assert_eq!(actual, expected, "{direction:?}: {start}..{end}");
                }
            }
        }
    }

    #[test]
    fn selected_hyphen_finish_preserves_saturated_spacing_across_query_history() {
        let fonts = fonts();
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        for tracking in [-1.5, 1.5] {
            let root = InlineStyle {
                font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
                font_size: 12.0,
                letter_spacing: tracking,
                ..Default::default()
            };
            let mut builder = ParagraphBuilder::new(
                &ParagraphStyle {
                    root,
                    ..Default::default()
                },
                &Limits::default(),
            );
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "AVab\u{ad}cd");
            let mut p = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
            let data = std::sync::Arc::get_mut(&mut p.data).unwrap();
            // A single fixed-point advance at the boundary exercises signed
            // spacing and an actual discretionary edge replacement together.
            data.unit_spacing[0].word = LayoutUnit::MAX;
            prepare(data, &mut LayoutContext::new());
            let end = data
                .units
                .iter()
                .position(|u| u.break_after == crate::analysis::units::BreakClass::Hyphen)
                .unwrap()
                + 1;
            let measure = |cx: &mut LayoutContext| {
                cx.begin_reshape_operation();
                let mut sat = Saturation::default();
                let line = selected(
                    data,
                    0,
                    end,
                    LayoutUnit::ZERO,
                    LayoutUnit::ZERO,
                    0,
                    None,
                    LayoutUnit::MAX,
                    Some(end),
                    &AtomicSizes::EMPTY,
                    cx,
                    &mut sat,
                );
                assert!(line.overlays.iter().any(|w| w.hyphen.is_some()));
                (line.content, sat, cx.edge_reshape_spent, cx.take_warnings())
            };
            let mut cx = LayoutContext::new();
            let cold = measure(&mut cx);
            assert!(cold.1.saturated > 0);
            assert!(cold.2 > 0);
            let mut scalar_cx = LayoutContext::new();
            scalar_cx.begin_reshape_operation();
            let mut scalar_sat = Saturation::default();
            let scalar = width(
                data,
                0..end,
                &AtomicSizes::EMPTY,
                &mut scalar_cx,
                &mut scalar_sat,
            );
            assert_eq!(
                (
                    scalar,
                    scalar_sat,
                    scalar_cx.edge_reshape_spent,
                    scalar_cx.take_warnings()
                ),
                cold,
                "scalar tracking={tracking}",
            );
            assert_eq!(measure(&mut cx), cold, "warm tracking={tracking}");
            let mut other_sat = Saturation::default();
            let _ = selected(
                data,
                1,
                data.units.len(),
                LayoutUnit::ZERO,
                LayoutUnit::ZERO,
                0,
                None,
                LayoutUnit::MAX,
                None,
                &AtomicSizes::EMPTY,
                &mut cx,
                &mut other_sat,
            );
            cx.take_warnings();
            assert_eq!(measure(&mut cx), cold, "interleaved tracking={tracking}");
            cx.ruby_ranges.vacate_slots();
            assert_eq!(measure(&mut cx), cold, "vacated tracking={tracking}");
        }
    }

    #[test]
    fn indexed_source_clipped_shared_cluster_keeps_actual_remaining_glyph_width() {
        let fonts = fonts();
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
            font_size: 12.0,
            overflow_wrap: crate::style::OverflowWrap::Anywhere,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size: crate::style::TabSize::Px(40.0),
            ..Default::default()
        };
        for direction in [
            crate::geometry::Direction::Ltr,
            crate::geometry::Direction::Rtl,
        ] {
            for suffix in ["WWWW", "\tWWWW "] {
                let mut b = ParagraphBuilder::new(
                    &ParagraphStyle {
                        root: root.clone(),
                        direction,
                        ..Default::default()
                    },
                    &Limits::default(),
                );
                for (node, text) in [(1, "f"), (2, "f"), (3, "i"), (4, suffix)] {
                    b.push_text(
                        TextSource::Dom {
                            node: NodeId(node),
                            offset: 40,
                        },
                        text,
                    );
                }
                let mut cx = LayoutContext::new();
                let p = b.build(&mut cx, &fonts).unwrap();
                assert!(p.data.units.iter().any(|u| {
                    u.shared_cluster
                        .as_ref()
                        .is_some_and(|c| c.slices.len() == 3)
                }));
                cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                for start in 0..p.data.units.len() {
                    for end in start + 1..=p.data.units.len() {
                        let actual = width(
                            &p.data,
                            start..end,
                            &AtomicSizes::EMPTY,
                            &mut cx,
                            &mut Saturation::default(),
                        );
                        let expected = super::super::plan::reference_selected_raw(
                            &p.data,
                            start,
                            end,
                            LayoutUnit::ZERO,
                            LayoutUnit::ZERO,
                            0,
                            None,
                            LayoutUnit::MAX,
                            &AtomicSizes::EMPTY,
                            &mut cx,
                            &mut Saturation::default(),
                        )
                        .content;
                        assert_eq!(
                            actual, expected,
                            "{direction:?}, {suffix:?}: source clipped {start}..{end}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn indexed_tabs_and_atomic_ranges_match_actual_selected_windows_after_revision() {
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
            font_size: 24.0,
            letter_spacing: 1.5,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size: crate::style::TabSize::Px(40.0),
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日\t");
        b.push_atomic(NodeId(9), &root, InlineEdges::default());
        b.push_text(TextSource::Generated { node: NodeId(2) }, "本\t語 ");
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts()).unwrap();
        let mut atomics = AtomicSizes::new();
        for size in [17.0, 31.0] {
            atomics.insert(
                NodeId(9),
                crate::AtomicSize {
                    inline_size: size,
                    margins: Sides {
                        inline_start: 2.0,
                        inline_end: 3.0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            cx.ruby_ranges.begin(&p.data, &atomics);
            for start in 0..p.data.units.len() {
                for end in start + 1..=p.data.units.len() {
                    let actual = width(
                        &p.data,
                        start..end,
                        &atomics,
                        &mut cx,
                        &mut Saturation::default(),
                    );
                    let expected = super::super::plan::reference_selected_raw(
                        &p.data,
                        start,
                        end,
                        LayoutUnit::ZERO,
                        LayoutUnit::ZERO,
                        0,
                        None,
                        LayoutUnit::MAX,
                        &atomics,
                        &mut cx,
                        &mut Saturation::default(),
                    )
                    .content;
                    assert_eq!(actual, expected, "atomic{size}: {start}..{end}");
                }
            }
        }
    }

    #[test]
    fn indexing_a_missing_atomic_warns_only_when_its_range_is_selected() {
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
            font_size: 24.0,
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日");
        b.push_atomic(NodeId(9), &root, InlineEdges::default());
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts()).unwrap();
        cx.take_warnings();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        assert_eq!(
            width(
                &p.data,
                0..1,
                &AtomicSizes::EMPTY,
                &mut cx,
                &mut Saturation::default()
            )
            .to_f32(),
            24.0
        );
        assert!(cx.take_warnings().is_empty());
        width(
            &p.data,
            0..p.data.units.len(),
            &AtomicSizes::EMPTY,
            &mut cx,
            &mut Saturation::default(),
        );
        assert!(
            cx.take_warnings()
                .iter()
                .any(|w| w.kind == crate::limits::WarningKind::MissingAtomicSize)
        );
    }

    #[test]
    fn indexed_actual_ranges_match_selected_edge_spacing_and_cloned_boxes() {
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        fonts
            .register_face(
                crate::test_support::fonts::CJK.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture CJK".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        for direction in [
            crate::geometry::Direction::Ltr,
            crate::geometry::Direction::Rtl,
        ] {
            let root = InlineStyle {
                font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
                font_size: 24.0,
                letter_spacing: 1.5,
                white_space_collapse: WhiteSpaceCollapse::Preserve,
                ..Default::default()
            };
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    direction,
                    root: root.clone(),
                    ..Default::default()
                },
                &limits,
            );
            b.push_text(TextSource::Generated { node: NodeId(1) }, "日本 ");
            b.open_inline(
                NodeId(2),
                &InlineStyle {
                    font_size: 12.0,
                    unicode_bidi: UnicodeBidi::Isolate,
                    box_decoration_break: BoxDecorationBreak::Clone,
                    ..root
                },
                InlineEdges {
                    padding: Sides {
                        inline_start: 3.0,
                        inline_end: 5.0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            b.push_text(TextSource::Generated { node: NodeId(3) }, "にほん ");
            b.close_inline();
            b.push_text(TextSource::Generated { node: NodeId(4) }, "語ご ");
            let mut cx = LayoutContext::new();
            let p = b.build(&mut cx, &fonts).unwrap();
            cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            for start in 0..p.data.units.len() {
                for end in start + 1..=p.data.units.len() {
                    let actual = width(
                        &p.data,
                        start..end,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    );
                    let expected = super::super::plan::reference_selected_raw(
                        &p.data,
                        start,
                        end,
                        LayoutUnit::ZERO,
                        LayoutUnit::ZERO,
                        0,
                        None,
                        LayoutUnit::MAX,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    )
                    .content;
                    assert_eq!(actual, expected, "{direction:?}: units{start}..{end}");
                }
            }
        }
    }

    /// Only clearing the caches moves the epoch: building costs, tab
    /// prefixes (extended, covered or replaced) and block measurements do
    /// not.
    #[test]
    fn only_cleared_caches_move_the_epoch() {
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
            font_size: 24.0,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size: crate::style::TabSize::Px(1.0e12),
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日\t本\t語");
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts()).unwrap();
        let n = p.data.units.len();
        assert!(n >= 4, "{n}");
        let query = |cx: &mut LayoutContext, range: Range<usize>| {
            width(
                &p.data,
                range,
                &AtomicSizes::EMPTY,
                cx,
                &mut Saturation::default(),
            );
        };
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let e = cx.ruby_ranges.epoch();
        // Build, extend, cover and replace saturating tab prefixes.
        for range in [0..2, 0..n, 0..3, 1..n, 0..n, 2..n] {
            query(&mut cx, range);
        }
        block_size(
            &p.data,
            0..2,
            &Default::default(),
            &AtomicSizes::EMPTY,
            &mut cx,
            &mut Saturation::default(),
        );
        assert_eq!(cx.ruby_ranges.epoch(), e);
        // A new atomic revision clears every cache.
        let mut atomics = AtomicSizes::new();
        atomics.insert(NodeId(9), crate::AtomicSize::default());
        cx.ruby_ranges.begin(&p.data, &atomics);
        assert_eq!(cx.ruby_ranges.epoch(), e + 1);
        // Vacating the slots invalidates.
        cx.ruby_ranges.vacate_slots();
        assert_eq!(cx.ruby_ranges.epoch(), e + 2);
    }

    /// A prefix whose early tab steps are clean and a later one saturates:
    /// a query charges exactly the saturating steps before its end, whether
    /// the prefix computed them now, earlier, or for another start first.
    #[test]
    fn covered_tab_steps_charge_like_computed_ones() {
        let clean = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
            font_size: 24.0,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size: crate::style::TabSize::Px(40.0),
            ..Default::default()
        };
        let huge = InlineStyle {
            tab_size: crate::style::TabSize::Px(1.0e12),
            ..clean.clone()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: clean.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日\t本");
        b.open_inline(NodeId(2), &huge, InlineEdges::default());
        b.push_text(TextSource::Generated { node: NodeId(3) }, "\t語");
        b.close_inline();
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts()).unwrap();
        let tabs: Vec<usize> = p
            .data
            .units
            .iter()
            .enumerate()
            .filter(|(_, u)| matches!(u.kind, UnitKind::Tab))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(tabs.len(), 2, "{tabs:?}");
        let (first, second) = (tabs[0], tabs[1]);
        let n = p.data.units.len();
        let query = |cx: &mut LayoutContext, range: Range<usize>| {
            let mut sat = Saturation::default();
            width(&p.data, range, &AtomicSizes::EMPTY, cx, &mut sat);
            sat
        };
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        // Clean steps charge nothing, computed or covered.
        assert!(query(&mut cx, 0..first + 1).is_clean());
        assert!(query(&mut cx, 0..second).is_clean());
        // The saturating step charges when computed and again when covered.
        let full = query(&mut cx, 0..n);
        assert!(!full.is_clean());
        assert_eq!(query(&mut cx, 0..n), full);
        // Still charged after the prefix was replaced for another start.
        assert!(!query(&mut cx, 1..n).is_clean());
        assert_eq!(query(&mut cx, 0..n), full);
        // Covered prefix ends before the saturating tab: clean again.
        assert!(query(&mut cx, 0..second).is_clean());
    }

    /// A Latin paragraph whose ligature and kerning edges need reshape
    /// windows (charging the budget) for some ranges, with preserved tabs
    /// and optionally one unit whose width saturates.
    fn charging_paragraph(tab_size: crate::style::TabSize, saturating_unit: bool) -> Paragraph {
        let fonts = fonts();
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
            font_size: 12.0,
            overflow_wrap: crate::style::OverflowWrap::Anywhere,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size,
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        for (node, text) in [(1, "f"), (2, "f"), (3, "i"), (4, "\tAVAW\tWAy fi")] {
            b.push_text(
                TextSource::Dom {
                    node: NodeId(node),
                    offset: 40,
                },
                text,
            );
        }
        let mut p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
        if saturating_unit {
            // Sanitized styles keep every single unit below `LayoutUnit::MAX`;
            // force one so building the range costs saturates.
            let data = std::sync::Arc::get_mut(&mut p.data).unwrap();
            let unit = data
                .units
                .iter()
                .position(|u| matches!(u.kind, UnitKind::Cluster { .. }) && u.text.start > 3)
                .unwrap();
            data.unit_spacing[unit].word = LayoutUnit::MAX;
            let mut build_cx = LayoutContext::new();
            prepare(data, &mut build_cx);
            assert!(
                build_cx.take_warnings().is_empty(),
                "index preparation must defer saturation"
            );
        }
        p
    }

    /// A block-cache hit charges the reshape budget and saturation exactly as
    /// the cold measurement that filled it, and so does a cold measurement
    /// after the caches are vacated.
    #[test]
    fn block_size_charges_the_same_cold_and_warm() {
        let p = charging_paragraph(crate::style::TabSize::Px(40.0), false);
        let n = p.data.units.len();
        let mut cx = LayoutContext::new();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let measure = |cx: &mut LayoutContext, range: Range<usize>| {
            cx.begin_reshape_operation();
            let mut sat = Saturation::default();
            let height = block_size(
                &p.data,
                range,
                &Default::default(),
                &AtomicSizes::EMPTY,
                cx,
                &mut sat,
            );
            (height, sat, cx.edge_reshape_spent)
        };
        let mut charged = 0;
        for start in 0..n {
            for end in start + 1..=n {
                let cold = measure(&mut cx, start..end);
                let warm = measure(&mut cx, start..end);
                assert_eq!(cold, warm, "warm {start}..{end}");
                charged += usize::from(cold.2 > 0);
            }
        }
        cx.ruby_ranges.vacate_slots();
        for start in 0..n {
            for end in start + 1..=n {
                let again = measure(&mut cx, start..end);
                let mut fresh = LayoutContext::new();
                fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                assert_eq!(again, measure(&mut fresh, start..end), "{start}..{end}");
            }
        }
        assert!(charged > 0, "some range must charge the reshape budget");
    }

    /// The block caches stay within their cap. Crossing it clears them before
    /// insertion and leaves each query's height, saturation, spent bytes and
    /// warnings equal to a context that never cached.
    #[test]
    fn block_cap_crossing_matches_a_fresh_context() {
        let p = charging_paragraph(crate::style::TabSize::Px(40.0), false);
        let n = p.data.units.len();
        let measure = |cx: &mut LayoutContext, range: Range<usize>| {
            cx.begin_reshape_operation();
            let mut sat = Saturation::default();
            let height = block_size(
                &p.data,
                range,
                &Default::default(),
                &AtomicSizes::EMPTY,
                cx,
                &mut sat,
            );
            (height, sat, cx.edge_reshape_spent, cx.take_warnings())
        };
        let mut capped = LayoutContext::new();
        capped.ruby_ranges.block_cap = Some(2);
        capped.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let mut clears = 0;
        for _ in 0..2 {
            for start in 0..n {
                for end in start + 1..=n {
                    let before = capped.ruby_ranges.block_entries();
                    let got = measure(&mut capped, start..end);
                    let after = capped.ruby_ranges.block_entries();
                    clears += usize::from(after < before);
                    assert!(after <= 2, "{after} entries");
                    let mut fresh = LayoutContext::new();
                    fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                    assert_eq!(got, measure(&mut fresh, start..end), "{start}..{end}");
                }
            }
        }
        assert!(clears > 0, "the cap must be crossed");
    }

    /// A block-cache entry is measured again when the replay gate refuses its
    /// effects, such as when the budget is nearly spent or warning suppression
    /// changes. Results, saturation, spent bytes and warnings match a context
    /// that never cached the entry, including the next query after a warning.
    #[test]
    fn refused_block_replays_measure_like_a_fresh_context() {
        let p = charging_paragraph(crate::style::TabSize::Px(40.0), false);
        let n = p.data.units.len();
        let limit = p.data.limits.max_reshape_window_bytes.unwrap() * 64;
        let measure = |cx: &mut LayoutContext, range: Range<usize>| {
            let mut sat = Saturation::default();
            let height = block_size(
                &p.data,
                range,
                &Default::default(),
                &AtomicSizes::EMPTY,
                cx,
                &mut sat,
            );
            (height, sat, cx.edge_reshape_spent, cx.take_warnings())
        };
        // Bring a context to the preset state: spent bytes and suppression.
        let preset = |cx: &mut LayoutContext, spent: u64, suppress: bool| {
            cx.begin_reshape_operation();
            cx.take_warnings();
            cx.warnings.set_max(None);
            cx.edge_reshape_spent = spent;
            if suppress {
                cx.warnings.set_max(Some(0));
                cx.warnings
                    .push(crate::limits::WarningKind::Unsupported, "suppress");
                assert!(cx.warnings.is_suppressed());
            }
        };
        let mut refused = 0;
        let mut warned = 0;
        for start in 0..n {
            for end in start + 1..=n {
                let mut warm = LayoutContext::new();
                warm.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                preset(&mut warm, 0, false);
                if measure(&mut warm, start..end).2 == 0 {
                    continue;
                }
                for (spent, suppress) in [(limit - 1, false), (0, true)] {
                    let mut fresh = LayoutContext::new();
                    fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                    preset(&mut warm, spent, suppress);
                    preset(&mut fresh, spent, suppress);
                    let before = warm.ruby_replay_refusals;
                    // Twice: the second query follows a measurement that
                    // may have warned (and so was not stored).
                    for _ in 0..2 {
                        let got = measure(&mut warm, start..end);
                        let want = measure(&mut fresh, start..end);
                        warned += usize::from(!want.3.is_empty());
                        assert_eq!(got, want, "{start}..{end} {spent} {suppress}");
                    }
                    refused += warm.ruby_replay_refusals - before;
                }
            }
        }
        assert!(refused > 0, "some replay must be refused");
        assert!(warned > 0, "some refused measurement must warn");
    }

    /// Width charges depend only on the queried range. Querying ranges
    /// forward, backward or repeatedly produces the same value and saturation
    /// as measuring each range in a fresh context.
    #[test]
    fn width_charges_do_not_depend_on_query_order() {
        for (tab_size, saturating_unit) in [
            (crate::style::TabSize::Px(40.0), false),
            (crate::style::TabSize::Px(40.0), true),
            (crate::style::TabSize::Px(1.0e12), false),
        ] {
            let p = charging_paragraph(tab_size, saturating_unit);
            let n = p.data.units.len();
            let mut history = Vec::new();
            for start in 0..n {
                for end in start + 1..=n {
                    history.push(start..end);
                }
            }
            let run = |cx: &mut LayoutContext, range: Range<usize>| {
                cx.begin_reshape_operation();
                let mut sat = Saturation::default();
                let value = width(&p.data, range, &AtomicSizes::EMPTY, cx, &mut sat);
                (value, sat, cx.edge_reshape_spent)
            };
            let mut forwards = LayoutContext::new();
            forwards.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            let mut backwards = LayoutContext::new();
            backwards.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            let ahead: Vec<_> = history
                .iter()
                .map(|r| run(&mut forwards, r.clone()))
                .collect();
            let mut behind: Vec<_> = history
                .iter()
                .rev()
                .map(|r| run(&mut backwards, r.clone()))
                .collect();
            behind.reverse();
            let mut saturated = false;
            for ((range, a), b) in history.iter().zip(&ahead).zip(&behind) {
                let mut fresh = LayoutContext::new();
                fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                let alone = run(&mut fresh, range.clone());
                assert_eq!(
                    a, &alone,
                    "{tab_size:?} {saturating_unit} forwards {range:?}"
                );
                assert_eq!(
                    b, &alone,
                    "{tab_size:?} {saturating_unit} backwards {range:?}"
                );
                saturated |= !alone.1.is_clean();
            }
            if saturating_unit || tab_size == crate::style::TabSize::Px(1.0e12) {
                assert!(saturated, "{tab_size:?} {saturating_unit}: must saturate");
            }
            if tab_size == crate::style::TabSize::Px(1.0e12) {
                // The first tab's own step saturates, also when the tab is
                // the computed prefix's first step and hangs at the end.
                let tab = p
                    .data
                    .units
                    .iter()
                    .position(|u| matches!(u.kind, UnitKind::Tab))
                    .unwrap();
                let i = history.iter().position(|r| *r == (0..tab + 1)).unwrap();
                assert!(!ahead[i].1.is_clean(), "{:?}", ahead[i]);
            }
        }
    }

    /// One paragraph per golden fixture: preserved tabs under different
    /// tab sizes, a ligature clipped by the range start, hanging trailing
    /// tabs and a tab interval that saturates.
    fn tab_golden_paragraphs() -> Vec<(&'static str, Paragraph)> {
        let fonts = fonts();
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Shodo Fixture Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let style = |family: &str, tab_size: crate::style::TabSize| InlineStyle {
            font_families: vec![FontFamily::Named(family.into())],
            font_size: 24.0,
            letter_spacing: 1.5,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            tab_size,
            ..Default::default()
        };
        let build = |root: InlineStyle, texts: &[(u64, &str)]| {
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    root: root.clone(),
                    ..Default::default()
                },
                &Limits::default(),
            );
            for (node, text) in texts {
                b.push_text(
                    TextSource::Dom {
                        node: NodeId(*node),
                        offset: 40,
                    },
                    text,
                );
            }
            b.build(&mut LayoutContext::new(), &fonts).unwrap()
        };
        use crate::style::TabSize;
        vec![
            (
                "cjk",
                build(
                    style("Shodo Fixture CJK", TabSize::Px(40.0)),
                    &[(1, "日\t本\t\t語\t \t")],
                ),
            ),
            (
                "spaces",
                build(
                    style("Shodo Fixture CJK", TabSize::Spaces(3.0)),
                    &[(1, "日本\t語\t日")],
                ),
            ),
            (
                "ligature",
                build(
                    InlineStyle {
                        font_size: 12.0,
                        letter_spacing: 0.0,
                        overflow_wrap: crate::style::OverflowWrap::Anywhere,
                        ..style("Shodo Fixture Latin", TabSize::Px(40.0))
                    },
                    &[(1, "f"), (2, "f"), (3, "i"), (4, "\tWW\tW ")],
                ),
            ),
            (
                "huge",
                build(
                    style("Shodo Fixture CJK", TabSize::Px(1.0e12)),
                    &[(1, "日\t本\t語\t")],
                ),
            ),
        ]
    }

    /// Value and saturation of every query of a fixed history, one context
    /// per fixture (see `tab_golden_paragraphs`).
    fn tab_golden() -> String {
        let mut out = String::new();
        for (name, p) in tab_golden_paragraphs() {
            if name == "ligature" {
                assert!(p.data.units.iter().any(|u| {
                    u.shared_cluster
                        .as_ref()
                        .is_some_and(|c| c.slices.len() == 3)
                }));
            }
            let n = p.data.units.len();
            let mut history = vec![0..2, 0..n, 0..3, 1..n, 0..n, 2..n, n - 2..n, 1..3, 0..n];
            for start in 0..n {
                for end in start + 1..=n {
                    history.push(start..end);
                }
            }
            for end in (1..=n).rev() {
                history.push(0..end);
            }
            let mut cx = LayoutContext::new();
            cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            for range in history {
                let mut sat = Saturation::default();
                let value = Some(
                    width(
                        &p.data,
                        range.clone(),
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut sat,
                    )
                    .raw(),
                );
                out.push_str(&format!(
                    "{name} {range:?} {value:?} {} {}\n",
                    sat.saturated, sat.non_finite
                ));
            }
        }
        out
    }

    /// The golden file preserves the previous tab-prefix output. Regenerate it
    /// only on purpose with `SHODO_UPDATE_GOLDEN=1`.
    #[test]
    fn tab_width_queries_match_the_golden_record() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/line/testdata/b7d_tab_golden.txt"
        );
        let got = tab_golden();
        if std::env::var_os("SHODO_UPDATE_GOLDEN").is_some() {
            std::fs::write(path, &got).unwrap();
            panic!("golden updated; rerun without SHODO_UPDATE_GOLDEN");
        }
        let want = std::fs::read_to_string(path).expect("golden file");
        assert_eq!(got, want);
        // A repeated query charges the same as it did the first time,
        // regardless of the queries in between.
        let mut seen = std::collections::HashMap::new();
        for line in want.lines() {
            let mut words = line.splitn(3, ' ');
            let key = (words.next(), words.next());
            let rest = words.next();
            assert_eq!(*seen.entry(key).or_insert(rest), rest, "{line}");
        }
        // The record must exercise saturation, a clipped ligature and tabs.
        assert!(
            want.lines()
                .any(|l| l.starts_with("huge ") && !l.ends_with(" 0 0")),
            "the huge tab size must saturate"
        );
    }
}

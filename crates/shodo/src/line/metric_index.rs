//! Real scalar line profiles, with bounded selected edge replacements.
//! Top/bottom groups are disjoint; only clipped or replaced groups need a
//! fresh range query. Every other group reuses its cached complete height.
use crate::context::count;
use crate::range::intersect;
mod boxes;
mod breaks;
mod content;
mod ghost;
mod quirk;
mod scalar;

#[cfg(test)]
pub(crate) use content::content;
use content::{ContentSummary, record_content_bounds};
pub(crate) use content::{ProfileShare, SelectionDigest, content_shared};
use ghost::Ghost;
use scalar::{Bounds, Summary, union};
pub(crate) use scalar::{ScalarMetrics, measure, measure_em};

use super::fragments::{FragmentRecord, GlyphSource, RecordKind};
use super::metrics::{ProfileResolver, RecordProfile};
use crate::analysis::units::UnitKind;
#[cfg(test)]
use crate::geometry::WritingMode;
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::ParagraphData;
use crate::style::VerticalAlign;
use crate::{AtomicSizes, LayoutContext};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

#[cfg(test)]
std::thread_local! {
    static PROFILE_ANCESTORS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PAINT_ANCESTORS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REMOVAL_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Ogham removals arrive in source order, followed by edge windows
/// which can precede or overlap them. Keep one interval per contiguous run.
fn merge_removals(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    ranges.dedup_by(|next, prev| {
        if next.start > prev.end {
            return false;
        }
        prev.end = prev.end.max(next.end);
        true
    });
}

/// In sorted, disjoint intervals only the first overlap can cover a node.
fn first_overlap<'a>(
    ranges: &'a [Range<usize>],
    source: &Range<usize>,
) -> Option<&'a Range<usize>> {
    let first = ranges.partition_point(|r| {
        #[cfg(test)]
        REMOVAL_VISITS.with(|n| n.set(n.get() + 1));
        r.end <= source.start
    });
    ranges.get(first).filter(|r| {
        #[cfg(test)]
        REMOVAL_VISITS.with(|n| n.set(n.get() + 1));
        r.start < source.end
    })
}

struct Selection {
    metrics: ScalarMetrics,
    height: f32,
    above: f32,
    replacements: BTreeMap<usize, ContentSummary>,
    removed: Vec<Range<usize>>,
    partial: crate::hashing::FastMap<usize, Bounds>,
}

#[derive(Debug)]
struct Group {
    units: Range<usize>,
    /// Members that size the line; `None` under the quirk when no member
    /// does, so the group bakes no height.
    bounds: Option<Bounds>,
    /// Explicit break profiles, selected only for a break-only range.
    break_bounds: Option<Bounds>,
    /// Every member's profile: positions a group that sizes nothing.
    ghost: Option<Bounds>,
    bottom: bool,
}

impl Group {
    /// Bounds that place the group's content.
    fn placed(&self) -> Bounds {
        self.bounds.or(self.ghost).unwrap_or(Bounds {
            top: 0.0,
            bottom: 0.0,
        })
    }
}

#[derive(Debug)]
pub(super) struct MetricIndex {
    tree: Vec<Summary>,
    nonglyph: Vec<Summary>,
    /// Compact styled-only profiles and prepared eligibility summaries.
    breaks: breaks::Breaks,
    /// Position-only profiles without styled breaks; same allocation gate.
    ghosts: Vec<Ghost>,
    /// Groups with conditional break profiles, in source order.
    break_groups: Vec<usize>,
    contents: Vec<ContentSummary>,
    nonglyph_contents: Vec<ContentSummary>,
    box_geometry: Vec<boxes::BoxGeometry>,
    groups: Vec<Group>,
    group_keys: crate::hashing::FastMap<u64, usize>,
    group_at: Vec<Option<u64>>,
    /// Prefix counts of units that belong to a top/bottom group.
    grouped: Vec<u32>,
    boxes: Vec<RecordProfile>,
    resolver: ProfileResolver,
    /// Quirks-mode strut contributions; `None` unless `line_height_quirk`.
    quirk: Option<Box<quirk::QuirkIndex>>,
    /// Whether the text holds an U+1680 OGHAM SPACE MARK, whose glyph is
    /// removed where it collapses at the end of a line.
    ogham: bool,
}

pub(super) fn unit_record(
    data: &ParagraphData,
    i: usize,
    atomics: &AtomicSizes,
    sat: &mut Saturation,
) -> Option<FragmentRecord> {
    let u = &data.units[i];
    let kind = match &u.kind {
        UnitKind::Cluster { run, glyphs, .. } => RecordKind::Glyphs {
            source: GlyphSource::Shared,
            run: *run,
            glyphs: glyphs.clone(),
            item: u.item,
            text: u.text.clone(),
        },
        UnitKind::Open { box_index } | UnitKind::Close { box_index } => RecordKind::InlineBox {
            box_index: *box_index,
            start_edge: matches!(u.kind, UnitKind::Open { .. }),
            end_edge: matches!(u.kind, UnitKind::Close { .. }),
            slice_offset: None,
            parent: None,
            reversed: false,
        },
        UnitKind::Atomic { node } => RecordKind::Atomic {
            node: *node,
            baseline_kind: data
                .baseline_kind(*node)
                .unwrap_or(crate::geometry::BaselineKind::Alphabetic),
            size: crate::sanitize::atomic(
                atomics.get(*node).copied().unwrap_or_default(),
                &mut crate::limits::WarningSink::new(Some(0)),
                sat,
            ),
            unit: i as u32,
        },
        _ => return None,
    };
    Some(FragmentRecord {
        kind,
        inline_start: LayoutUnit::ZERO,
        inline_size: LayoutUnit::ZERO,
        level: u.level,
    })
}

/// Move the dataset's index out of its value slot, building it when the slot
/// is missing or empty. The key stays in the map, so the matching `put_index`
/// neither removes nor rehashes an entry.
fn take_index(
    data: &ParagraphData,
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
) -> Box<MetricIndex> {
    let key = (data.id, data as *const ParagraphData as usize);
    match cx
        .ruby_ranges
        .caches
        .metrics
        .get_mut(&key)
        .and_then(Option::take)
    {
        Some(index) => index,
        None => Box::new(MetricIndex::new(data, atomics, cx)),
    }
}

fn put_index(data: &ParagraphData, index: Box<MetricIndex>, cx: &mut LayoutContext) {
    let key = (data.id, data as *const ParagraphData as usize);
    *cx.ruby_ranges.caches.metrics.entry(key).or_default() = Some(index);
}

impl MetricIndex {
    fn new(data: &ParagraphData, atomics: &AtomicSizes, cx: &mut LayoutContext) -> Self {
        let mut resolver = ProfileResolver::new(data, 0..data.units.len());
        let mut sat = Saturation::default();
        let size = data.units.len().max(1).next_power_of_two();
        let mut tree = vec![Summary::default(); size * 2];
        let mut nonglyph = tree.clone();
        let mut groups: crate::hashing::FastMap<u64, Group> = crate::hashing::FastMap::default();
        let mut group_at = vec![None; data.units.len()];
        let mut boxes = vec![None; data.boxes.len()];
        let mut record_content = vec![None; data.units.len()];
        let quirk = data.style.line_height_quirk;
        let mut breaks = breaks::Breaks::default();
        let mut ghosts = if quirk && data.items.iter().any(|item| item.own_break_style) {
            vec![Ghost::default(); size * 2]
        } else {
            Vec::new()
        };
        // Glyph profiles of trimmable units, which size a line only when it
        // does not end with them: they live in the quirk tree instead.
        let mut trimmed = if quirk {
            vec![None; data.units.len()]
        } else {
            Vec::new()
        };
        for (i, u) in data.units.iter().enumerate() {
            count!(cx.ruby_measure_visits += 2);
            let active = match u.kind {
                UnitKind::Cluster { .. }
                | UnitKind::Atomic { .. }
                | UnitKind::Tab
                | UnitKind::ForcedBreak => true,
                UnitKind::Open { box_index } | UnitKind::Close { box_index } => {
                    let e = data.boxes[box_index as usize].edges;
                    (e.padding.block_start + e.padding.block_end) != 0.0
                        || (e.border.block_start + e.border.block_end) != 0.0
                        || matches!(u.kind, UnitKind::Open { .. }) && e.inline_start_total() != 0.0
                        || matches!(u.kind, UnitKind::Close { .. }) && e.inline_end_total() != 0.0
                }
                _ => u.combine.is_some(),
            };
            tree[size + i].active = active;
            let record = unit_record(data, i, atomics, &mut sat);
            let profile = record
                .as_ref()
                .and_then(|r| resolver.record(data, r, &[]))
                .or_else(|| resolver.forced_break(data, u));
            record_content[i] = record
                .as_ref()
                .zip(profile)
                .and_then(|(r, p)| record_content_bounds(data, p, r, &[], &mut sat));
            let combination = resolver.combination(data, u);
            let is_box = matches!(u.kind, UnitKind::Open { .. } | UnitKind::Close { .. });
            let trims = quirk && super::quirk::trims(data, i);
            for (p, record) in profile
                .map(|p| (p, true))
                .into_iter()
                .chain(combination.map(|p| (p, false)))
            {
                // Under the quirk a box strut sizes only the lines that credit
                // it (`quirk::QuirkIndex`), as does a trimmable unit's glyph.
                let conditional_break = quirk && record && matches!(u.kind, UnitKind::ForcedBreak);
                let sizes = !(quirk && record && (is_box || trims)) && !conditional_break;
                if !ghosts.is_empty() && !conditional_break {
                    let bounds = Some(Bounds {
                        top: p.top,
                        bottom: p.bottom,
                    });
                    ghosts[size + i] = ghosts[size + i].join(Ghost {
                        all: bounds,
                        bare: if !record || !matches!(u.kind, UnitKind::Cluster { .. }) {
                            bounds
                        } else {
                            None
                        },
                    });
                }
                if sizes {
                    tree[size + i] = tree[size + i].join(Summary::profile(p, active));
                } else if trims {
                    trimmed[i] = Some(p);
                } else if conditional_break {
                    breaks.push(data, i, p);
                }
                if let UnitKind::Open { box_index } | UnitKind::Close { box_index } = u.kind {
                    boxes[box_index as usize] = Some(p);
                }
                let key = p
                    .group
                    .map(u64::from)
                    .or_else(|| p.own_group.map(|_| (1u64 << 32) | i as u64));
                if let Some(key) = key {
                    group_at[i] = Some(key);
                    let bottom = p.group.map_or(p.own_group.unwrap_or(false), |b| {
                        data.styles[data.boxes[b as usize].style as usize].vertical_align
                            == VerticalAlign::Bottom
                    });
                    let bounds = Bounds {
                        top: p.top,
                        bottom: p.bottom,
                    };
                    let group = groups.entry(key).or_insert(Group {
                        units: i..i + 1,
                        bounds: None,
                        break_bounds: None,
                        ghost: None,
                        bottom,
                    });
                    group.units.end = i + 1;
                    if !conditional_break {
                        group.ghost = union(group.ghost, Some(bounds));
                    }
                    if sizes {
                        group.bounds = union(group.bounds, Some(bounds));
                    } else if conditional_break {
                        group.break_bounds = union(group.break_bounds, Some(bounds));
                    }
                }
            }
            nonglyph[size + i] = if matches!(u.kind, UnitKind::Cluster { .. }) {
                // Reshaping replaces glyph profiles, not the text content.
                // A hidden soft hyphen can have no replacement glyph at all.
                combination.map_or(
                    Summary {
                        active,
                        ..Default::default()
                    },
                    |p| Summary::profile(p, true),
                )
            } else {
                tree[size + i]
            };
        }
        let mut grouped = Vec::with_capacity(data.units.len() + 1);
        grouped.push(0u32);
        for key in &group_at {
            grouped.push(grouped.last().unwrap() + u32::from(key.is_some()));
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_unstable_by_key(|(_, g)| g.units.start);
        let group_keys: crate::hashing::FastMap<u64, usize> = groups
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (*key, i))
            .collect();
        let mut groups: Vec<_> = groups.into_iter().map(|(_, g)| g).collect();
        let boxes: Vec<_> = boxes.into_iter().map(Option::unwrap).collect();
        let quirk = quirk.then(|| {
            let index = quirk::QuirkIndex::new(data, &boxes, &trimmed);
            // Credited struts and trimmable glyphs of a wholly selected group
            // size it on every line that does not end inside it.
            for (i, u) in data.units.iter().enumerate() {
                let owner = match u.kind {
                    UnitKind::Open { box_index } | UnitKind::Close { box_index } => Some(box_index),
                    _ => u.parent_box,
                };
                let raw = index.leaf(i).all.raw;
                if let Some(g) = owner.and_then(|b| boxes[b as usize].group)
                    && raw.is_some()
                {
                    let group = &mut groups[group_keys[&u64::from(g)]];
                    group.bounds = union(group.bounds, raw);
                }
            }
            Box::new(index)
        });
        let break_groups = groups
            .iter()
            .enumerate()
            .filter_map(|(i, group)| group.break_bounds.map(|_| i))
            .collect();
        for group in &groups {
            let Some(bounds) = group.bounds else {
                continue;
            };
            let leaf = &mut tree[size + group.units.end - 1];
            let height = bounds.bottom - bounds.top;
            nonglyph[size + group.units.end - 1].height =
                nonglyph[size + group.units.end - 1].height.max(height);
            leaf.height = leaf.height.max(height);
            if group.bottom {
                nonglyph[size + group.units.end - 1].bottom_height = nonglyph
                    [size + group.units.end - 1]
                    .bottom_height
                    .max(height);
                leaf.bottom_height = leaf.bottom_height.max(height);
            }
        }
        for i in (1..size).rev() {
            tree[i] = tree[i * 2].join(tree[i * 2 + 1]);
            nonglyph[i] = nonglyph[i * 2].join(nonglyph[i * 2 + 1]);
            if !ghosts.is_empty() {
                ghosts[i] = ghosts[i * 2].join(ghosts[i * 2 + 1]);
            }
        }
        let mut contents = vec![ContentSummary::default(); size * 2];
        for (i, raw) in record_content.into_iter().enumerate() {
            count!(cx.ruby_measure_visits += 1);
            let mut leaf = ContentSummary {
                raw,
                ..Default::default()
            };
            if let Some(key) = group_at[i] {
                let g = &groups[group_keys[&key]];
                let sign = -f64::from(data.style.writing_mode.line_over_sign());
                if g.bottom {
                    leaf.bottom = raw.map(|r| r.shift(-sign * f64::from(g.placed().bottom)));
                } else {
                    leaf.top = raw.map(|r| r.shift(-sign * f64::from(g.placed().top)));
                }
            } else {
                leaf.normal = raw;
            }
            contents[size + i] = leaf;
        }
        let mut nonglyph_contents = contents.clone();
        for (i, u) in data.units.iter().enumerate() {
            if matches!(u.kind, UnitKind::Cluster { .. }) {
                nonglyph_contents[size + i] = ContentSummary::default();
            }
        }
        for i in (1..size).rev() {
            contents[i] = contents[i * 2].join(contents[i * 2 + 1]);
            nonglyph_contents[i] = nonglyph_contents[i * 2].join(nonglyph_contents[i * 2 + 1]);
        }
        let box_geometry = boxes::prepare(data, &boxes, &mut sat);
        let _ = cx;
        Self {
            tree,
            nonglyph,
            breaks,
            ghosts,
            break_groups,
            contents,
            nonglyph_contents,
            box_geometry,
            groups,
            group_keys,
            group_at,
            grouped,
            boxes,
            resolver,
            quirk,
            ogham: data.text.contains('\u{1680}'),
        }
    }

    /// Whether any unit of `range` belongs to a top/bottom group: its content
    /// moves with the selected profile's height and above.
    fn grouped(&self, range: &Range<usize>) -> bool {
        self.grouped[range.end] > self.grouped[range.start]
    }

    fn select(
        &mut self,
        data: &ParagraphData,
        range: &Range<usize>,
        windows: &[super::windows::Window],
        cx: &mut LayoutContext,
        sat: &mut Saturation,
    ) -> Selection {
        // First unit of the trailing run that a quirks-mode line trims.
        let trailing = self.quirk.as_ref().map(|q| {
            super::whitespace::trim_start(
                data,
                q.trailing_start(data, range.start, range.end),
                range.end,
            )
        });
        let mut removed: Vec<Range<usize>> = Vec::new();
        if self.ogham {
            // A collapsible ogham space mark that ends the line has no glyph
            // (`fragments::build`), so it sizes nothing either.
            let t = super::whitespace::trim_start(
                data,
                super::whitespace::trailing_start(data, range.start, range.end),
                range.end,
            );
            // Store a long trailing run as one range from the outset.
            for i in (t..range.end).filter(|&i| super::whitespace::removed_ogham(data, i, t)) {
                if let Some(last) = removed.last_mut()
                    && last.end == i
                {
                    last.end += 1;
                } else {
                    removed.push(i..i + 1);
                }
            }
        }
        let mut replacements = BTreeMap::<usize, Summary>::new();
        let mut content_replacements = BTreeMap::<usize, ContentSummary>::new();
        let mut ghost_replacements = BTreeMap::<usize, Bounds>::new();
        // Only edge-window owners are replaced. Box/atomic leaves keep their
        // real profiles, and unaffected glyphs reuse the indexed summaries.
        for window in windows {
            if let (Some((first, _, _)), Some((last, _, _))) =
                (window.changes.first(), window.changes.last())
            {
                removed.push(*first..last + 1);
            }
            for run in &window.overlay.runs {
                if run.glyphs.is_empty() {
                    continue;
                }
                let at = window.changes.partition_point(|(i, _, _)| {
                    count!(cx.ruby_measure_visits += 1);
                    data.units[*i].text.end <= run.text.start
                });
                let Some(owner) = window
                    .changes
                    .get(at)
                    .map(|(i, _, _)| *i)
                    .filter(|i| data.units[*i].text.start < run.text.end)
                else {
                    continue;
                };
                let record = FragmentRecord {
                    kind: RecordKind::Glyphs {
                        source: GlyphSource::Overlay {
                            glyphs: (run.glyphs.start, run.glyphs.end),
                            clusters: (0, 0),
                            run: Some(0),
                        },
                        run: 0,
                        glyphs: run.glyphs.clone(),
                        item: run.item,
                        text: run.text.clone(),
                    },
                    inline_start: LayoutUnit::ZERO,
                    inline_size: LayoutUnit::ZERO,
                    level: data.units[owner].level,
                };
                if let Some(profile) =
                    self.resolver
                        .record(data, &record, std::slice::from_ref(run))
                {
                    if !self.ghosts.is_empty() {
                        let bounds = Bounds {
                            top: profile.top,
                            bottom: profile.bottom,
                        };
                        let entry = ghost_replacements.entry(owner).or_insert(bounds);
                        *entry = union(Some(*entry), Some(bounds)).unwrap();
                    }
                    // The overlay glyph of a trimmed trailing space sizes
                    // nothing, as its original glyph would not.
                    if !trailing.is_some_and(|t| owner >= t && super::quirk::trims(data, owner)) {
                        let entry = replacements.entry(owner).or_default();
                        *entry = entry.join(Summary::profile(profile, true));
                    }
                    if let Some(bounds) = record_content_bounds(
                        data,
                        profile,
                        &record,
                        std::slice::from_ref(run),
                        sat,
                    ) {
                        let raw = Some(bounds);
                        let normal = if profile.group.is_none() && profile.own_group.is_none() {
                            raw
                        } else {
                            None
                        };
                        let entry = content_replacements.entry(owner).or_default();
                        *entry = entry.join(ContentSummary {
                            raw,
                            normal,
                            ..Default::default()
                        });
                    }
                }
            }
        }
        if !windows.is_empty() {
            merge_removals(&mut removed);
        }
        let mut affected = crate::hashing::FastSet::default();
        let first = self.groups.partition_point(|g| g.units.end <= range.start);
        let last = self.groups.partition_point(|g| g.units.start < range.end);
        for i in [first, last.saturating_sub(1)] {
            if let Some(g) = self.groups.get(i)
                && g.units.start < range.end
                && range.start < g.units.end
                && (g.units.start < range.start || range.end < g.units.end)
            {
                affected.insert(i);
            }
        }
        for r in &removed {
            let first = self.groups.partition_point(|g| g.units.end <= r.start);
            let last = self.groups.partition_point(|g| g.units.start < r.end);
            for i in first..last {
                count!(cx.ruby_measure_visits += 1);
                affected.insert(i);
            }
        }
        for unit in replacements.keys() {
            if let Some(key) = self.group_at[*unit] {
                affected.insert(self.group_keys[&key]);
            }
        }
        let mut extra = Summary::default();
        let mut group_extra = crate::hashing::FastMap::default();
        let mut side = quirk::Side::default();
        if let Some(q) = &self.quirk {
            self.breaks.prepare(data, q, range, cx);
        }
        if let (Some(q), Some(t)) = (&self.quirk, trailing) {
            side = q.side(range, t, &removed, cx);
            // Groups that the trailing run clips. The run holds no Open unit,
            // so at most the group around its start intersects it.
            let first = self.groups.partition_point(|g| g.units.end <= t);
            for (i, g) in self.groups.iter().enumerate().skip(first) {
                if g.units.start >= range.end {
                    break;
                }
                // Constant time relies on no group starting inside the run.
                debug_assert!(i - first < 2, "trailing run starts groups");
                affected.insert(i);
            }
            if let Some((k, lo)) = q.forced(data, range) {
                let content = q
                    .query(&(lo..k.min(t)), |l| l.all, cx)
                    .join(q.query(&(lo.max(t)..k), |l| l.kept, cx))
                    .content;
                if !q.credited(data.units[k].parent_box, content) {
                    let p = data.units[k]
                        .parent_box
                        .map_or(quirk::root_strut(data, range.start), |b| {
                            self.boxes[b as usize]
                        });
                    side = side.join(quirk::Side::from(p, Default::default()));
                    if let Some(group) = p.group {
                        let i = self.group_keys[&u64::from(group)];
                        affected.insert(i);
                        group_extra.insert(
                            i,
                            Some(Bounds {
                                top: p.top,
                                bottom: p.bottom,
                            }),
                        );
                    }
                }
            }
            if data.style.force_root_strut || q.ruby(range) {
                side = side.join(quirk::Side::from(
                    quirk::root_strut(data, range.start),
                    Default::default(),
                ));
            }
        }
        if let (Some(q), Some(t)) = (&self.quirk, trailing) {
            // Only groups whose eligible profiles change their normal bounds
            // need a selected content placement. Break summaries are compact
            // and reuse each prefix's prepared parent decisions.
            let first = self
                .break_groups
                .partition_point(|i| self.groups[*i].units.end <= range.start);
            for i in self.break_groups[first..]
                .iter()
                .copied()
                .take_while(|i| self.groups[*i].units.start < range.end)
            {
                count!(cx.ruby_measure_visits += 1);
                let g = &self.groups[i];
                let selected = intersect(range, &g.units);
                let bounds = self
                    .breaks
                    .query(data, q, &selected, range.start, t, cx)
                    .raw;
                if let Some(bounds) = bounds {
                    let selected = union(g.bounds, Some(bounds)).expect("selected break bounds");
                    if g.bounds.is_none_or(|normal| {
                        normal.top != selected.top || normal.bottom != selected.bottom
                    }) {
                        affected.insert(i);
                    }
                }
            }
        }
        let mut ghost_extra = crate::hashing::FastMap::default();
        // Both paths can share ancestors. Bounds and the active flag are
        // idempotent, so visiting a shared summary twice is harmless. Each
        // endpoint has at most one aligned group and one ungrouped path.
        for unit in [range.start, range.end - 1] {
            let mut cursor = data.units[unit].parent_box;
            while let Some(b) = cursor {
                count!(cx.ruby_measure_visits += 1);
                #[cfg(test)]
                PROFILE_ANCESTORS.set(PROFILE_ANCESTORS.get() + 1);
                let path = &self.box_geometry[b as usize];
                let group = self.boxes[b as usize].group;
                cursor = group.and_then(|g| data.boxes[g as usize].parent);
                extra.active |= path.active;
                let bounds = Some(path.bounds);
                if self.quirk.is_none() {
                    extra.raw = union(extra.raw, bounds);
                    if group.is_none() {
                        extra.normal = union(extra.normal, bounds);
                    }
                }
                let Some(group) = group else { continue };
                let i = self.group_keys[&u64::from(group)];
                if self.quirk.is_some() {
                    // Under the quirk only side credits size the line.
                    if !self.ghosts.is_empty() {
                        let entry = ghost_extra.entry(i).or_insert(None);
                        *entry = union(*entry, bounds);
                    }
                } else if affected.contains(&i) {
                    let entry = group_extra.entry(i).or_insert(None);
                    *entry = union(*entry, bounds);
                }
            }
        }
        let excluded: BTreeSet<_> = affected
            .iter()
            .map(|i| self.groups[*i].units.end - 1)
            .collect();
        let mut summary = self
            .query(range, &replacements, &excluded, &removed, cx)
            .join(extra);
        if let (Some(q), Some(t)) = (&self.quirk, trailing) {
            summary = summary.join(self.breaks.query(data, q, range, range.start, t, cx));
        }
        let mut partial = crate::hashing::FastMap::default();
        for i in affected {
            let group = &self.groups[i];
            let selected = intersect(range, &group.units);
            let mut raw = union(
                self.query(&selected, &replacements, &BTreeSet::new(), &removed, cx)
                    .raw,
                group_extra.get(&i).copied().flatten(),
            );
            if let (Some(q), Some(t)) = (&self.quirk, trailing) {
                raw = union(
                    raw,
                    self.breaks
                        .query(data, q, &selected, range.start, t, cx)
                        .raw,
                );
                raw = union(raw, q.side(&selected, t, &removed, cx).raw);
                if raw.is_none() {
                    // No member sizes the line: place the content only.
                    let ghost = if self.ghosts.is_empty() {
                        group.ghost
                    } else {
                        union(
                            self.ghost_query(&selected, &ghost_replacements, &removed, cx),
                            ghost_extra.get(&i).copied().flatten(),
                        )
                    };
                    partial.insert(
                        i,
                        ghost.unwrap_or(Bounds {
                            top: 0.0,
                            bottom: 0.0,
                        }),
                    );
                }
            }
            if let Some(bounds) = raw {
                partial.insert(i, bounds);
                let height = bounds.bottom - bounds.top;
                summary.height = summary.height.max(height);
                if group.bottom {
                    summary.bottom_height = summary.bottom_height.max(height);
                }
            }
        }
        let (above, below) = data.root_line_extents_at(range.start);
        let bounds = if self.quirk.is_some() {
            // Root text and credited struts already joined `side`; a line
            // nothing sizes has a zero-height root.
            union(side.normal, summary.normal).unwrap_or(Bounds {
                top: 0.0,
                bottom: 0.0,
            })
        } else {
            union(
                Some(Bounds {
                    top: -above,
                    bottom: below,
                }),
                summary.normal,
            )
            .unwrap()
        };
        let height = (bounds.bottom - bounds.top).max(0.0).max(summary.height);
        let mut above = -bounds.top;
        if height > bounds.bottom - bounds.top {
            above = above.max(summary.bottom_height - bounds.bottom);
        }
        let block_size = LayoutUnit::from_f32_ceil(if summary.active { height } else { 0.0 }, sat);
        let over = LayoutUnit::from_f32_round(above, sat);
        Selection {
            metrics: ScalarMetrics {
                baseline: data
                    .style
                    .writing_mode
                    .baseline_from_over(over, block_size, sat),
                block_size,
                empty: !summary.active,
            },
            height,
            above,
            replacements: content_replacements,
            removed,
            partial,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParagraphBuilder;
    use crate::font::FontFaceDescriptor;
    use crate::limits::Limits;
    use crate::node::{InlineEdges, NodeId, Sides, TextSource};
    use crate::style::{FontFamily, InlineStyle, LineHeight, ParagraphStyle};

    #[test]
    fn contiguous_removals_merge_into_one_searchable_range() {
        let mut ranges: Vec<_> = (0..32_768).map(|i| i..i + 1).collect();
        merge_removals(&mut ranges);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0], 0..32_768);
        assert_eq!(
            first_overlap(&ranges, &(32_767..32_768)),
            Some(&(0..32_768))
        );
        assert_eq!(first_overlap(&ranges, &(32_768..32_769)), None);
    }

    #[test]
    fn overlapping_windows_and_adjacent_removals_preserve_gaps() {
        let mut ranges = vec![5..6, 6..7, 8..9, 9..10, 2..6, 3..4];
        merge_removals(&mut ranges);
        assert_eq!(ranges, [2..7, 8..10]);
        for start in 0..11 {
            for end in start + 1..=11 {
                let expected = ranges.iter().find(|r| r.start < end && start < r.end);
                assert_eq!(first_overlap(&ranges, &(start..end)), expected);
            }
        }
    }

    fn nested_boxes(quirk: bool, n: usize) -> crate::Paragraph {
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        let style = ParagraphStyle {
            line_height_quirk: quirk,
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(&style, &limits);
        for i in 0..n {
            let mut inline = style.root.clone();
            inline.line_height = LineHeight::Px(12.0 + (i % 13) as f32);
            inline.vertical_align = match i {
                9 => VerticalAlign::Bottom,
                12 => VerticalAlign::Top,
                _ => VerticalAlign::Length((i % 3) as f32 - 1.0),
            };
            let mut edges = InlineEdges::default();
            if i == 4 || i == 25 {
                edges.padding.block_start = 5.0;
            }
            b.open_inline(NodeId(i as u64 + 1), &inline, edges);
        }
        b.push_text(TextSource::Generated { node: NodeId(1000) }, "x");
        for _ in 0..n {
            b.close_inline();
        }
        b.build(&mut LayoutContext::new(), &fonts).unwrap()
    }

    #[test]
    fn clipped_profiles_do_not_walk_every_enclosing_box() {
        let n = 64;
        for quirk in [false, true] {
            let p = nested_boxes(quirk, n);
            let mut cx = LayoutContext::new();
            let atomics = &AtomicSizes::EMPTY;
            cx.ruby_ranges.begin(&p.data, atomics);
            let mut visits = 0;
            for start in 1..=n {
                let range = start..p.data.units.len() - start;
                PROFILE_ANCESTORS.set(0);
                let metrics = measure(
                    &p.data,
                    range.clone(),
                    atomics,
                    &mut cx,
                    &mut Saturation::default(),
                );
                visits += PROFILE_ANCESTORS.get();
                let line = p.ruby_line(
                    &mut LayoutContext::new(),
                    range.clone(),
                    1000.0,
                    atomics,
                    crate::ruby::align::AnnotationAlign::Policy(crate::RubyAlign::Start),
                );
                assert_eq!(metrics.baseline, line.baseline, "{quirk}/{range:?}");
                assert_eq!(metrics.block_size, line.block_size, "{quirk}/{range:?}");
                assert_eq!(metrics.empty, line.empty, "{quirk}/{range:?}");
            }
            assert!(visits <= 4 * n, "{visits} enclosing profiles for {n} cuts");
        }
    }

    #[test]
    fn clipped_column_checks_each_painted_ancestor_once() {
        let n = 64;
        let p = nested_boxes(false, n);
        let mut cx = LayoutContext::new();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let range = n..n + 1;
        PAINT_ANCESTORS.set(0);
        let area = content(
            &p.data,
            range.clone(),
            std::slice::from_ref(&range),
            &[Some(0)],
            &AtomicSizes::EMPTY,
            &mut cx,
            &mut Saturation::default(),
        );
        assert!(area.areas[0].is_some());
        let visits = PAINT_ANCESTORS.get();
        assert!(visits <= n + 3, "{visits} ancestry checks for {n} boxes");
    }

    #[test]
    fn clipped_column_paint_stops_at_its_box_and_excludes_siblings() {
        let limits = Limits::default();
        let style = ParagraphStyle::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        let mut b = ParagraphBuilder::new(&style, &limits);
        let edges = |padding| InlineEdges {
            padding: Sides {
                block_start: padding,
                ..Default::default()
            },
            ..Default::default()
        };
        b.open_inline(NodeId(1), &style.root, edges(90.0));
        for (node, padding) in [(2, 40.0), (3, 60.0)] {
            b.open_inline(NodeId(node), &style.root, edges(padding));
            b.push_text(
                TextSource::Generated {
                    node: NodeId(node + 2),
                },
                "x",
            );
            b.close_inline();
        }
        b.close_inline();
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts).unwrap();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        // Clip to the two text units, with the same first unit queried under
        // the outer box, its own box and its sibling's box.
        let g = content(
            &p.data,
            2..6,
            &[2..3, 2..3, 2..3, 5..6],
            &[Some(0), Some(1), Some(2), Some(2)],
            &AtomicSizes::EMPTY,
            &mut cx,
            &mut Saturation::default(),
        );
        for i in [0, 1, 3] {
            assert_eq!(g.areas[i].unwrap().top, g.paints[i].top);
        }
        assert_eq!(g.areas[2].unwrap().top, g.leaf_areas[2].unwrap().top);
        assert!(g.areas[0].unwrap().top < g.areas[1].unwrap().top);
        assert!(g.areas[1].unwrap().top < g.areas[2].unwrap().top);
    }

    #[test]
    fn trailing_ogham_has_bounded_removal_work() {
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        for pattern in ["\u{1680}", " \u{1680}"] {
            for n in [64, 128, 256, 512] {
                let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
                b.push_text(
                    TextSource::Generated { node: NodeId(1) },
                    &pattern.repeat(n),
                );
                let mut cx = LayoutContext::new();
                let p = b.build(&mut cx, &fonts).unwrap();
                let range = 0..p.data.units.len();
                cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                REMOVAL_VISITS.with(|c| c.set(0));
                let scalar = measure(
                    &p.data,
                    range.clone(),
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let scalar_visits = REMOVAL_VISITS.with(|c| c.replace(0));
                let (metrics, em) = measure_em(
                    &p.data,
                    range.clone(),
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let visits = REMOVAL_VISITS.with(|c| c.get());
                eprintln!(
                    "pattern={pattern:?} count={n} scalar probes={scalar_visits} combined probes={visits}"
                );
                let line = p.ruby_line(
                    &mut LayoutContext::new(),
                    range.clone(),
                    1000.0,
                    &AtomicSizes::EMPTY,
                    crate::ruby::align::AnnotationAlign::Policy(crate::RubyAlign::Start),
                );
                assert_eq!(scalar.block_size, metrics.block_size);
                assert_eq!(line.block_size, metrics.block_size);
                assert_eq!(line.baseline, metrics.baseline);
                assert_eq!(line.empty, metrics.empty);
                assert!(em.is_none() || pattern.starts_with(' '));
                if pattern.starts_with(' ') {
                    assert!(visits <= 12 * range.len() * n.ilog2() as usize);
                } else {
                    assert!(visits <= 4, "one merged interval per tree");
                }
            }
        }
    }

    #[test]
    fn em_measure_has_no_em_edges_for_an_empty_range_and_glyph_edges_otherwise() {
        let fonts = crate::test_support::fonts::collection(&Limits::default());
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
        b.push_text(TextSource::Generated { node: NodeId(1) }, "a");
        let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
        let mut cx = LayoutContext::new();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let mut sat = Saturation::default();
        let (empty, none) = measure_em(&p.data, 0..0, &AtomicSizes::EMPTY, &mut cx, &mut sat);
        assert!(empty.empty);
        assert!(none.is_none());
        let all = 0..p.data.units.len();
        let (metrics, em) =
            measure_em(&p.data, all.clone(), &AtomicSizes::EMPTY, &mut cx, &mut sat);
        let plain = measure(&p.data, all, &AtomicSizes::EMPTY, &mut cx, &mut sat);
        assert_eq!(metrics.block_size, plain.block_size);
        let em = em.unwrap();
        assert!(
            em.top < LayoutUnit::ZERO && LayoutUnit::ZERO < em.bottom,
            "{em:?}"
        );
    }

    #[test]
    fn hidden_soft_hyphen_scalar_and_retained_metrics_keep_the_strut() {
        let fonts = crate::test_support::fonts::collection(&Limits::default());
        for quirk in [false, true] {
            for mode in [
                WritingMode::HorizontalTb,
                WritingMode::VerticalRl,
                WritingMode::VerticalLr,
            ] {
                for text in ["\u{ad}", "a\u{ad}b"] {
                    let root = InlineStyle {
                        font_size: 10.0,
                        line_height: LineHeight::Px(20.0),
                        ..Default::default()
                    };
                    let mut b = ParagraphBuilder::new(
                        &ParagraphStyle {
                            root: root.clone(),
                            line_height_quirk: quirk,
                            writing_mode: mode,
                            ..Default::default()
                        },
                        &Limits::default(),
                    );
                    b.open_inline(
                        NodeId(2),
                        &InlineStyle {
                            line_height: LineHeight::Px(40.0),
                            ..root
                        },
                        InlineEdges::default(),
                    );
                    b.push_text(TextSource::Generated { node: NodeId(3) }, text);
                    b.close_inline();
                    let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
                    let owner = p
                        .data
                        .units
                        .iter()
                        .position(|u| {
                            matches!(u.kind, UnitKind::Cluster { .. })
                                && &p.data.text[u.text.start as usize..u.text.end as usize]
                                    == "\u{ad}"
                        })
                        .unwrap();
                    for range in [0..p.data.units.len(), owner..owner + 1] {
                        let mut cx = LayoutContext::new();
                        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                        let metrics = measure(
                            &p.data,
                            range.clone(),
                            &AtomicSizes::EMPTY,
                            &mut cx,
                            &mut Saturation::default(),
                        );
                        let line = p.ruby_line(
                            &mut LayoutContext::new(),
                            range.clone(),
                            100.0,
                            &AtomicSizes::EMPTY,
                            crate::ruby::align::AnnotationAlign::Policy(crate::RubyAlign::Start),
                        );
                        assert_eq!(metrics.block_size.to_f32(), 40.0, "{mode:?} {range:?}");
                        assert!(!metrics.empty);
                        assert_eq!(line.block_size, metrics.block_size, "{mode:?} {range:?}");
                        assert_eq!(line.baseline, metrics.baseline, "{mode:?} {range:?}");
                        assert_eq!(line.empty, metrics.empty, "{mode:?} {range:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn forced_root_strut_matches_retained_metrics_for_selected_ranges() {
        let fonts = crate::test_support::fonts::collection(&Limits::default());
        for mode in [
            WritingMode::HorizontalTb,
            WritingMode::VerticalRl,
            WritingMode::VerticalLr,
        ] {
            let root = InlineStyle {
                font_size: 10.0,
                line_height: LineHeight::Px(20.0),
                ..Default::default()
            };
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    writing_mode: mode,
                    root: root.clone(),
                    line_height_quirk: true,
                    force_root_strut: true,
                    ..Default::default()
                },
                &Limits::default(),
            );
            b.open_inline(
                NodeId(2),
                &InlineStyle {
                    line_height: LineHeight::Px(10.0),
                    ..root
                },
                InlineEdges::default(),
            );
            b.push_text(TextSource::Generated { node: NodeId(3) }, "ab");
            b.close_inline();
            let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
            let owners: Vec<_> = p
                .data
                .units
                .iter()
                .enumerate()
                .filter(|(_, u)| matches!(u.kind, UnitKind::Cluster { .. }))
                .map(|(i, _)| i)
                .collect();
            for range in [
                owners[0]..owners[0] + 1,
                owners[1]..owners[1] + 1,
                owners[0]..owners[1] + 1,
            ] {
                let mut cx = LayoutContext::new();
                cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                let metrics = measure(
                    &p.data,
                    range.clone(),
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let line = p.ruby_line(
                    &mut LayoutContext::new(),
                    range.clone(),
                    100.0,
                    &AtomicSizes::EMPTY,
                    crate::ruby::align::AnnotationAlign::Policy(crate::RubyAlign::Start),
                );
                assert_eq!(metrics.block_size.to_f32(), 20.0, "{mode:?} {range:?}");
                assert_eq!(line.block_size, metrics.block_size, "{mode:?} {range:?}");
                assert_eq!(line.baseline, metrics.baseline, "{mode:?} {range:?}");
            }
        }
    }

    #[test]
    fn quirk_tree_is_absent_without_the_flag() {
        let fonts = crate::test_support::fonts::collection(&Limits::default());
        for quirk in [false, true] {
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    line_height_quirk: quirk,
                    ..Default::default()
                },
                &Limits::default(),
            );
            b.push_text(TextSource::Generated { node: NodeId(1) }, "a b ");
            let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
            let index = MetricIndex::new(&p.data, &AtomicSizes::EMPTY, &mut LayoutContext::new());
            assert_eq!(index.quirk.is_some(), quirk);
        }
    }

    #[test]
    fn selected_content_profiles_match_actual_retained_top_bottom_geometry() {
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
        let style = |size| InlineStyle {
            font_size: size,
            font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
            ..Default::default()
        };
        for mode in [
            WritingMode::HorizontalTb,
            WritingMode::VerticalRl,
            WritingMode::VerticalLr,
        ] {
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    writing_mode: mode,
                    root: InlineStyle {
                        line_height: LineHeight::Px(73.125),
                        ..style(21.3)
                    },
                    ..Default::default()
                },
                &Limits::default(),
            );
            b.push_text(TextSource::Generated { node: NodeId(1) }, "日");
            for (i, align, size, height) in [
                (0, VerticalAlign::Top, 47.7, 83.625),
                (1, VerticalAlign::Bottom, 28.3, 33.9),
            ] {
                b.open_inline(
                    NodeId(10 + i),
                    &InlineStyle {
                        vertical_align: align,
                        line_height: LineHeight::Px(height),
                        ..style(size)
                    },
                    Default::default(),
                );
                b.push_text(
                    TextSource::Generated {
                        node: NodeId(20 + i),
                    },
                    "日",
                );
                b.open_inline(
                    NodeId(30 + i),
                    &InlineStyle {
                        vertical_align: VerticalAlign::Length(-3.317),
                        ..style(8.13)
                    },
                    InlineEdges {
                        padding: Sides {
                            block_start: 4.4375,
                            block_end: 2.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                );
                b.push_text(
                    TextSource::Generated {
                        node: NodeId(40 + i),
                    },
                    "日本",
                );
                b.close_inline();
                b.push_atomic(NodeId(50 + i), &style(13.7), Default::default());
                b.close_inline();
            }
            b.push_text(TextSource::Generated { node: NodeId(60) }, "語");
            let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
            let mut atomics = AtomicSizes::new();
            for node in [NodeId(50), NodeId(51)] {
                atomics.insert(
                    node,
                    crate::AtomicSize {
                        inline_size: 34.0,
                        block_size: 27.3,
                        baseline: Some(9.13),
                        ..Default::default()
                    },
                );
            }
            let owners: Vec<_> = p
                .data
                .units
                .iter()
                .enumerate()
                .filter(|(_, u)| {
                    matches!(u.kind, UnitKind::Cluster { .. } | UnitKind::Atomic { .. })
                })
                .map(|(i, _)| i)
                .collect();
            let mut cx = LayoutContext::new();
            cx.ruby_ranges.begin(&p.data, &atomics);
            for (at, start) in owners.iter().enumerate() {
                for end in owners[at..].iter().map(|i| i + 1) {
                    let range = *start..end;
                    let line = p.ruby_line(
                        &mut LayoutContext::new(),
                        range.clone(),
                        10000.0,
                        &atomics,
                        crate::ruby::align::AnnotationAlign::Policy(crate::RubyAlign::Start),
                    );
                    let mut sat = Saturation::default();
                    let frame = crate::ruby::geometry::Frame::new(
                        &p.data,
                        range.clone(),
                        &line.fragments,
                        &line.overlay_runs,
                        LayoutUnit::ZERO,
                        &line.block_shifts,
                        line.block_size,
                    );
                    let root = frame.box_content(None, &mut sat);
                    let expected = line
                        .fragments
                        .iter()
                        .enumerate()
                        .filter_map(|(i, _)| frame.record_bounds(i, &mut sat))
                        .fold(root, |a, b| a.union(b));
                    let result = content(
                        &p.data,
                        range.clone(),
                        std::slice::from_ref(&range),
                        &[None],
                        &atomics,
                        &mut cx,
                        &mut sat,
                    );
                    let actual =
                        result.areas[0].map_or(result.contents[0], |b| b.union(result.contents[0]));
                    assert_eq!(
                        (actual.top, actual.bottom),
                        (expected.top, expected.bottom),
                        "{mode:?}/{range:?}"
                    );
                    let metrics = measure(&p.data, range.clone(), &atomics, &mut cx, &mut sat);
                    assert_eq!(metrics.baseline, line.baseline, "{mode:?}/{range:?}");
                    assert_eq!(metrics.block_size, line.block_size, "{mode:?}/{range:?}");
                }
            }
        }
    }
}

#[cfg(test)]
mod emphasis_tests {
    use super::*;

    use crate::limits::Limits;
    use crate::node::{NodeId, TextSource};
    use crate::style::{
        InlineStyle, LineHeight, ParagraphStyle, TextEmphasis, TextEmphasisPosition,
        TextEmphasisShape,
    };
    use crate::{
        ParagraphBuilder, Ruby, RubyAnnotation, RubyBase, RubyContent, RubyLevel, RubyPosition,
        RubySpan, RubyStyle, RubyVisibility,
    };

    #[test]
    fn emphasis_ruby_probes_match_retained_ranges_and_warm_queries_stay_bounded() {
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        for mode in [
            WritingMode::HorizontalTb,
            WritingMode::VerticalRl,
            WritingMode::VerticalLr,
        ] {
            for position in [
                TextEmphasisPosition::OverRight,
                TextEmphasisPosition::UnderLeft,
            ] {
                let style = InlineStyle {
                    font_size: 20.0,
                    line_height: LineHeight::Px(20.0),
                    text_emphasis: Some(TextEmphasis {
                        shape: TextEmphasisShape::Dot,
                        filled: true,
                        position,
                    }),
                    ..Default::default()
                };
                let reading = InlineStyle {
                    font_size: 10.0,
                    line_height: LineHeight::Px(40.0),
                    ..Default::default()
                };
                let mut builder = ParagraphBuilder::new(
                    &ParagraphStyle {
                        root: style.clone(),
                        writing_mode: mode,
                        ..Default::default()
                    },
                    &limits,
                );
                for i in 0..4 {
                    let base_content = if i % 2 == 0 {
                        let large = InlineStyle {
                            font_size: 40.0,
                            line_height: LineHeight::Px(40.0),
                            ..Default::default()
                        };
                        let mut base = ParagraphBuilder::new(
                            &ParagraphStyle {
                                root: large,
                                writing_mode: mode,
                                ..Default::default()
                            },
                            &limits,
                        );
                        let mut marked = style.clone();
                        if i == 2 {
                            marked.vertical_align = crate::style::VerticalAlign::Top;
                        }
                        base.open_inline(NodeId(i + 50), &marked, Default::default())
                            .push_text(
                                TextSource::Generated {
                                    node: NodeId(i + 10),
                                },
                                "a",
                            )
                            .close_inline();
                        base.push_text(
                            TextSource::Generated {
                                node: NodeId(i + 60),
                            },
                            "b",
                        );
                        RubyContent::from_builder(base)
                    } else {
                        RubyContent::text(
                            TextSource::Generated {
                                node: NodeId(i + 10),
                            },
                            "ab",
                            &style,
                            &limits,
                        )
                    };
                    let ruby = Ruby::new(
                        vec![RubyBase {
                            node: NodeId(i + 10),
                            content: base_content,
                            align: crate::RubyAlign::Start,
                        }],
                        vec![RubyLevel {
                            annotations: vec![RubyAnnotation {
                                node: NodeId(i + 20),
                                content: RubyContent::text(
                                    TextSource::Generated {
                                        node: NodeId(i + 20),
                                    },
                                    "cd",
                                    &reading,
                                    &limits,
                                ),
                                span: RubySpan::All,
                                visibility: RubyVisibility::Visible,
                            }],
                            style: RubyStyle {
                                position: if i % 2 == 0 {
                                    RubyPosition::Over
                                } else {
                                    RubyPosition::Under
                                },
                                ..Default::default()
                            },
                        }],
                    )
                    .unwrap();
                    builder.push_ruby(NodeId(i + 30), &style, ruby);
                }
                let paragraph = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
                let data = &paragraph.data;
                let mut cx = LayoutContext::new();
                cx.ruby_ranges.begin(data, &AtomicSizes::EMPTY);
                let owners: Vec<_> = data
                    .units
                    .iter()
                    .enumerate()
                    .filter_map(|(i, u)| matches!(u.kind, UnitKind::Cluster { .. }).then_some(i))
                    .collect();
                for (at, start) in owners.iter().enumerate() {
                    for end in owners[at..].iter().map(|i| i + 1) {
                        let range = *start..end;
                        let mut sat = Saturation::default();
                        let ruby = crate::ruby::measure::candidate(
                            data,
                            range.start,
                            range.end,
                            &AtomicSizes::EMPTY,
                            &mut cx,
                            &mut sat,
                        );
                        let probed = crate::line::range::block_size(
                            data,
                            range.clone(),
                            &ruby,
                            &AtomicSizes::EMPTY,
                            &mut cx,
                            &mut sat,
                        );
                        let retained = paragraph.ruby_line(
                            &mut LayoutContext::new(),
                            range.clone(),
                            10000.0,
                            &AtomicSizes::EMPTY,
                            crate::ruby::align::AnnotationAlign::Policy(crate::RubyAlign::Start),
                        );
                        assert_eq!(
                            probed, retained.block_size,
                            "{mode:?}/{position:?}/{range:?}"
                        );
                        let before = cx.ruby_measure_visits;
                        for _ in 0..8 {
                            assert_eq!(
                                crate::line::range::block_size(
                                    data,
                                    range.clone(),
                                    &ruby,
                                    &AtomicSizes::EMPTY,
                                    &mut cx,
                                    &mut sat
                                ),
                                probed
                            );
                        }
                        assert!(
                            cx.ruby_measure_visits - before <= 8,
                            "warm block probes must reuse the exact cached geometry"
                        );
                    }
                }
            }
        }
    }
}

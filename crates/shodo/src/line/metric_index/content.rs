//! Content and paint geometry for the selected line profile.
use super::super::metrics::RecordProfile;
use super::{MetricIndex, Selection};
use crate::context::count;
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::ParagraphData;
use crate::range::intersect;
use crate::{AtomicSizes, LayoutContext};
use std::collections::BTreeMap;
use std::ops::Range;

// Store real displacements separately from quantized font edges. Group
// translation happens only after solving the actual selected line metrics.
#[derive(Clone, Copy, Debug)]
pub(super) struct ContentBounds {
    top: f64,
    bottom: f64,
    // Only the outward outset sizes the line. Infinite identity edges mean
    // this subtree has no marks on that side, avoiding optional box payloads.
    marks: [f64; 2],
    // Edges that ruby annotations stack on (Blink's em heights of glyphs and
    // atomic inlines). Infinite identity edges mean no such content.
    em: [f64; 2],
    // `em` extended by the glyphs' emphasis marks, which an annotation line
    // stacks out to (Blink adds `ComputeEmphasisHeights` to its em height).
    marked: [f64; 2],
}
impl ContentBounds {
    fn from_edges([top, bottom]: [f64; 2]) -> Self {
        Self {
            top,
            bottom,
            marks: [f64::INFINITY, f64::NEG_INFINITY],
            em: [f64::INFINITY, f64::NEG_INFINITY],
            marked: [f64::INFINITY, f64::NEG_INFINITY],
        }
    }
    fn join(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Self {
                top: a.top.min(b.top),
                bottom: a.bottom.max(b.bottom),
                marks: [a.marks[0].min(b.marks[0]), a.marks[1].max(b.marks[1])],
                em: [a.em[0].min(b.em[0]), a.em[1].max(b.em[1])],
                marked: [a.marked[0].min(b.marked[0]), a.marked[1].max(b.marked[1])],
            }),
            (a, None) | (None, a) => a,
        }
    }
    pub(super) fn shift(self, delta: f64) -> Self {
        Self {
            top: self.top + delta,
            bottom: self.bottom + delta,
            marks: self.marks,
            em: self.em.map(|edge| edge + delta),
            marked: self.marked.map(|edge| edge + delta),
        }
    }
    pub(super) fn fixed_em(self, sat: &mut Saturation) -> Option<crate::ruby::geometry::Bounds> {
        fixed_edges(self.em, sat)
    }
    /// [`Self::fixed_em`] extended by the emphasis marks.
    pub(super) fn fixed_marked_em(
        self,
        sat: &mut Saturation,
    ) -> Option<crate::ruby::geometry::Bounds> {
        fixed_edges(self.marked, sat)
    }
    fn fixed_marks(self, sat: &mut Saturation) -> [Option<crate::ruby::geometry::Bounds>; 2] {
        self.marks.map(|edge| {
            edge.is_finite().then(|| {
                let edge = LayoutUnit::from_f32_round(edge as f32, sat);
                crate::ruby::geometry::Bounds {
                    top: edge,
                    bottom: edge,
                }
            })
        })
    }
    fn fixed(self, sat: &mut Saturation) -> crate::ruby::geometry::Bounds {
        crate::ruby::geometry::Bounds {
            top: LayoutUnit::from_f32_round(self.top as f32, sat),
            bottom: LayoutUnit::from_f32_round(self.bottom as f32, sat),
        }
    }
}
fn fixed_edges(
    [top, bottom]: [f64; 2],
    sat: &mut Saturation,
) -> Option<crate::ruby::geometry::Bounds> {
    (top <= bottom).then(|| crate::ruby::geometry::Bounds {
        top: LayoutUnit::from_f32_round(top as f32, sat),
        bottom: LayoutUnit::from_f32_round(bottom as f32, sat),
    })
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ContentSummary {
    pub(super) normal: Option<ContentBounds>,
    pub(super) top: Option<ContentBounds>,
    pub(super) bottom: Option<ContentBounds>,
    pub(super) raw: Option<ContentBounds>,
}
impl ContentSummary {
    pub(super) fn join(self, other: Self) -> Self {
        Self {
            normal: ContentBounds::join(self.normal, other.normal),
            top: ContentBounds::join(self.top, other.top),
            bottom: ContentBounds::join(self.bottom, other.bottom),
            raw: ContentBounds::join(self.raw, other.raw),
        }
    }
}
pub(super) fn profile_edges(
    data: &ParagraphData,
    profile: RecordProfile,
    a: LayoutUnit,
    d: LayoutUnit,
) -> [f64; 2] {
    let sign = -f64::from(data.style.writing_mode.line_over_sign());
    let center = sign * f64::from(profile.shift);
    [
        center - f64::from(a.to_f32()),
        center + f64::from(d.to_f32()),
    ]
}

pub(super) fn record_content_bounds(
    data: &ParagraphData,
    profile: RecordProfile,
    record: &super::FragmentRecord,
    runs: &[crate::shape::ShapedRun],
    sat: &mut Saturation,
) -> Option<ContentBounds> {
    let (a, d) = crate::ruby::geometry::record_extents(data, record, runs, sat)?;
    let mut bounds = ContentBounds::from_edges(profile_edges(data, profile, a, d));
    if let Some((a, d)) = crate::ruby::geometry::record_stack_extents(data, record, runs, sat) {
        bounds.em = profile_edges(data, profile, a, d);
        let (over, under) = crate::ruby::geometry::record_mark_extents(data, record, sat);
        bounds.marked = [
            bounds.em[0] - f64::from(over.to_f32()),
            bounds.em[1] + f64::from(under.to_f32()),
        ];
    }
    for (side, mark) in crate::ruby::geometry::record_emphasis(data, record, runs, sat)
        .into_iter()
        .enumerate()
    {
        if let Some(mark) = mark {
            bounds.marks[side] = f64::from(if side == 0 { mark.top } else { mark.bottom }.to_f32());
        }
    }
    Some(bounds)
}

impl MetricIndex {
    fn content_query(
        &self,
        range: &Range<usize>,
        replacements: &BTreeMap<usize, ContentSummary>,
        excluded: &[Range<usize>],
        removed: &[Range<usize>],
        cx: &mut LayoutContext,
    ) -> ContentSummary {
        self.content_node(
            1,
            0..self.contents.len() / 2,
            range,
            replacements,
            excluded,
            removed,
            cx,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn content_node(
        &self,
        node: usize,
        source: Range<usize>,
        range: &Range<usize>,
        replacements: &BTreeMap<usize, ContentSummary>,
        excluded: &[Range<usize>],
        removed: &[Range<usize>],
        cx: &mut LayoutContext,
    ) -> ContentSummary {
        count!(cx.ruby_measure_visits += 1);
        if source.end <= range.start
            || range.end <= source.start
            || excluded
                .iter()
                .any(|r| r.start <= source.start && source.end <= r.end)
        {
            return ContentSummary::default();
        }
        let removal = super::first_overlap(removed, &source);
        if range.start <= source.start
            && source.end <= range.end
            && replacements.range(source.clone()).next().is_none()
            && !excluded
                .iter()
                .any(|r| r.start < source.end && source.start < r.end)
        {
            if removal.is_some_and(|r| r.start <= source.start && source.end <= r.end) {
                return self.nonglyph_contents[node];
            }
            if removal.is_none() {
                return self.contents[node];
            }
        }
        if source.end - source.start == 1 {
            return replacements
                .get(&source.start)
                .copied()
                .unwrap_or(if removal.is_some() {
                    self.nonglyph_contents[node]
                } else {
                    self.contents[node]
                });
        }
        let mid = (source.start + source.end) / 2;
        self.content_node(
            node * 2,
            source.start..mid,
            range,
            replacements,
            excluded,
            removed,
            cx,
        )
        .join(self.content_node(
            node * 2 + 1,
            mid..source.end,
            range,
            replacements,
            excluded,
            removed,
            cx,
        ))
    }
    fn group_delta(&self, data: &ParagraphData, selection: &Selection, i: usize) -> f64 {
        let g = &self.groups[i];
        let bounds = selection
            .partial
            .get(&i)
            .copied()
            .unwrap_or_else(|| g.placed());
        // Preserve the accepted solver's floating-point displacement before
        // quantizing the final font-content edge.
        let delta = if g.bottom {
            selection.height - selection.above - bounds.bottom
        } else {
            -selection.above - bounds.top
        };
        f64::from(delta) * -f64::from(data.style.writing_mode.line_over_sign())
    }
    fn box_delta(&self, data: &ParagraphData, selection: &Selection, b: u32) -> f64 {
        self.boxes[b as usize].group.map_or(0.0, |g| {
            self.group_delta(data, selection, self.group_keys[&u64::from(g)])
        })
    }
    pub(super) fn selected_content(
        &self,
        data: &ParagraphData,
        selection: &Selection,
        range: &Range<usize>,
        cx: &mut LayoutContext,
    ) -> Option<ContentBounds> {
        let excluded: Vec<_> = selection
            .partial
            .keys()
            .map(|i| self.groups[*i].units.clone())
            .collect();
        let summary = self.content_query(
            range,
            &selection.replacements,
            &excluded,
            &selection.removed,
            cx,
        );
        let sign = -f64::from(data.style.writing_mode.line_over_sign());
        let mut result = ContentBounds::join(
            summary.normal,
            summary
                .top
                .map(|r| r.shift(-sign * f64::from(selection.above))),
        );
        result = ContentBounds::join(
            result,
            summary
                .bottom
                .map(|r| r.shift(sign * f64::from(selection.height - selection.above))),
        );
        for i in selection.partial.keys() {
            let g = &self.groups[*i];
            let selected = intersect(range, &g.units);
            if selected.start < selected.end {
                let raw = self
                    .content_query(
                        &selected,
                        &selection.replacements,
                        &[],
                        &selection.removed,
                        cx,
                    )
                    .raw;
                result = ContentBounds::join(
                    result,
                    raw.map(|r| r.shift(self.group_delta(data, selection, *i))),
                );
            }
        }
        result
    }

    /// The parts of `selection` that container geometry reads.
    fn digest(&self, selection: &Selection) -> SelectionDigest {
        let bits = |b: Option<ContentBounds>| {
            b.map(|b| {
                (
                    (b.top.to_bits(), b.bottom.to_bits()),
                    b.marks.map(f64::to_bits),
                    b.em.map(f64::to_bits),
                    b.marked.map(f64::to_bits),
                )
            })
        };
        let mut partial: Vec<_> = selection
            .partial
            .iter()
            .map(|(i, b)| {
                (
                    self.groups[*i].units.clone(),
                    b.top.to_bits(),
                    b.bottom.to_bits(),
                )
            })
            .collect();
        partial.sort_unstable_by_key(|p| (p.0.start, p.0.end));
        SelectionDigest {
            height: selection.height.to_bits(),
            above: selection.above.to_bits(),
            partial,
            removed: selection.removed.clone(),
            replacements: selection
                .replacements
                .iter()
                .map(|(u, s)| {
                    (
                        *u,
                        [bits(s.normal), bits(s.top), bits(s.bottom), bits(s.raw)],
                    )
                })
                .collect(),
        }
    }
}

pub(crate) struct ContentGeometry {
    pub(crate) areas: Vec<Option<crate::ruby::geometry::Bounds>>,
    pub(crate) leaf_areas: Vec<Option<crate::ruby::geometry::Bounds>>,
    pub(crate) paints: Vec<crate::ruby::geometry::Bounds>,
    pub(crate) contents: Vec<crate::ruby::geometry::Bounds>,
    pub(crate) marks: Vec<[Option<crate::ruby::geometry::Bounds>; 2]>,
    /// Em edges of each range's glyphs and atomic inlines.
    pub(crate) ems: Vec<Option<crate::ruby::geometry::Bounds>>,
}

/// Edge windows and selected line profile of one `selected` range, shared by
/// the containers of one candidate. Reuse replays the recorded reshape
/// charges and saturation exactly (`line::replay`), or measures afresh.
///
/// A detached share (`ruby::accumulate`) keeps the profile's effects out of
/// the current container's recording: its charges count for the frame below
/// it, and `ContainerNote` records how many calls the container made and
/// their Saturation.
///
/// Contract: a container recorded under a detached share has own effects
/// that EXCLUDE the profile's reshape charges (and, once `without_sat` takes
/// out `ContainerNote::sat`, its Saturation). Whoever replays such a
/// container MUST also replay `ContainerNote::calls` copies of the current
/// selection's profile effects (`effects().times(calls)`), in sequence with
/// the container's own effects (`Effects::then`), or the profile's charges,
/// warnings and Saturation are silently dropped. The composition is exact
/// because charges are an order-free aggregate and Saturation is counters;
/// the replay gate then decides the whole sequence at once, refusing exactly
/// where measuring afresh would cross the reshape budget.
#[derive(Default)]
pub(crate) struct ProfileShare {
    entry: Option<SharedSelection>,
    detached: Option<Detached>,
}

struct SharedSelection {
    owner: (u64, usize),
    selected: Range<usize>,
    effects: crate::line::replay::Effects,
    selection: Selection,
    /// Kept by detached shares only.
    digest: Option<SelectionDigest>,
}

struct Detached {
    /// Frame receiving the profile's charges (the one below the container
    /// recording), or none without an enclosing recording.
    parent: Option<usize>,
    /// Fresh profile measurements over the whole candidate.
    fresh: u32,
    note: ContainerNote,
}

/// What a detached share observed while one container was measured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContainerNote {
    /// `content_shared` calls, each measuring or replaying the profile. A
    /// replay of the container MUST add this many copies of the profile
    /// effects to its own effects (see `ProfileShare`).
    pub(crate) calls: u32,
    /// Saturation of those profile measurements and replays.
    pub(crate) sat: Saturation,
    /// A call read a top/bottom group, whose position follows the profile's
    /// height and above.
    pub(crate) profile: bool,
    /// Visual neighbours `(before, after)` whose allowance was computed
    /// (`ruby::overhang::allowances`): `around` over the clipped ruby target,
    /// in line-relative order. A slot is meaningful only where `read` is set.
    pub(crate) neighbours: [Option<usize>; 2],
    /// Sides whose neighbour an allowance read, so that a read `None` (a line
    /// edge) differs from a side never read.
    pub(crate) read: [bool; 2],
    /// A side was read twice with different neighbours; one slot cannot
    /// describe the dependency (never the case while every allowance of a
    /// container queries the same target).
    pub(crate) mixed: bool,
    /// Some allowance read a visual neighbour (possibly none at a line edge).
    pub(crate) neighbour_dependent: bool,
}

impl ProfileShare {
    pub(crate) fn detached() -> Self {
        Self {
            entry: None,
            detached: Some(Detached {
                parent: None,
                fresh: 0,
                note: ContainerNote::default(),
            }),
        }
    }

    /// Start a container whose recording opens above frame `parent`.
    pub(crate) fn begin_container(&mut self, parent: Option<usize>) {
        if let Some(d) = &mut self.detached {
            d.parent = parent;
            d.note = ContainerNote::default();
        }
    }

    pub(crate) fn note(&self) -> ContainerNote {
        self.detached
            .as_ref()
            .map(|d| d.note.clone())
            .unwrap_or_default()
    }

    /// The profile was measured more than once: a replay was refused or a
    /// measurement warned, so its effects are not one fixed `P`.
    pub(crate) fn refreshed(&self) -> bool {
        self.detached.as_ref().is_some_and(|d| d.fresh > 1)
    }

    pub(crate) fn effects(&self) -> Option<crate::line::replay::Effects> {
        self.entry.as_ref().map(|e| e.effects)
    }

    pub(crate) fn digest(&self) -> Option<SelectionDigest> {
        self.entry.as_ref().and_then(|e| e.digest.clone())
    }

    /// Record the neighbours an allowance computation read (`Some(side)`),
    /// each possibly absent at a line edge.
    pub(crate) fn note_neighbours(
        &mut self,
        before: Option<Option<usize>>,
        after: Option<Option<usize>>,
    ) {
        if let Some(d) = &mut self.detached {
            let note = &mut d.note;
            for (i, side) in [before, after].into_iter().enumerate() {
                if let Some(unit) = side {
                    if note.read[i] && note.neighbours[i] != unit {
                        note.mixed = true;
                    }
                    note.neighbour_dependent = true;
                    note.read[i] = true;
                    note.neighbours[i] = unit;
                }
            }
        }
    }
}

/// The parts of a selected line profile that container geometry reads,
/// compared between accumulator steps (`ruby::accumulate`). Floats are
/// compared by their bits, unquantized.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionDigest {
    pub(crate) height: u32,
    pub(crate) above: u32,
    /// Units and bounds (bits) of every partially selected group, by start.
    pub(crate) partial: Vec<(Range<usize>, u32, u32)>,
    /// Merged Ogham and edge-window removals, sorted by start for binary search.
    pub(crate) removed: Vec<Range<usize>>,
    /// Owner unit and content bounds (bits) of every edge-window replacement.
    pub(crate) replacements: Vec<(usize, SummaryBits)>,
}

/// `ContentSummary` bounds (normal, top, bottom, raw), including mark and em edges, as bits.
type ContentBits = ((u64, u64), [u64; 2], [u64; 2], [u64; 2]);
pub(crate) type SummaryBits = [Option<ContentBits>; 4];

impl SelectionDigest {
    /// The profile's height or above changed: every group moves.
    pub(crate) fn profile_changed(&self, other: &Self) -> bool {
        self.height != other.height || self.above != other.above
    }

    /// Source ranges whose partial group, edge-window removal or replacement
    /// is not the same in both digests.
    pub(crate) fn changed_ranges(&self, other: &Self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        for (a, b) in [(self, other), (other, self)] {
            out.extend(
                a.partial
                    .iter()
                    .filter(|p| !b.partial.contains(p))
                    .map(|p| p.0.clone()),
            );
            out.extend(
                a.removed
                    .iter()
                    .filter(|r| {
                        b.removed
                            .binary_search_by_key(&(r.start, r.end), |v| (v.start, v.end))
                            .is_err()
                    })
                    .cloned(),
            );
            out.extend(
                a.replacements
                    .iter()
                    .filter(|r| !b.replacements.contains(r))
                    .map(|r| r.0..r.0 + 1),
            );
        }
        out
    }
}

/// Resolve all requested columns against one actual selected line profile.
/// Production callers share the profile through `content_shared`.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) fn content(
    data: &ParagraphData,
    selected: Range<usize>,
    ranges: &[Range<usize>],
    boxes: &[Option<u32>],
    atomics: &AtomicSizes,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> ContentGeometry {
    content_shared(
        data,
        selected,
        ranges,
        boxes,
        atomics,
        &mut ProfileShare::default(),
        cx,
        sat,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn content_shared(
    data: &ParagraphData,
    selected: Range<usize>,
    ranges: &[Range<usize>],
    boxes: &[Option<u32>],
    atomics: &AtomicSizes,
    share: &mut ProfileShare,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> ContentGeometry {
    let owner = (data.id, data as *const ParagraphData as usize);
    let mut index = super::take_index(data, atomics, cx);
    // `Some(frame)` for a detached share: profile charges skip the
    // container's recording and count for `frame`.
    let parent = share.detached.as_ref().map(|d| d.parent);
    let memo = parent.map_or_else(
        crate::line::replay::Memo::default,
        crate::line::replay::Memo::detached,
    );
    let lookup = share
        .entry
        .as_ref()
        .filter(|e| cx.reuse_enabled() && e.owner == owner && e.selected == selected)
        .map(|e| (None, e.effects, None));
    let result = memo.cached(
        cx,
        sat,
        &mut (&mut index, &mut *share),
        lookup,
        |_, _, _| None,
        |(index, _), cx, sat| {
            let end =
                super::super::plan::hyphen_end(data, selected.end).filter(|e| *e > selected.start);
            let windows = end
                .and_then(|end| super::super::hyphen::line(data, selected.start, end, cx, sat))
                .unwrap_or_else(|| {
                    super::super::windows::measure(data, selected.start, selected.end, cx, sat)
                });
            let selection = index.select(data, &selected, &windows, cx, sat);
            count!(cx.ruby_profile_selects += 1);
            (Some(selection), crate::line::replay::Store::All)
        },
        |(index, share), cx, selection, finished| {
            if let Some(d) = share.detached.as_mut() {
                d.fresh += 1;
                d.note.calls += 1;
                if let Some(effects) = &finished {
                    d.note.sat.absorb(effects.sat());
                }
            }
            let selection = selection.expect("fresh profile selection");
            match finished {
                Some(effects) => {
                    let digest = parent.is_some().then(|| index.digest(&selection));
                    share.entry = Some(SharedSelection {
                        owner,
                        selected: selected.clone(),
                        effects,
                        selection,
                        digest,
                    });
                    None
                }
                None => {
                    count!(cx.ruby_profile_warnings += if parent.is_some() { 1 } else { 0 });
                    share.entry = None;
                    Some(selection)
                }
            }
        },
    );
    if result.replayed
        && let Some(d) = share.detached.as_mut()
    {
        d.note.calls += 1;
        d.note
            .sat
            .absorb(share.entry.as_ref().unwrap().effects.sat());
    }
    let fresh = result.value;
    let selection = fresh
        .as_ref()
        .unwrap_or_else(|| &share.entry.as_ref().unwrap().selection);
    if let Some(d) = share.detached.as_mut() {
        d.note.profile |= boxes
            .iter()
            .flatten()
            .any(|b| index.boxes[*b as usize].group.is_some())
            || ranges.iter().any(|r| !r.is_empty() && index.grouped(r));
    }
    let contents: Vec<crate::ruby::geometry::Bounds> = boxes
        .iter()
        .map(|b| {
            if let Some(b) = b {
                ContentBounds::from_edges(index.box_geometry[*b as usize].content)
                    .shift(index.box_delta(data, selection, *b))
                    .fixed(sat)
            } else {
                let (a, d) = crate::ruby::geometry::font_extents(data, 0, sat);
                crate::ruby::geometry::Bounds {
                    top: LayoutUnit::ZERO.sub(a, sat),
                    bottom: d,
                }
            }
        })
        .collect();
    let paints = boxes
        .iter()
        .zip(&contents)
        .map(|(b, content)| {
            if let Some(b) = b {
                ContentBounds::from_edges(index.box_geometry[*b as usize].paint)
                    .shift(index.box_delta(data, selection, *b))
                    .fixed(sat)
            } else {
                *content
            }
        })
        .collect();
    let leaf_areas: Vec<_> = ranges
        .iter()
        .map(|range| {
            if range.is_empty() {
                None
            } else {
                index.selected_content(data, selection, range, cx)
            }
        })
        .collect();
    let mut grouped_ancestor = false;
    let areas = ranges
        .iter()
        .enumerate()
        .map(|(i, range)| {
            if range.is_empty() {
                return None;
            }
            let mut area = leaf_areas[i];
            let boundary = boxes.get(i).copied().flatten();
            let first = data.units[range.start].parent_box;
            let last = data.units[range.end - 1].parent_box;
            for (mut owner, seen) in [(first, None), (last, first)] {
                // A column includes its own descendant inlines, but never an
                // independent containing inline or its ancestors.
                if let (Some(limit), Some(b)) = (boundary, owner)
                    && !index.includes_box(limit, b)
                {
                    continue;
                }
                while let Some(b) = owner {
                    // Stop at the first box shared by the two endpoint paths.
                    if seen.is_some_and(|other| index.includes_box(b, other)) {
                        break;
                    }
                    count!(cx.ruby_measure_visits += 1);
                    #[cfg(test)]
                    super::PAINT_ANCESTORS.set(super::PAINT_ANCESTORS.get() + 1);
                    grouped_ancestor |= index.boxes[b as usize].group.is_some();
                    area = ContentBounds::join(
                        area,
                        Some(
                            ContentBounds::from_edges(index.box_geometry[b as usize].paint)
                                .shift(index.box_delta(data, selection, b)),
                        ),
                    );
                    if Some(b) == boundary {
                        break;
                    }
                    owner = data.boxes[b as usize].parent;
                }
            }
            area.map(|a| a.fixed(sat))
        })
        .collect();
    if let Some(d) = share.detached.as_mut() {
        d.note.profile |= grouped_ancestor;
    }
    let marks = leaf_areas
        .iter()
        .map(|b| b.map_or([None, None], |b| b.fixed_marks(sat)))
        .collect();
    let ems = leaf_areas
        .iter()
        .map(|b| b.and_then(|b| b.fixed_em(sat)))
        .collect();
    let leaf_areas = leaf_areas
        .into_iter()
        .map(|b| b.map(|b| b.fixed(sat)))
        .collect();
    super::put_index(data, index, cx);
    ContentGeometry {
        areas,
        leaf_areas,
        contents,
        paints,
        marks,
        ems,
    }
}

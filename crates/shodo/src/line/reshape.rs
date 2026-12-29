use crate::analysis::units::UnitKind;
use crate::geometry::{LayoutUnit, Saturation};
use crate::line::fragments::{GlyphSource, RecordKind};
use crate::output::GlyphRunSource;
use crate::shape::GlyphStore;
use crate::{LayoutContext, Line};

type SourceClusterKey = usize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SourceCluster {
    key: SourceClusterKey,
    text_start: u32,
    text_end: u32,
    glyph_start: u32,
    glyph_end: u32,
}

impl SourceCluster {
    fn text(self) -> std::ops::Range<u32> {
        self.text_start..self.text_end
    }

    fn glyphs(self) -> std::ops::Range<u32> {
        self.glyph_start..self.glyph_end
    }
}

fn assign_parent_box(unit: &mut crate::analysis::units::Unit, stack: &mut Vec<u32>) {
    match unit.kind {
        UnitKind::Open { box_index } => {
            unit.parent_box = stack.last().copied();
            stack.push(box_index);
        }
        UnitKind::Close { .. } => {
            stack.pop();
            unit.parent_box = stack.last().copied();
        }
        _ => unit.parent_box = stack.last().copied(),
    }
}

fn finish_split_group(
    group: &mut Vec<usize>,
    source: Option<SourceCluster>,
    units: &mut [crate::analysis::units::Unit],
) {
    let Some(source) = source else {
        debug_assert!(group.is_empty());
        return;
    };
    let shared = std::sync::Arc::new(crate::analysis::units::SharedCluster {
        text: source.text(),
        glyphs: source.glyphs(),
        units: group[0]..group.last().unwrap() + 1,
        slices: group.clone(),
    });
    for i in group.drain(..) {
        units[i].shared_cluster = Some(std::sync::Arc::clone(&shared));
    }
}

#[derive(Clone, Debug)]
pub(crate) struct EdgeOverlay {
    pub(crate) glyphs: std::ops::Range<u32>,
    pub(crate) text: std::ops::Range<u32>,
    pub(crate) store: GlyphStore,
    pub(crate) runs: Vec<crate::shape::ShapedRun>,
    pub(crate) hyphen: Option<std::ops::Range<u32>>,
}

fn single_scalar(text: &str, range: &std::ops::Range<u32>) -> bool {
    text.get(range.start as usize..range.end as usize)
        .is_some_and(|s| !s.is_empty() && s.chars().nth(1).is_none())
}

#[test]
fn scalar_clusters_exclude_interior_character_boundaries() {
    for text in ["A", "é", "日", "𠮷", "fi", "a\u{301}", "لا", "日本", ""] {
        let source = format!("字{text}字");
        assert_eq!(
            single_scalar(&source, &(3..3 + text.len() as u32)),
            text.chars().count() == 1
        );
    }
}

/// Sizes of the cluster indexes before and after splitting ligatures.
/// Inline markers are excluded from both counts.
pub(crate) struct ClusterCounts {
    pub(crate) shaping: usize,
    pub(crate) selectable: usize,
}

/// Expose real grapheme opportunities inside a ligature without replacing
/// its shared glyphs. Prefix differences come from actual bounded shapes.
pub(crate) fn initialize_slices(
    data: &mut crate::paragraph::ParagraphData,
    first_line_cuts: Option<&[u32]>,
    cx: &mut LayoutContext,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
) -> ClusterCounts {
    use crate::analysis::units::BreakClass;
    // Markers, first-line cuts and break opportunities are UTF-8 boundaries.
    // None can fall inside a single scalar, regardless of its byte length.
    // A stable merge by start offset preserves the order, including ties.
    let mut previous = 0;
    let mut multibyte = false;
    if data.units.iter().all(|unit| {
        if unit.text.start < previous {
            return false;
        }
        previous = unit.text.start;
        if !matches!(unit.kind, UnitKind::Cluster { .. }) || unit.text.len() == 1 {
            return true;
        }
        multibyte = true;
        single_scalar(&data.text, &unit.text)
    }) {
        if multibyte {
            // Match the exact capacity of the merged vector this replaces.
            data.units.shrink_to_fit();
        }
        let mut stack = Vec::new();
        let mut clusters = 0;
        for unit in &mut data.units {
            assign_parent_box(unit, &mut stack);
            clusters += usize::from(matches!(unit.kind, UnitKind::Cluster { .. }));
        }
        return ClusterCounts {
            shaping: clusters,
            selectable: clusters,
        };
    }
    let original = std::mem::take(&mut data.units);
    let mut units = Vec::with_capacity(original.len());
    let mut source_clusters = Vec::new();
    let mut markers = Vec::new();
    for (i, unit) in original.iter().enumerate() {
        if !matches!(unit.kind, UnitKind::Cluster { .. }) {
            markers.push((i, unit.clone()));
        }
    }
    let shaping = original.len() - markers.len();
    let mut offsets: Vec<_> = markers.iter().map(|(_, u)| u.text.start).collect();
    let marker_offsets = first_line_cuts.map(|_| offsets.clone());
    if let Some(cuts) = first_line_cuts {
        // The alternate line may end within a normal-set ligature even if
        // normal CSS forbids a soft break there. These are cursor slices,
        // and retain the normal set's original break class.
        offsets = crate::sorted::merge_sorted_unique(&offsets, cuts);
    } else {
        offsets.dedup();
    }
    let opportunities = &data.breaks.opportunities;
    let mut opportunity_cursor = 0;
    let mut previous_cluster_end = 0;
    let mut previous_text = None;
    let mut original = original.into_iter().enumerate().peekable();
    while let Some((i, unit)) = original.next() {
        let storage_split = previous_text
            .as_ref()
            .is_some_and(|text| text == &unit.text)
            || original
                .peek()
                .is_some_and(|(_, next)| next.text == unit.text);
        previous_text = Some(unit.text.clone());
        let UnitKind::Cluster { glyphs, .. } = &unit.kind else {
            continue;
        };
        // Cluster ranges normally advance in source order. Reuse the cursor
        // rather than binary-searching the whole opportunity list twice per
        // cluster; overlapping storage owners still use an exact lookup.
        let begin = if unit.text.start < previous_cluster_end {
            opportunities.partition_point(|o| o.offset <= unit.text.start)
        } else {
            while opportunity_cursor < opportunities.len()
                && opportunities[opportunity_cursor].offset <= unit.text.start
            {
                opportunity_cursor += 1;
            }
            opportunity_cursor
        };
        let mut end = begin;
        while end < opportunities.len() && opportunities[end].offset < unit.text.end {
            end += 1;
        }
        opportunity_cursor = end;
        previous_cluster_end = unit.text.end;
        let marker_start = offsets.partition_point(|o| *o <= unit.text.start);
        let marker_end = offsets.partition_point(|o| *o < unit.text.end);
        // Nearly every cluster has no interior boundary; keep it as is
        // without allocating a boundary list.
        if marker_start == marker_end
            && opportunities[begin..end]
                .iter()
                .all(|o| o.class == BreakClass::Prohibited)
        {
            units.push((i, unit));
            continue;
        }
        let mut boundaries: Vec<_> = opportunities[begin..end]
            .iter()
            .filter(|o| o.class != BreakClass::Prohibited)
            .copied()
            .collect();
        for offset in &offsets[marker_start..marker_end] {
            boundaries.push(data.breaks.at(*offset));
        }
        boundaries.sort_unstable_by_key(|b| b.offset);
        boundaries.dedup_by_key(|b| b.offset);
        if boundaries.is_empty() || storage_split {
            units.push((i, unit));
            continue;
        }
        if data
            .limits
            .max_reshape_window_bytes
            .is_some_and(|max| u64::from(unit.text.end - unit.text.start) > max)
        {
            warnings.push(
                crate::limits::WarningKind::Unsupported,
                "intra-cluster reshape window exceeded; retaining whole cluster",
            );
            units.push((i, unit));
            continue;
        }
        let mut measured = Vec::with_capacity(boundaries.len());
        for boundary in &boundaries {
            let mut prefix = unit.clone();
            prefix.text.end = boundary.offset;
            let Some((store, _)) = crate::shape::shape_window(data, &prefix, cx, warnings, sat)
            else {
                break;
            };
            let width = store
                .advance
                .iter()
                .fold(LayoutUnit::ZERO, |p, w| p.add(*w, sat));
            // A break must leave a renderable remainder. Keeping only the
            // initial prefixes can accept a ligature slice whose suffix
            // expands past the glyph budget and then reuse the whole glyph.
            drop(store);
            let mut suffix = unit.clone();
            suffix.text.start = boundary.offset;
            if crate::shape::shape_window(data, &suffix, cx, warnings, sat).is_none() {
                break;
            }
            measured.push(width);
        }
        if measured.len() != boundaries.len() {
            units.push((i, unit));
            continue;
        }
        let source = SourceCluster {
            key: i,
            text_start: unit.text.start,
            text_end: unit.text.end,
            glyph_start: glyphs.start,
            glyph_end: glyphs.end,
        };
        source_clusters.push(source);
        let mut start = unit.text.start;
        let mut previous = LayoutUnit::ZERO;
        for (boundary, width) in boundaries.iter().zip(measured) {
            let mut slice = unit.clone();
            slice.slice_advance = width.sub(previous, sat);
            slice.text = start..boundary.offset;
            slice.break_after = boundary.class;
            slice.emergency_min_content = boundary.min_content;
            slice.first_line_cursor = boundary.class == BreakClass::Prohibited
                && marker_offsets
                    .as_ref()
                    .is_some_and(|m| m.binary_search(&boundary.offset).is_err());
            slice.unsafe_to_break = true;
            slice.unsafe_to_concat |= start > unit.text.start;
            units.push((i, slice));
            previous = width;
            start = boundary.offset;
        }
        let total = glyphs.clone().fold(LayoutUnit::ZERO, |p, g| {
            p.add(data.glyphs.advance[g as usize], sat)
        });
        let mut last = unit;
        last.slice_advance = total.sub(previous, sat);
        last.text.start = start;
        last.unsafe_to_concat = true;
        units.push((i, last));
    }
    // Merge text slices and original markers in source order. A marker at
    // a continuation's start precedes that continuation, even though the
    // original ligature owner came from an earlier item.
    let selectable = units.len();
    let mut merged = Vec::with_capacity(units.len() + markers.len());
    let mut markers = markers.into_iter().peekable();
    let mut parent_stack = Vec::new();
    let mut group = Vec::new();
    let mut group_source = None;
    let mut source_cursor = 0;
    for (ordinal, mut unit) in units {
        while source_cursor < source_clusters.len() && source_clusters[source_cursor].key < ordinal
        {
            source_cursor += 1;
        }
        let source = source_clusters
            .get(source_cursor)
            .copied()
            .filter(|source| source.key == ordinal);
        let source_start = source.map(|source| source.text_start);
        while markers.peek().is_some_and(|(i, marker)| {
            marker.text.start < unit.text.start
                || marker.text.start == unit.text.start
                    && (*i < ordinal || source_start.is_some_and(|start| unit.text.start > start))
        }) {
            let mut marker = markers.next().unwrap().1;
            assign_parent_box(&mut marker, &mut parent_stack);
            merged.push(marker);
        }
        if group_source.map(|source: SourceCluster| source.key) != source.map(|source| source.key) {
            finish_split_group(&mut group, group_source, &mut merged);
            group_source = source;
        }
        assign_parent_box(&mut unit, &mut parent_stack);
        let index = merged.len();
        merged.push(unit);
        if source.is_some() {
            group.push(index);
        }
    }
    for (_, mut marker) in markers {
        assign_parent_box(&mut marker, &mut parent_stack);
        merged.push(marker);
    }
    finish_split_group(&mut group, group_source, &mut merged);
    data.units = merged;
    ClusterCounts {
        shaping,
        selectable,
    }
}

/// Materialize selected edge shapes before alignment reads their widths.
pub(super) fn prepare(
    data: &crate::paragraph::ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) {
    if scan.prepared {
        return;
    }
    let windows = super::windows::measure(data, start, scan.end, cx, sat);
    apply_windows(data, start, scan, windows, cx, sat);
}

pub(super) fn apply_windows(
    data: &crate::paragraph::ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    windows: Vec<super::windows::Window>,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) {
    materialize(data, start, scan, windows, true, cx, sat);
}

pub(super) fn materialize_windows(
    data: &crate::paragraph::ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    windows: Vec<super::windows::Window>,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> LayoutUnit {
    materialize(data, start, scan, windows, false, cx, sat)
}

#[allow(clippy::too_many_arguments)]
fn materialize(
    data: &crate::paragraph::ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    windows: Vec<super::windows::Window>,
    update_content: bool,
    cx: &mut LayoutContext,
    sat: &mut Saturation,
) -> LayoutUnit {
    let mut delta = LayoutUnit::ZERO;
    scan.prepared = true;
    for window in windows {
        if scan.overlays.iter().any(|existing| {
            existing.glyphs.start < window.overlay.glyphs.end
                && window.overlay.glyphs.start < existing.glyphs.end
        }) {
            continue;
        }
        let count = scan
            .overlays
            .iter()
            .map(|w| w.store.len() as u64)
            .sum::<u64>()
            + window.overlay.store.len() as u64;
        if data.limits.max_shaped_glyphs.is_some_and(|max| count > max) {
            cx.warnings.push(
                crate::limits::WarningKind::Unsupported,
                "aggregate line edge glyph budget exceeded; keeping shared glyphs",
            );
            continue;
        }
        for (index, old, new) in window.changes {
            let (old, new) = if update_content {
                (
                    scan.widths[index - start],
                    new.add(data.unit_spacing[index].word, sat),
                )
            } else {
                super::windows::spaced_change(data, index, old, new, sat)
            };
            scan.widths[index - start] = new;
            if index < scan.hang_start {
                if update_content {
                    scan.content = scan.content.sub(old, sat).add(new, sat);
                } else {
                    delta = delta.add(new.sub(old, sat), sat);
                }
            }
        }
        scan.overlays.push(window.overlay);
    }
    delta
}

struct OwnedPart {
    glyphs: std::ops::Range<u32>,
    clusters: std::ops::Range<u32>,
    run: u32,
}
struct SourceWindow {
    shared: std::ops::Range<u32>,
    text: std::ops::Range<u32>,
    glyphs: std::ops::Range<u32>,
    parts: Vec<OwnedPart>,
}

fn shared_pen(
    line: &Line,
    record: &crate::line::fragments::FragmentRecord,
    sources: &[SourceWindow],
    overlay: &GlyphStore,
    g: u32,
    sat: &mut Saturation,
) -> LayoutUnit {
    let RecordKind::Glyphs { glyphs, text, .. } = &record.kind else {
        unreachable!()
    };
    if g == glyphs.end {
        return record.inline_size;
    }
    if let Some((start, positions)) = &line.positions {
        return positions[(g - start) as usize] - positions[(glyphs.start - start) as usize];
    }
    let mut p = line.data.glyphs().pen(g as usize) - line.data.glyphs().pen(glyphs.start as usize);
    for window in sources {
        let begin = window.shared.start.max(glyphs.start);
        let end = window.shared.end.min(g);
        if begin >= end {
            continue;
        }
        let from = line
            .data
            .glyphs()
            .cluster(begin as usize)
            .max(text.start)
            .max(window.text.start);
        let to = line.data.glyphs().cluster(end as usize).min(text.end);
        let actual = &overlay.cluster[window.glyphs.start as usize..window.glyphs.end as usize];
        let a = actual.partition_point(|c| *c < from) + window.glyphs.start as usize;
        let b = actual.partition_point(|c| *c < to) + window.glyphs.start as usize;
        let new = overlay_width(overlay, a..b, sat);
        let old = (begin..end).fold(LayoutUnit::ZERO, |p, i| {
            p.add(line.data.glyphs().advance(i as usize), sat)
        });
        p = p.add(new.sub(old, sat), sat);
    }
    p
}

/// Overlay advance plus allocated spacing of the overlay glyphs `glyphs`.
fn overlay_width(
    overlay: &GlyphStore,
    glyphs: std::ops::Range<usize>,
    sat: &mut Saturation,
) -> LayoutUnit {
    glyphs.fold(LayoutUnit::ZERO, |p, g| {
        p.add(overlay.advance[g], sat).add(
            overlay.spacing.as_ref().map_or(LayoutUnit::ZERO, |s| s[g]),
            sat,
        )
    })
}

/// Append the overlay glyphs of each owned part whose clusters start in
/// `text`, in part order. Parts without such glyphs are skipped.
fn select_owned<'a>(
    overlay: &GlyphStore,
    parts: &'a [OwnedPart],
    text: std::ops::Range<u32>,
    selected: &mut Vec<(&'a OwnedPart, std::ops::Range<u32>)>,
) {
    for owner in parts {
        let clusters = &overlay.cluster[owner.glyphs.start as usize..owner.glyphs.end as usize];
        let a = owner.glyphs.start + clusters.partition_point(|c| *c < text.start) as u32;
        let b = owner.glyphs.start + clusters.partition_point(|c| *c < text.end) as u32;
        if a < b {
            selected.push((owner, a..b));
        }
    }
}

/// Overlay cluster indices `(first, end)` that cover the glyphs `actual` of
/// `owner`.
fn cluster_span(
    clusters: &[crate::output::OverlayCluster],
    owner: &OwnedPart,
    actual: &std::ops::Range<u32>,
) -> (u32, u32) {
    let c = &clusters[owner.clusters.start as usize..owner.clusters.end as usize];
    let ca = owner.clusters.start + c.partition_point(|c| c.glyphs.end <= actual.start) as u32;
    let cb = owner.clusters.start + c.partition_point(|c| c.glyphs.start < actual.end) as u32;
    (ca, cb)
}

pub(super) fn apply(line: &mut Line, sat: &mut Saturation) {
    let crate::output::Records::List { pending, .. } = &mut line.fragments else {
        return;
    };
    let windows = std::mem::take(pending);
    if windows.is_empty() {
        return;
    }
    let mut overlay = GlyphStore::default();
    let mut sources = Vec::new();
    let mut overlay_clusters = Vec::new();
    let mut overlay_runs = Vec::new();
    for window in windows {
        let start = overlay.len() as u32;
        let mut parts = Vec::new();
        for mut run in window.runs {
            let cluster_start = overlay_clusters.len() as u32;
            let mut g = run.glyphs.start as usize;
            while g < run.glyphs.end as usize {
                let mut end = g + 1;
                while end < run.glyphs.end as usize
                    && window.store.cluster[end] == window.store.cluster[g]
                {
                    end += 1;
                }
                overlay_clusters.push(crate::output::OverlayCluster {
                    glyphs: start + g as u32..start + end as u32,
                    text: window.store.cluster[g]..if end < run.glyphs.end as usize {
                        window.store.cluster[end]
                    } else {
                        run.text.end
                    },
                });
                g = end;
            }
            run.glyphs = start + run.glyphs.start..start + run.glyphs.end;
            let index = overlay_runs.len() as u32;
            parts.push(OwnedPart {
                glyphs: run.glyphs.clone(),
                clusters: cluster_start..overlay_clusters.len() as u32,
                run: index,
            });
            overlay_runs.push(run);
        }
        if window.store.spacing.is_some() || overlay.spacing.is_some() {
            let spacing = overlay
                .spacing
                .get_or_insert_with(|| vec![LayoutUnit::ZERO; start as usize]);
            spacing.extend(
                window
                    .store
                    .spacing
                    .unwrap_or_else(|| vec![LayoutUnit::ZERO; window.store.id.len()]),
            );
        }
        if window.store.leading.is_some() || overlay.leading.is_some() {
            let leading = overlay
                .leading
                .get_or_insert_with(|| vec![LayoutUnit::ZERO; start as usize]);
            leading.extend(
                window
                    .store
                    .leading
                    .unwrap_or_else(|| vec![LayoutUnit::ZERO; window.store.id.len()]),
            );
        }
        overlay.flags.extend(window.store.flags);
        overlay.id.extend(window.store.id);
        overlay.advance.extend(window.store.advance);
        overlay.pen.extend(window.store.pen);
        overlay.append_offsets(start as usize, window.store.offsets);
        overlay.cluster.extend(window.store.cluster);
        sources.push(SourceWindow {
            shared: window.glyphs,
            text: window.text,
            glyphs: start..overlay.len() as u32,
            parts,
        });
    }
    let mut records = Vec::new();
    let mut index_map = Vec::new();
    // This runs before measure_metrics; rebuilding shifts here would only
    // copy initial zeros that the final metric solution replaces.
    for record in &line.fragments {
        index_map.push(records.len() as u32);
        let RecordKind::Glyphs { glyphs, text, .. } = &record.kind else {
            records.push(record.clone());
            continue;
        };
        if glyphs.is_empty() {
            // A standalone soft hyphen has no shared glyph index to replace.
            // Select generated glyphs by its retained source text instead.
            let mut selected = Vec::new();
            for window in &sources {
                if window.text.end <= text.start || text.end <= window.text.start {
                    continue;
                }
                select_owned(&overlay, &window.parts, text.clone(), &mut selected);
            }
            if selected.is_empty() {
                records.push(record.clone());
                continue;
            }
            let mut consumed = LayoutUnit::ZERO;
            for (position, (owner, actual)) in selected.iter().enumerate() {
                let natural =
                    overlay_width(&overlay, actual.start as usize..actual.end as usize, sat);
                let advance = if position + 1 == selected.len() {
                    record.inline_size.sub(consumed, sat)
                } else {
                    natural
                };
                let mut part = record.clone();
                part.inline_start = record.inline_start
                    + if record.level % 2 != line.data.base_level() % 2 {
                        record.inline_size - consumed - advance
                    } else {
                        consumed
                    };
                part.inline_size = advance;
                let (ca, cb) = cluster_span(&overlay_clusters, owner, actual);
                if let RecordKind::Glyphs { source, item, .. } = &mut part.kind {
                    *item = overlay_runs[owner.run as usize].item;
                    *source = GlyphSource::Overlay {
                        glyphs: (actual.start, actual.end),
                        clusters: (ca, cb),
                        run: Some(owner.run),
                    };
                }
                records.push(part);
                consumed = consumed.add(advance, sat);
            }
            continue;
        }
        let mut cuts = vec![glyphs.start, glyphs.end];
        for window in &sources {
            if window.shared.start < glyphs.end && glyphs.start < window.shared.end {
                cuts.push(window.shared.start.max(glyphs.start));
                cuts.push(window.shared.end.min(glyphs.end));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        let reversed = record.level % 2 != line.data.base_level() % 2;
        let mut parts = Vec::new();
        for pair in cuts.windows(2) {
            let (begin, end) = (pair[0], pair[1]);
            let left = shared_pen(line, record, &sources, &overlay, begin, sat);
            let right = shared_pen(line, record, &sources, &overlay, end, sat);
            let width = right.sub(left, sat);
            let from = line.data.glyphs().cluster(begin as usize).max(text.start);
            let to = if end == glyphs.end {
                text.end
            } else {
                line.data.glyphs().cluster(end as usize)
            };
            if let Some(window) = sources
                .iter()
                .find(|w| w.shared.start <= begin && end <= w.shared.end)
            {
                let mut selected = Vec::new();
                select_owned(&overlay, &window.parts, from..to, &mut selected);
                let mut consumed = LayoutUnit::ZERO;
                for (position, (owner, actual)) in selected.iter().enumerate() {
                    let natural =
                        overlay_width(&overlay, actual.start as usize..actual.end as usize, sat);
                    let advance = if position + 1 == selected.len() {
                        width.sub(consumed, sat)
                    } else {
                        natural
                    };
                    let mut part = record.clone();
                    part.inline_start = record.inline_start
                        + if reversed {
                            record.inline_size - left - consumed - advance
                        } else {
                            left + consumed
                        };
                    part.inline_size = advance;
                    let (ca, cb) = cluster_span(&overlay_clusters, owner, actual);
                    if let RecordKind::Glyphs {
                        glyphs,
                        text,
                        source,
                        item,
                        ..
                    } = &mut part.kind
                    {
                        *glyphs = begin..end;
                        *text = overlay.cluster[actual.start as usize]
                            ..if actual.end == owner.glyphs.end {
                                overlay_runs[owner.run as usize].text.end
                            } else {
                                overlay.cluster[actual.end as usize]
                            };
                        *item = overlay_runs[owner.run as usize].item;
                        *source = GlyphSource::Overlay {
                            glyphs: (actual.start, actual.end),
                            clusters: (ca, cb),
                            run: Some(owner.run),
                        };
                    }
                    parts.push(part);
                    consumed = consumed.add(advance, sat);
                }
            } else {
                let mut part = record.clone();
                part.inline_start = record.inline_start
                    + if reversed {
                        record.inline_size - right
                    } else {
                        left
                    };
                part.inline_size = width;
                if let RecordKind::Glyphs {
                    glyphs,
                    text,
                    source,
                    ..
                } = &mut part.kind
                {
                    *glyphs = begin..end;
                    *text = from..to;
                    *source = GlyphSource::Shared;
                }
                parts.push(part);
            }
        }
        if reversed {
            parts.reverse();
        }
        records.extend(parts);
    }
    for record in &mut records {
        if let RecordKind::InlineBox {
            parent: Some(parent),
            ..
        } = &mut record.kind
        {
            *parent = index_map[*parent as usize];
        }
    }
    let crate::output::Records::List {
        records: current, ..
    } = &mut line.fragments
    else {
        unreachable!()
    };
    *current = records;
    line.overlay_clusters = overlay_clusters.into_boxed_slice();
    line.overlay_runs = overlay_runs.into_boxed_slice();
    line.overlay = Some(Box::new(overlay));
}

#[cfg(test)]
mod tests {
    #[test]
    fn edge_overlay_exposes_changed_count_clusters_and_positions() {
        use crate::font::FontFaceDescriptor;
        use crate::limits::Limits;
        use crate::style::{FontFamily, FontFeature, InlineStyle, ParagraphStyle};
        use crate::{
            AtomicSizes, Fragment, LayoutContext, LineConstraint, LineResult, ParagraphBuilder,
        };
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let style = ParagraphStyle {
            root: InlineStyle {
                font_families: vec![FontFamily::Named("Latin".into())],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.push_text(
            crate::node::TextSource::Generated {
                node: crate::node::NodeId(1),
            },
            "ffi",
        );
        let mut p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
        assert_eq!(p.data.glyphs.len(), 1);
        // Force a real edge shape with another GSUB result, isolating the
        // owned-source contract from the separate intra-cluster break work.
        let data = std::sync::Arc::get_mut(&mut p.data).unwrap();
        std::sync::Arc::make_mut(&mut data.styles)[0]
            .font_features
            .push(FontFeature {
                tag: *b"liga",
                value: 0,
            });
        // This fixture mutates otherwise immutable paragraph styles.
        data.shape_features = crate::shape::FeatureSets::new(&data.shape_items, &data.styles);
        data.units[0].unsafe_to_break = true;
        let LineResult::Line(line) = p.next_line(
            &mut LayoutContext::new(),
            p.start_token(),
            &Default::default(),
            &LineConstraint::new(1000.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!()
        };
        let run = line
            .fragments()
            .find_map(|f| {
                if let Fragment::GlyphRun(r) = f {
                    Some(r)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(run.glyphs().len(), 3);
        assert_eq!(run.clusters().len(), 3);
        assert_eq!(
            run.clusters().map(|c| c.text_range).collect::<Vec<_>>(),
            vec![0..1, 1..2, 2..3]
        );
        for (i, g) in run.glyphs().enumerate() {
            assert_eq!(run.glyphs().get(i), Some(g));
            assert_eq!(g.cluster, i as u32);
        }
        assert!(run.glyphs().get(3).is_none());
        let natural = run.glyphs().map(|g| g.advance).sum::<f32>();
        assert!((run.inline_size() - natural).abs() < 0.02);
        assert!((line.inline_size() - natural).abs() < 0.02);
        assert_eq!(p.data.glyphs.len(), 1);
        let original: Vec<_> = run.glyphs().collect();
        let options = crate::style::LineOptions {
            text_align: crate::style::TextAlign::JustifyAll,
            text_align_last: crate::style::TextAlignLast::Justify,
            text_justify: crate::style::TextJustify::InterCharacter,
            ..Default::default()
        };
        let LineResult::Line(justified) = p.next_line(
            &mut LayoutContext::new(),
            p.start_token(),
            &options,
            &LineConstraint::new(100.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!()
        };
        let overlay = justified
            .overlay
            .as_ref()
            .expect("justification should use the reshaped owned overlay");
        let spacing = overlay
            .spacing
            .as_ref()
            .expect("owned overlay should retain per-glyph justification spacing");
        assert_eq!(spacing.len(), 3);
        assert!(
            spacing
                .iter()
                .any(|space| *space != crate::geometry::LayoutUnit::ZERO)
        );
        let run = justified
            .fragments()
            .find_map(|f| match f {
                Fragment::GlyphRun(r) => Some(r),
                _ => None,
            })
            .unwrap();
        let extra = (100.0 - natural) / 2.0;
        assert!((justified.inline_size() - 100.0).abs() < 0.02);
        for (i, g) in run.glyphs().enumerate() {
            assert!(
                (g.inline_position - original[i].inline_position - extra * i as f32).abs() < 0.03
            );
            assert!(
                (g.advance - original[i].advance - if i < 2 { extra } else { 0.0 }).abs() < 0.03
            );
        }
        assert!((run.clusters().map(|c| c.shaping_advance).sum::<f32>() - natural).abs() < 0.02);
        let LineResult::Line(extreme) = p.next_line(
            &mut LayoutContext::new(),
            p.start_token(),
            &options,
            &LineConstraint::new(30_000_000.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!()
        };
        assert!(
            extreme
                .overlay
                .as_ref()
                .unwrap()
                .pen
                .iter()
                .all(|p| p.raw().abs() <= crate::shape::RUN_PEN_LIMIT)
        );
    }

    #[test]
    fn changed_edge_width_moves_shared_neighbors() {
        use crate::font::FontFaceDescriptor;
        use crate::limits::Limits;
        use crate::style::{FontFamily, InlineStyle, ParagraphStyle};
        use crate::{
            AtomicSizes, Fragment, LayoutContext, LineConstraint, LineResult, ParagraphBuilder,
        };
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        fonts
            .register_face(
                crate::test_support::fonts::LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let style = ParagraphStyle {
            root: InlineStyle {
                font_families: vec![FontFamily::Named("Latin".into())],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.push_text(
            crate::node::TextSource::Generated {
                node: crate::node::NodeId(1),
            },
            "z AV x",
        );
        let mut p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
        let LineResult::Line(first) = p.next_line(
            &mut LayoutContext::new(),
            p.start_token(),
            &Default::default(),
            &LineConstraint::new(1.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!()
        };
        let token = first.break_token();
        drop(first);
        let data = std::sync::Arc::get_mut(&mut p.data).unwrap();
        std::sync::Arc::make_mut(&mut data.styles)[0].font_kerning =
            crate::style::FontKerning::None;
        data.shape_features = crate::shape::FeatureSets::new(&data.shape_items, &data.styles);
        data.units
            .iter_mut()
            .find(|u| u.text.start == 2)
            .unwrap()
            .unsafe_to_concat = true;
        let LineResult::Line(line) = p.next_line(
            &mut LayoutContext::new(),
            token,
            &Default::default(),
            &LineConstraint::new(1000.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!()
        };
        let actual = line
            .fragments()
            .filter_map(|f| {
                if let Fragment::GlyphRun(r) = f {
                    Some(r)
                } else {
                    None
                }
            })
            .flat_map(|r| r.glyphs())
            .collect::<Vec<_>>();
        let font = harfrust::Font::new(crate::test_support::fonts::LATIN.to_vec(), 0).unwrap();
        let shaper = harfrust::ShaperFont::new(&font);
        let mut buffer = harfrust::Buffer::new();
        buffer.push_str("AV x");
        buffer.guess_segment_properties();
        let features = [harfrust::Feature::new(harfrust::Tag::new(b"kern"), 0, ..)];
        harfrust::shape(
            &shaper,
            &mut buffer,
            harfrust::ShapeOptions::default().features(&features),
        )
        .unwrap();
        let shaped = buffer;
        assert_eq!(actual.len(), shaped.len());
        let mut pen = 0.0;
        for ((g, info), pos) in actual
            .iter()
            .zip(shaped.glyph_infos())
            .zip(shaped.glyph_positions())
        {
            assert_eq!(g.id, info.glyph_id);
            assert_eq!(g.cluster, info.cluster + 2);
            assert!(
                (g.inline_position - pen).abs() < 0.04,
                "cluster {}: {} vs {pen}",
                g.cluster,
                g.inline_position
            );
            pen +=
                (pos.x_advance as f32 * 16.0 / shaper.units_per_em() as f32 * 64.0).round() / 64.0;
        }
    }

    #[test]
    fn flagged_edges_use_owned_overlay_and_window_limit_falls_back() {
        use crate::limits::{Limits, WarningKind};
        use crate::style::{LineOptions, ParagraphStyle};
        use crate::{
            AtomicSizes, Fragment, LayoutContext, LineConstraint, LineResult, ParagraphBuilder,
        };
        for budget in [0, 4096] {
            let limits = Limits {
                max_reshape_window_bytes: Some(budget),
                ..Limits::default()
            };
            let fonts = crate::font::FontCollection::new(&limits);
            let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
            b.push_text(
                crate::node::TextSource::Generated {
                    node: crate::node::NodeId(1),
                },
                "a b",
            );
            let mut p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
            for u in &mut std::sync::Arc::get_mut(&mut p.data).unwrap().units {
                u.unsafe_to_break = true;
                u.unsafe_to_concat = true;
            }
            let mut cx = LayoutContext::new();
            let LineResult::Line(l) = p.next_line(
                &mut cx,
                p.start_token(),
                &LineOptions::default(),
                &LineConstraint::new(20.0),
                &AtomicSizes::EMPTY,
            ) else {
                panic!()
            };
            assert_eq!(l.overlay.is_some(), budget != 0);
            if budget == 0 {
                assert!(
                    cx.take_warnings()
                        .iter()
                        .any(|w| w.kind == WarningKind::Unsupported)
                );
            }
            let LineResult::Line(next) = p.next_line(
                &mut cx,
                l.break_token(),
                &LineOptions::default(),
                &LineConstraint::new(20.0),
                &AtomicSizes::EMPTY,
            ) else {
                panic!()
            };
            assert_eq!(next.overlay.is_some(), budget != 0);
            drop(p);
            drop(fonts);
            for line in [l, next] {
                let ids: Vec<_> = line
                    .fragments()
                    .filter_map(|f| match f {
                        Fragment::GlyphRun(r) => {
                            assert!(r.font_data().is_some());
                            Some(r.glyphs().map(|g| g.id).collect::<Vec<_>>())
                        }
                        _ => None,
                    })
                    .flatten()
                    .collect();
                assert_eq!(ids.len(), line.text_range().len());
            }
        }
    }
}

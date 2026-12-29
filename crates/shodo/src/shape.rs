//! Shaping into structure-of-arrays glyph storage.
//!
//! Harfrust shapes matched fonts; absent fonts use deterministic .notdef
//! advances. Cluster groups are kept in logical order, with intra-cluster
//! offsets normalized so public output applies bidi reversal once.

// HarfRust 0.16.2 Buffer::enter sets the maximum glyph count to
// max(65536, 512 * input length). Re-audit before updating HarfRust.
const EXPANSION_FACTOR: u64 = 512;
const MIN_EXPANSION: u64 = 65536;

pub(crate) fn expansion_ceiling(scalars: usize) -> u64 {
    MIN_EXPANSION.max((scalars as u64).saturating_mul(EXPANSION_FACTOR))
}

pub(crate) fn expansion_window(
    expansion: crate::font::Expansion,
    ascii: bool,
    remaining: u64,
) -> Result<usize, LimitExceeded> {
    use crate::font::Expansion;
    let (minimum, factor) = match expansion {
        Expansion::None => return Ok(usize::MAX),
        Expansion::Terminal(n) if ascii => (u64::from(n), u64::from(n)),
        _ => (MIN_EXPANSION, EXPANSION_FACTOR),
    };
    Limits::check(
        Some(remaining),
        crate::limits::LimitKind::ShapedGlyphs,
        minimum,
    )?;
    Ok(usize::try_from(remaining / factor).unwrap_or(usize::MAX))
}

pub(crate) mod cache;
pub(crate) mod compact;
mod features;
pub(crate) use features::FeatureSets;
mod input;
mod instance;
mod instance_cache;
pub(crate) use instance_cache::WindowInstances;
pub(crate) mod orientation;
mod window;
use crate::limits::ledger::{LimitsLedger, Reservations};
pub(crate) use instance::RunInstance;
pub(crate) use instance::resolve as resolve_instance;
use std::sync::Arc;

use std::ops::Range;

#[cfg(test)]
std::thread_local! {
    pub(super) static HARFRUST_SHAPE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static GLYPH_ORDER_ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static GLYPH_ORDER_STABLE_SORTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CFF_ORIGIN_DELTA_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COMBINED_WIDTH_GROUP_CLONE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COMBINED_WIDTH_GROUP_CLONE_SCALARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COMBINED_WIDTH_GROUP_CLONE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COMBINED_WIDTH_TRIAL_STORE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COMBINED_WIDTH_PROBE_MODE: std::cell::Cell<CombinedWidthProbeMode> = const { std::cell::Cell::new(CombinedWidthProbeMode::ScopedReuse) };
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CombinedWidthProbeMode {
    /// Reference: select with cloned trial groups, then shape every item
    /// through the scoped path.
    CloneReference,
    /// Reference variant that borrows the trial feature override.
    FeatureView,
    /// Production: reuse the selected trial output under BaseScope replay.
    ScopedReuse,
}

#[cfg(test)]
pub(crate) fn set_combined_width_probe_mode(mode: CombinedWidthProbeMode) {
    COMBINED_WIDTH_PROBE_MODE.with(|current| current.set(mode));
}

#[cfg(test)]
pub(crate) fn combined_width_probe_mode_for_test() -> CombinedWidthProbeMode {
    COMBINED_WIDTH_PROBE_MODE.with(std::cell::Cell::get)
}

use crate::font::FontId;
use crate::geometry::{LayoutUnit, Saturation, WritingMode};
use crate::limits::{LimitExceeded, Limits};
use skrifa::{MetadataProvider, raw::TableProvider};

// HarfRust centers CFF ink when VORG is absent. Preserve the OpenType origin
// from the CFF outline top plus vmtx TSB by replacing that fallback origin.
fn cff_vertical_origin_delta(
    font: &skrifa::FontRef<'_>,
    glyph_id: u32,
    coords: &[skrifa::instance::NormalizedCoord],
    fallback_origin: i32,
) -> Option<f32> {
    #[cfg(test)]
    CFF_ORIGIN_DELTA_CALLS.with(|calls| calls.set(calls.get() + 1));
    let glyph = skrifa::GlyphId::new(glyph_id);
    let bounds = font
        .glyph_metrics(
            skrifa::instance::Size::unscaled(),
            skrifa::instance::LocationRef::new(coords),
        )
        .bounds(glyph)?;
    let tsb = f32::from(font.vmtx().ok()?.side_bearing(glyph)?);
    let vvar = font.vvar().ok();
    let origin = bounds.y_max
        + tsb
        + vvar
            .as_ref()
            .and_then(|v| v.tsb_delta(glyph, coords))
            .map_or(0.0, |delta| delta.to_i32() as f32)
        + vvar
            .as_ref()
            .and_then(|v| v.v_origin_y_delta(glyph, coords))
            .map_or(0.0, |delta| delta.to_i32() as f32);
    Some(origin - fallback_origin as f32)
}

/// A run is closed before its pen position would exceed this value, so
/// differences between pen positions within a run never saturate.
pub(crate) const RUN_PEN_LIMIT: i32 = 1 << 30;

#[derive(Clone, Debug, Default)]
pub(crate) struct GlyphStore {
    #[cfg(test)]
    pub(crate) _cache_clone_probe: cache_clone_probe::CloneProbe,
    pub(crate) id: Vec<u32>,
    pub(crate) advance: Vec<LayoutUnit>,
    /// Pen position before the glyph, relative to the start of its run.
    pub(crate) pen: Vec<LayoutUnit>,
    /// Inline and block placement, with an implicit all-zero suffix.
    pub(crate) offsets: Vec<[LayoutUnit; 2]>,
    /// Byte offset of the glyph's character in the processed text.
    pub(crate) cluster: Vec<u32>,
    /// Bits0/1: unsafe to break/concat before this shaping cluster.
    pub(crate) flags: Vec<u8>,
    /// Per-glyph layout spacing for tracked/word-spaced/justified owned windows.
    /// Shaping advances remain unchanged for public cluster measurements.
    pub(crate) spacing: Option<Vec<LayoutUnit>>,
    /// Logical leading space, kept separate from the pen shared by marks.
    pub(crate) leading: Option<Vec<LayoutUnit>>,
}

/// Whether retained-byte accounting counts initialized elements or the
/// backing capacity of each vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ByteBasis {
    Len,
    Capacity,
}

impl GlyphStore {
    // Omit trailing pairs of zero offsets. A later positioned glyph
    // materializes the gap at the same indices as the other columns.
    fn push_offsets(&mut self, inline: LayoutUnit, block: LayoutUnit) {
        if inline != LayoutUnit::ZERO || block != LayoutUnit::ZERO {
            if self.offsets.capacity() == 0 {
                self.offsets.reserve_exact(self.id.capacity());
            }
            self.offsets
                .resize(self.id.len() - 1, [LayoutUnit::ZERO; 2]);
            self.offsets.push([inline, block]);
        }
    }

    pub(crate) fn append_offsets(&mut self, start: usize, offsets: Vec<[LayoutUnit; 2]>) {
        if !offsets.is_empty() {
            self.offsets
                .reserve(start - self.offsets.len() + offsets.len());
            self.offsets.resize(start, [LayoutUnit::ZERO; 2]);
            self.offsets.extend(offsets);
        }
    }

    pub(crate) fn inline_offset(&self, i: usize) -> LayoutUnit {
        self.offsets.get(i).map_or(LayoutUnit::ZERO, |v| v[0])
    }

    pub(crate) fn block_offset(&self, i: usize) -> LayoutUnit {
        self.offsets.get(i).map_or(LayoutUnit::ZERO, |v| v[1])
    }

    // The entire output count is known here. Avoid the minimum growth
    // capacity and a later shrink for each column of a short run.
    fn reserve_glyphs_exact(&mut self, additional: usize) {
        self.id.reserve_exact(additional);
        self.advance.reserve_exact(additional);
        self.pen.reserve_exact(additional);
        self.cluster.reserve_exact(additional);
        self.flags.reserve_exact(additional);
    }

    pub(crate) fn len(&self) -> usize {
        self.id.len()
    }

    /// Heap bytes held by the glyph vectors, excluding the store header.
    /// Every field is destructured so a new field cannot be left uncounted.
    pub(crate) fn retained_bytes(&self, basis: ByteBasis) -> usize {
        fn bytes<T>(vector: &Vec<T>, basis: ByteBasis) -> usize {
            let count = match basis {
                ByteBasis::Len => vector.len(),
                ByteBasis::Capacity => vector.capacity(),
            };
            count.saturating_mul(std::mem::size_of::<T>())
        }
        let Self {
            #[cfg(test)]
                _cache_clone_probe: _,
            id,
            advance,
            pen,
            offsets,
            cluster,
            flags,
            spacing,
            leading,
        } = self;
        [
            bytes(id, basis),
            bytes(advance, basis),
            bytes(pen, basis),
            bytes(offsets, basis),
            bytes(cluster, basis),
            bytes(flags, basis),
            spacing.as_ref().map_or(0, |v| bytes(v, basis)),
            leading.as_ref().map_or(0, |v| bytes(v, basis)),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ShapedRun {
    /// First run index emitted by this shaping input. Preparation identity is
    /// shared across inputs; edge windows must still respect input boundaries.
    pub(crate) shaping_input: u32,
    pub(crate) glyphs: Range<u32>,
    pub(crate) text: Range<u32>,
    pub(crate) item: u32,
    pub(crate) orientation: orientation::RunOrientation,
    pub(crate) font: FontId,
    pub(crate) font_size: f32,
    pub(crate) instance: Arc<RunInstance>,
}

#[cfg(test)]
fn trial_storage_capacity_bytes(store: &GlyphStore, run_capacity: usize) -> usize {
    store.retained_bytes(ByteBasis::Capacity) + run_capacity * std::mem::size_of::<ShapedRun>()
}

/// Prove applicable width-feature coverage through the selected font/script/
/// language/variation instance. A feature must change every visible source
/// character; otherwise keep the complete composition on its ordinary glyphs.
#[cfg(test)]
pub(crate) fn select_combined_widths(
    cx: &mut crate::LayoutContext,
    items: &mut [crate::analysis::itemize::ShapeItem],
    styles: &[crate::style::InlineStyle],
    fonts: &crate::font::FontCollection,
    mode: WritingMode,
    limits: &Limits,
) {
    let mut begin = 0;
    while begin < items.len() {
        let Some(combine) = items[begin].combine else {
            begin += 1;
            continue;
        };
        let mut end = begin + 1;
        while end < items.len() && items[end].combine == Some(combine) {
            end += 1;
        }
        let group = &items[begin..end];
        let mut starts: Vec<_> = group
            .iter()
            .flat_map(|item| item.scalars.iter())
            .filter(|scalar| scalar.grapheme_start)
            .map(|scalar| scalar.offset)
            .collect();
        starts.sort_unstable();
        starts.dedup();
        let tag = match starts.len() {
            2 => *b"hwid",
            3 => *b"twid",
            4 => *b"qwid",
            _ => {
                begin = end;
                continue;
            }
        };
        if group.iter().any(|item| item.font.is_none()) {
            begin = end;
            continue;
        }
        let mut warnings = crate::limits::WarningSink::new(limits.max_warnings);
        let mut sat = Saturation::default();
        let Ok((plain, _plain_runs)) = shape_items(
            cx,
            group,
            styles,
            fonts,
            mode,
            limits,
            &mut warnings,
            &mut sat,
        ) else {
            begin = end;
            continue;
        };
        COMBINED_WIDTH_TRIAL_STORE_BYTES.with(|bytes| {
            bytes.set(
                bytes
                    .get()
                    .saturating_add(trial_storage_capacity_bytes(&plain, _plain_runs.capacity())),
            );
        });
        let narrow_result =
            if combined_width_probe_mode_for_test() == CombinedWidthProbeMode::CloneReference {
                use std::mem::size_of;

                COMBINED_WIDTH_GROUP_CLONE_COUNT.with(|count| count.set(count.get() + 1));
                COMBINED_WIDTH_GROUP_CLONE_SCALARS.with(|count| {
                    count.set(
                        count.get().saturating_add(
                            group.iter().map(|item| item.scalars.len()).sum::<usize>(),
                        ),
                    )
                });
                COMBINED_WIDTH_GROUP_CLONE_BYTES.with(|bytes| {
                    // ShapeContext is inline in ShapeItem and is included in
                    // the group storage; only each scalar Vec needs a separate
                    // cloned buffer.
                    let cloned = std::mem::size_of_val(group)
                        + group
                            .iter()
                            .map(|item| {
                                item.scalars.len() * size_of::<crate::analysis::itemize::Scalar>()
                            })
                            .sum::<usize>();
                    bytes.set(bytes.get().saturating_add(cloned));
                });
                let mut candidate = group.to_vec();
                for item in &mut candidate {
                    item.width_feature = Some(tag);
                }
                shape_items(
                    cx,
                    &candidate,
                    styles,
                    fonts,
                    mode,
                    limits,
                    &mut warnings,
                    &mut sat,
                )
            } else {
                let mut trial_features = FeatureSets::new(group, styles);
                for item in group {
                    trial_features.prepare_width_feature(item, styles, tag);
                }
                shape_inputs(
                    cx,
                    group
                        .iter()
                        .map(|item| input::ShapeInput::whole(item).with_width_feature(Some(tag))),
                    &ShapeEnv {
                        styles,
                        fonts,
                        mode,
                        limits,
                        feature_sets: &trial_features,
                    },
                    &mut warnings,
                    &mut sat,
                    &mut LimitsLedger::new(limits),
                    ShapeOptions::default(),
                )
            };
        let Ok((narrow, _narrow_runs)) = narrow_result else {
            begin = end;
            continue;
        };
        COMBINED_WIDTH_TRIAL_STORE_BYTES.with(|bytes| {
            bytes.set(bytes.get().saturating_add(trial_storage_capacity_bytes(
                &narrow,
                _narrow_runs.capacity(),
            )));
        });
        starts.push(group.last().unwrap().end);
        let covered = starts.windows(2).all(|range| {
            let a = plain.cluster.partition_point(|offset| *offset < range[0])
                ..plain.cluster.partition_point(|offset| *offset < range[1]);
            let b = narrow.cluster.partition_point(|offset| *offset < range[0])
                ..narrow.cluster.partition_point(|offset| *offset < range[1]);
            if a.is_empty() || b.is_empty() {
                return false;
            }
            let visible = plain.advance[a.clone()]
                .iter()
                .any(|advance| advance.raw() != 0);
            !visible || plain.id[a] != narrow.id[b]
        });
        if covered {
            for item in &mut items[begin..end] {
                item.width_feature = Some(tag);
            }
        }
        begin = end;
    }
}

/// Select TCY widths using reversible reservations, then retain the selected
/// producer output and commit its original owner charges without shaping again.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_items_with_combined_width_reuse(
    cx: &mut crate::LayoutContext,
    items: &mut [crate::analysis::itemize::ShapeItem],
    styles: &[crate::style::InlineStyle],
    fonts: &crate::font::FontCollection,
    mode: WritingMode,
    limits: &Limits,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
    ledger: &mut LimitsLedger,
    feature_sets: &mut FeatureSets,
) -> Result<(GlyphStore, Vec<ShapedRun>), LimitExceeded> {
    let mut glyphs = GlyphStore::default();
    let mut runs = Vec::new();
    let mut cursor = 0;
    // Shape `items[range]` through the ordinary path and append the output.
    macro_rules! shape_whole {
        ($range:expr) => {{
            let mut instances = std::mem::take(&mut cx.window_instances);
            let result = shape_inputs(
                cx,
                items[$range].iter().map(input::ShapeInput::whole),
                &ShapeEnv {
                    styles,
                    fonts,
                    mode,
                    limits,
                    feature_sets,
                },
                warnings,
                sat,
                ledger,
                ShapeOptions {
                    window_instances: Some(&mut instances),
                    ..Default::default()
                },
            );
            cx.window_instances = instances;
            let (group_glyphs, group_runs) = result?;
            append_shape_output(&mut glyphs, &mut runs, group_glyphs, group_runs);
        }};
    }

    while cursor < items.len() {
        let Some((start, end, tag, starts)) = next_combined_width_group(items, cursor) else {
            shape_whole!(cursor..);
            break;
        };
        if start > cursor {
            shape_whole!(cursor..start);
        }
        let selection = try_shape_combined_width_group(
            cx,
            &items[start..end],
            &starts,
            tag,
            styles,
            fonts,
            mode,
            limits,
            feature_sets,
            ledger,
        );
        if let Ok(selection) = &selection {
            if selection.use_width_feature {
                for item in &mut items[start..end] {
                    item.width_feature = Some(tag);
                    feature_sets.retain_width_feature(item, tag);
                }
            } else {
                for item in &items[start..end] {
                    feature_sets.discard_unselected_width_feature(item, tag);
                }
            }
        }
        // A scoped run cap can change the actual window boundaries. Replay
        // shaping only for that different input, never to reconstruct an error.
        let windows_match = items[start..end].iter().all(|item| {
            item.scalars.first().is_none_or(|first| {
                let bytes = item.scalars.iter().fold(0u64, |sum, scalar| {
                    sum.saturating_add(scalar.c.len_utf8() as u64)
                });
                let global = limits.max_shaping_run_bytes.unwrap_or(u64::MAX);
                let scoped = ledger.shaping_run_bytes(first.item as usize, global);
                scoped == global || bytes <= scoped
            })
        });
        if windows_match {
            let selection = selection?;
            ledger.commit(selection.reservations)?;
            warnings.append(selection.warnings);
            sat.saturated += selection.saturation.saturated;
            sat.non_finite += selection.saturation.non_finite;
            append_shape_output(&mut glyphs, &mut runs, selection.glyphs, selection.runs);
        } else {
            shape_whole!(start..end);
        }
        cursor = end;
    }
    Ok((glyphs, runs))
}

struct CombinedWidthSelection {
    glyphs: GlyphStore,
    runs: Vec<ShapedRun>,
    warnings: crate::limits::WarningSink,
    saturation: Saturation,
    use_width_feature: bool,
    reservations: Reservations,
}

fn next_combined_width_group(
    items: &[crate::analysis::itemize::ShapeItem],
    mut cursor: usize,
) -> Option<(usize, usize, [u8; 4], Vec<u32>)> {
    while cursor < items.len() {
        let Some(combine) = items[cursor].combine else {
            cursor += 1;
            continue;
        };
        let mut end = cursor + 1;
        while end < items.len() && items[end].combine == Some(combine) {
            end += 1;
        }
        let group = &items[cursor..end];
        if group.iter().any(|item| item.font.is_none()) {
            cursor = end;
            continue;
        }
        let mut starts: Vec<_> = group
            .iter()
            .flat_map(|item| item.scalars.iter())
            .filter(|scalar| scalar.grapheme_start)
            .map(|scalar| scalar.offset)
            .collect();
        starts.sort_unstable();
        starts.dedup();
        let tag = match starts.len() {
            2 => *b"hwid",
            3 => *b"twid",
            4 => *b"qwid",
            _ => {
                cursor = end;
                continue;
            }
        };
        return Some((cursor, end, tag, starts));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn try_shape_combined_width_group(
    cx: &mut crate::LayoutContext,
    group: &[crate::analysis::itemize::ShapeItem],
    starts: &[u32],
    tag: [u8; 4],
    styles: &[crate::style::InlineStyle],
    fonts: &crate::font::FontCollection,
    mode: WritingMode,
    limits: &Limits,
    feature_sets: &mut FeatureSets,
    ledger: &mut LimitsLedger,
) -> Result<CombinedWidthSelection, LimitExceeded> {
    for item in group {
        feature_sets.prepare_width_feature(item, styles, tag);
    }

    let mut plain_warnings = crate::limits::WarningSink::new(limits.max_warnings);
    let mut plain_saturation = Saturation::default();
    let plain_checkpoint = ledger.checkpoint();
    let plain_result = shape_inputs(
        cx,
        group
            .iter()
            .map(|item| input::ShapeInput::whole(item).with_width_feature(None)),
        &ShapeEnv {
            styles,
            fonts,
            mode,
            limits,
            feature_sets,
        },
        &mut plain_warnings,
        &mut plain_saturation,
        ledger,
        ShapeOptions {
            trial: true,
            ..Default::default()
        },
    );
    let plain_reservations = ledger.rollback(plain_checkpoint);
    let (plain, plain_runs) = match plain_result {
        Ok(output) => output,
        Err(error) => {
            for item in group {
                feature_sets.discard_unselected_width_feature(item, tag);
            }
            return Err(error);
        }
    };
    #[cfg(test)]
    COMBINED_WIDTH_TRIAL_STORE_BYTES.with(|bytes| {
        bytes.set(
            bytes
                .get()
                .saturating_add(trial_storage_capacity_bytes(&plain, plain_runs.capacity())),
        );
    });

    let mut narrow_warnings = crate::limits::WarningSink::new(limits.max_warnings);
    let mut narrow_saturation = Saturation::default();
    let narrow_checkpoint = ledger.checkpoint();
    let narrow_result = shape_inputs(
        cx,
        group
            .iter()
            .map(|item| input::ShapeInput::whole(item).with_width_feature(Some(tag))),
        &ShapeEnv {
            styles,
            fonts,
            mode,
            limits,
            feature_sets,
        },
        &mut narrow_warnings,
        &mut narrow_saturation,
        ledger,
        ShapeOptions {
            trial: true,
            ..Default::default()
        },
    );
    let narrow_reservations = ledger.rollback(narrow_checkpoint);

    let Some((narrow, narrow_runs)) = narrow_result.ok() else {
        for item in group {
            feature_sets.discard_unselected_width_feature(item, tag);
        }
        return Ok(CombinedWidthSelection {
            glyphs: plain,
            runs: plain_runs,
            warnings: plain_warnings,
            saturation: plain_saturation,
            use_width_feature: false,
            reservations: plain_reservations,
        });
    };
    #[cfg(test)]
    COMBINED_WIDTH_TRIAL_STORE_BYTES.with(|bytes| {
        bytes.set(bytes.get().saturating_add(trial_storage_capacity_bytes(
            &narrow,
            narrow_runs.capacity(),
        )));
    });

    let group_end = group.last().expect("nonempty combined group").end;
    let covered = starts.iter().enumerate().all(|(index, start)| {
        let end = starts.get(index + 1).copied().unwrap_or(group_end);
        let plain_range = plain.cluster.partition_point(|offset| *offset < *start)
            ..plain.cluster.partition_point(|offset| *offset < end);
        let narrow_range = narrow.cluster.partition_point(|offset| *offset < *start)
            ..narrow.cluster.partition_point(|offset| *offset < end);
        if plain_range.is_empty() || narrow_range.is_empty() {
            return false;
        }
        let visible = plain.advance[plain_range.clone()]
            .iter()
            .any(|advance| advance.raw() != 0);
        !visible || plain.id[plain_range] != narrow.id[narrow_range]
    });

    if covered {
        Ok(CombinedWidthSelection {
            glyphs: narrow,
            runs: narrow_runs,
            warnings: narrow_warnings,
            saturation: narrow_saturation,
            use_width_feature: true,
            reservations: narrow_reservations,
        })
    } else {
        for item in group {
            feature_sets.discard_unselected_width_feature(item, tag);
        }
        Ok(CombinedWidthSelection {
            glyphs: plain,
            runs: plain_runs,
            warnings: plain_warnings,
            saturation: plain_saturation,
            use_width_feature: false,
            reservations: plain_reservations,
        })
    }
}

fn append_shape_output(
    target: &mut GlyphStore,
    target_runs: &mut Vec<ShapedRun>,
    mut source: GlyphStore,
    mut source_runs: Vec<ShapedRun>,
) {
    if target.len() == 0
        && target_runs.is_empty()
        && target.spacing.is_none()
        && target.leading.is_none()
    {
        *target = source;
        *target_runs = source_runs;
        return;
    }
    let old_len = target.len();
    let added_len = source.len();
    let glyph_offset = old_len as u32;
    let input_offset = target_runs.len() as u32;
    for run in &mut source_runs {
        run.shaping_input += input_offset;
        run.glyphs.start += glyph_offset;
        run.glyphs.end += glyph_offset;
    }
    target.id.append(&mut source.id);
    target.advance.append(&mut source.advance);
    target.pen.append(&mut source.pen);
    target.append_offsets(old_len, source.offsets);
    target.cluster.append(&mut source.cluster);
    target.flags.append(&mut source.flags);
    append_optional_layout_values(&mut target.spacing, source.spacing, old_len, added_len);
    append_optional_layout_values(&mut target.leading, source.leading, old_len, added_len);
    target_runs.append(&mut source_runs);
}

fn append_optional_layout_values(
    target: &mut Option<Vec<LayoutUnit>>,
    source: Option<Vec<LayoutUnit>>,
    old_len: usize,
    added_len: usize,
) {
    match (target, source) {
        (Some(target), Some(mut source)) => target.append(&mut source),
        (Some(target), None) => target.resize(old_len + added_len, LayoutUnit::ZERO),
        (target @ None, Some(mut source)) => {
            let mut combined = Vec::with_capacity(old_len + added_len);
            combined.resize(old_len, LayoutUnit::ZERO);
            combined.append(&mut source);
            *target = Some(combined);
        }
        (None, None) => {}
    }
}

/// Shapes one compatible style/font/script segment, then assigns each cluster
/// to the item supplying its first scalar. Node boundaries do not lose GSUB.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_items(
    cx: &mut crate::LayoutContext,
    items: &[crate::analysis::itemize::ShapeItem],
    styles: &[crate::style::InlineStyle],
    fonts: &crate::font::FontCollection,
    mode: WritingMode,
    limits: &Limits,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
) -> Result<(GlyphStore, Vec<ShapedRun>), LimitExceeded> {
    shape_items_env(
        cx,
        items,
        &crate::shape::ShapeEnv {
            styles,
            fonts,
            mode,
            limits,
            feature_sets: &FeatureSets::new(items, styles),
        },
        warnings,
        sat,
        &mut LimitsLedger::new(limits),
    )
}

/// Immutable inputs shared by paragraph and line-edge shaping.
pub(crate) struct ShapeEnv<'a> {
    pub(crate) styles: &'a [crate::style::InlineStyle],
    pub(crate) fonts: &'a crate::font::FontCollection,
    pub(crate) mode: WritingMode,
    pub(crate) limits: &'a Limits,
    pub(crate) feature_sets: &'a FeatureSets,
}

pub(crate) fn shape_items_env(
    cx: &mut crate::LayoutContext,
    items: &[crate::analysis::itemize::ShapeItem],
    env: &ShapeEnv<'_>,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
    ledger: &mut LimitsLedger,
) -> Result<(GlyphStore, Vec<ShapedRun>), LimitExceeded> {
    shape_inputs(
        cx,
        items.iter().map(input::ShapeInput::whole),
        env,
        warnings,
        sat,
        ledger,
        ShapeOptions::default(),
    )
}

/// Shape a truncation marker with the paragraph's usual GSUB preflight.
/// The marker's small output limit applies only to actual glyphs, before
/// copying them from the shaper into the glyph store.
pub(crate) fn shape_marker(
    cx: &mut crate::LayoutContext,
    item: &crate::analysis::itemize::ShapeItem,
    env: &ShapeEnv<'_>,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
) -> Result<(GlyphStore, Vec<ShapedRun>), LimitExceeded> {
    shape_inputs(
        cx,
        std::slice::from_ref(item)
            .iter()
            .map(input::ShapeInput::whole),
        env,
        warnings,
        sat,
        &mut LimitsLedger::new(env.limits),
        ShapeOptions {
            output_limit: Some(16),
            ..Default::default()
        },
    )
}

/// Mutable accounting and reuse state for one shaping call.
#[derive(Default)]
struct ShapeOptions<'a> {
    trial: bool,
    output_limit: Option<u64>,
    window_instances: Option<&'a mut WindowInstances>,
}

fn prepare_run(
    fonts: &crate::font::FontCollection,
    data: &peniko::FontData,
    found: &crate::font::FontMatch,
    style: &crate::style::InlineStyle,
    script: [u8; 4],
    features: &Arc<[harfrust::Feature]>,
) -> (
    instance_cache::Resolved,
    Option<instance::ResolutionWarning>,
    bool,
) {
    let (shaper, mut instance, size, warning, inline_coords) =
        instance::resolve_with_warning(data.data.as_ref(), data.index, found, style, script);
    let (metrics, vertical_metrics) =
        fonts.metrics_from_data(found.id, data, size, &instance.coords);
    let instance_mut = Arc::get_mut(&mut instance).expect("new instance");
    instance_mut.metrics = metrics;
    instance_mut.vertical_metrics = vertical_metrics;
    instance_mut.features = features.clone();
    ((shaper, instance, size), warning, inline_coords)
}

fn shape_buffer(
    plans: &mut cache::PlanCache,
    font: FontId,
    shaper: &harfrust::ShaperFont<'_, '_>,
    buffer: &mut harfrust::Buffer,
    features: &[harfrust::Feature],
    scalars: usize,
) -> Result<(), LimitExceeded> {
    let plan = plans.get(font, shaper, buffer, features);
    harfrust::shape(
        shaper,
        buffer,
        harfrust::ShapeOptions::default()
            .features(features)
            .plan(Some(&plan)),
    )
    .expect("matching shaping plan and buffer properties");
    if !buffer.allocation_successful() {
        let ceiling = expansion_ceiling(scalars);
        return Err(LimitExceeded {
            kind: crate::limits::LimitKind::ShapedGlyphs,
            limit: ceiling,
            actual: ceiling.saturating_add(1),
        });
    }
    #[cfg(test)]
    HARFRUST_SHAPE_CALLS.with(|calls| calls.set(calls.get() + 1));
    Ok(())
}

fn recycle_buffer(cx: &mut crate::LayoutContext, mut buffer: harfrust::Buffer, scalars: usize) {
    cx.scratch_bytes = cx.scratch_bytes.max(
        scalars
            .max(buffer.len())
            .max(4)
            .next_power_of_two()
            .saturating_mul(128),
    );
    buffer.clear();
    cx.scratch = Some(buffer);
}

fn shape_inputs<'a>(
    cx: &mut crate::LayoutContext,
    items: impl IntoIterator<Item = input::ShapeInput<'a>>,
    env: &ShapeEnv<'_>,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
    ledger: &mut LimitsLedger,
    options: ShapeOptions<'_>,
) -> Result<(GlyphStore, Vec<ShapedRun>), LimitExceeded> {
    let ShapeEnv {
        styles,
        fonts,
        mode,
        limits,
        feature_sets,
    } = *env;
    let ShapeOptions {
        trial,
        output_limit,
        mut window_instances,
    } = options;
    cx.bound_shaping_scratch(limits);
    let mut store = GlyphStore::default();
    // Typically each input emits one run. Cap the initial estimate so a
    // large paragraph cannot preallocate all runs before glyph admission.
    let items = items.into_iter();
    let single_input = items.size_hint().1 == Some(1);
    let initial_runs = items.size_hint().0.clamp(1, 64);
    let mut runs: Vec<ShapedRun> = Vec::new();
    let mut instance_cache = instance_cache::InstanceCache::default();
    for input in items {
        if runs.capacity() == 0 {
            runs.reserve_exact(initial_runs);
        }
        let shaping_input = runs.len() as u32;
        let original = input.original;
        let style = &styles[original.style as usize];
        let features = feature_sets.get(original, input.width_feature);
        let mut expansion = crate::font::Expansion::None;
        let font_data = original.font.as_ref().map(|found| {
            let (face, expands) = fonts
                .shaping_face(found.id)
                .expect("matched face remains retained");
            expansion = expands;
            face
        });
        let resolved = original
            .font
            .as_ref()
            .zip(font_data.as_ref())
            .map(|(found, data)| {
                let prepare = || prepare_run(fonts, data, found, style, original.script, &features);
                match window_instances.as_deref_mut() {
                    Some(cache) => {
                        cache.resolve(found, style, original.script, &features, warnings, prepare)
                    }
                    None => instance_cache.resolve(
                        instance_cache::Key {
                            found,
                            style: style.instance_inputs(),
                            script: original.script,
                        },
                        &features,
                        warnings,
                        prepare,
                    ),
                }
            });
        let missing_instance = if resolved.is_none() {
            let metrics = fonts.metrics(fonts.primary_font(), style.font_size);
            Some(Arc::new(RunInstance {
                script: original.script,
                language: style.lang.clone(),
                features,
                metrics: Some(metrics),
                vertical_metrics: Some(crate::font::FontCollection::central(metrics)),
                ..Default::default()
            }))
        } else {
            None
        };
        // Face, shaper, vertical-origin source and language do not change
        // between budget windows of one input; prepare them once per input.
        let shared = original.font.as_ref().map(|found| {
            fonts
                .shaper_data(found.id)
                .expect("registered shaping data")
        });
        let font = shared
            .as_ref()
            .zip(resolved.as_deref())
            .map(|(shared, (instance, _, _))| {
                shared
                    .instance_builder()
                    .normalized_coords(instance.coords().iter().copied())
                    .build()
            });
        let shaper = font.as_ref().map(harfrust::ShaperFont::new);
        let cff_without_vorg = font_data
            .as_ref()
            .filter(|_| original.orientation == orientation::RunOrientation::Upright)
            .and_then(|data| skrifa::FontRef::from_index(data.data.as_ref(), data.index).ok())
            .filter(|font| {
                font.vorg().is_err()
                    && (font.cff().is_ok() || font.cff2().is_ok())
                    && font.vmtx().is_ok()
            });
        // Origin deltas depend on this input's face and variation coordinates,
        // so the cache never outlives the input.
        let mut cff_origin_deltas = crate::hashing::FastMap::default();
        let language: Option<harfrust::Language> = style.lang.as_ref().and_then(|l| l.parse().ok());
        // Authored bidi controls start no paragraph grapheme but are always
        // their own shaping cluster (itemize/graphemes.rs), so a budget window
        // may also end right before one.
        let ascii = matches!(expansion, crate::font::Expansion::Terminal(_))
            && input.scalars.iter().all(|s| s.c.is_ascii());
        let mut cursor = 0;
        while cursor < input.scalars.len() {
            let start = cursor;
            let budget = limits.max_shaping_run_bytes.unwrap_or(u64::MAX);
            let budget = if trial {
                budget
            } else {
                ledger.shaping_run_bytes(input.scalars[start].item as usize, budget)
            };
            let scalar_cap = if !matches!(expansion, crate::font::Expansion::None) {
                let (remaining, used) = ledger.remaining_glyphs(input.scalars[start].item as usize);
                expansion_window(expansion, ascii, remaining).map_err(|mut error| {
                    error.actual = error.actual.saturating_add(used);
                    error.limit = error.limit.saturating_add(used);
                    error
                })?
            } else {
                usize::MAX
            };
            let mut bytes = 0;
            let mut boundary = start;
            while cursor < input.scalars.len() {
                let scalar = &input.scalars[cursor];
                if (scalar.grapheme_start || crate::unicode::bidi_control(scalar.c))
                    && cursor > start
                {
                    boundary = cursor;
                }
                let next = input.scalars[cursor].c.len_utf8() as u64;
                if (bytes + next > budget || cursor - start >= scalar_cap) && cursor > start {
                    if boundary > start {
                        cursor = boundary;
                    } else {
                        warnings.push(crate::limits::WarningKind::Unsupported,"giant grapheme exceeds shaping run budget; splitting at scalar boundary");
                    }
                    break;
                }
                bytes += next;
                cursor += 1;
                if next > budget {
                    warnings.push(
                        crate::limits::WarningKind::Unsupported,
                        "scalar exceeds shaping run budget; forcing grapheme progress",
                    );
                    break;
                }
            }
            let last = &input.scalars[cursor - 1];
            let scalars = &input.scalars[start..cursor];
            let window_end = last.end;
            let window_run_start = runs.len();
            let Some(found) = &original.font else {
                warnings.push(
                    crate::limits::WarningKind::Unsupported,
                    "missing font; using .notdef glyphs",
                );
                let run_instance = missing_instance.as_ref().expect("missing font instance");
                for scalar in scalars {
                    Limits::check(
                        output_limit,
                        crate::limits::LimitKind::ShapedGlyphs,
                        store.len() as u64 + 1,
                    )?;
                    ledger.shaped_glyphs(
                        scalar.item as usize,
                        1,
                        trial.then_some(store.len() as u64 + 1),
                    )?;
                    let glyph = store.len();
                    push_notdef_glyph(&mut store, scalar.c, scalar.offset, style.font_size, sat)?;
                    // Extend the window's previous run while it is contiguous
                    // and its pen stays under the limit; otherwise start a run.
                    if runs.len() > window_run_start
                        && let Some(previous) = runs.last_mut()
                        && previous.item == scalar.item
                        && previous.text.end == scalar.offset
                        && i64::from(store.pen[glyph - 1].raw())
                            + i64::from(store.advance[glyph - 1].raw())
                            + i64::from(store.advance[glyph].raw())
                            <= i64::from(RUN_PEN_LIMIT)
                    {
                        store.pen[glyph] = store.pen[glyph - 1] + store.advance[glyph - 1];
                        previous.glyphs.end = glyph as u32 + 1;
                        previous.text.end = scalar.end;
                    } else {
                        runs.push(ShapedRun {
                            shaping_input,
                            glyphs: glyph as u32..glyph as u32 + 1,
                            text: scalar.offset..scalar.end,
                            item: scalar.item,
                            orientation: original.orientation,
                            font: fonts.primary_font(),
                            font_size: style.font_size,
                            instance: Arc::clone(run_instance),
                        });
                    }
                }
                continue;
            };
            let (instance, run_instance, font_size) =
                resolved.as_deref().expect("matched instance");
            let font_size = *font_size;
            let shaper = shaper.as_ref().expect("matched shaper");
            let mut buffer = cx.scratch.take().unwrap_or_default();
            buffer.clear();
            // The whole window is known before the first push. Grow the two
            // HarfRust arrays together once and reuse them across windows.
            buffer.reserve(scalars.len());
            for scalar in scalars {
                buffer.push(scalar.c as u32, scalar.offset);
            }
            // Inner window edges take up to five neighbouring scalars inline;
            // only the input's outer edges use the item context.
            let pre = (start > 0).then(|| {
                input::Context::from_chars(
                    input.scalars[start.saturating_sub(5)..start]
                        .iter()
                        .map(|s| s.c),
                )
            });
            let post = (cursor < input.scalars.len())
                .then(|| input::Context::from_chars(input.scalars[cursor..].iter().map(|s| s.c)));
            buffer.set_pre_context(pre.as_ref().unwrap_or(&input.before).as_str());
            buffer.set_post_context(post.as_ref().unwrap_or(&input.after).as_str());
            let upright = original.orientation == orientation::RunOrientation::Upright;
            buffer.set_direction(if upright {
                harfrust::Direction::TopToBottom
            } else if original.level % 2 == 1 {
                harfrust::Direction::RightToLeft
            } else {
                harfrust::Direction::LeftToRight
            });
            buffer.set_script(Some(
                harfrust::Script::from_iso15924_tag(harfrust::Tag::new(&original.script))
                    .unwrap_or(harfrust::Script::UNKNOWN),
            ));
            if let Some(language) = &language {
                buffer.set_language(Some(language.clone()));
            }
            // Keep controls in the shaping input for joining/substitutions, but
            // remove their residual glyphs: even a zero-width space can have ink.
            let mut flags = harfrust::BufferFlags::PRODUCE_UNSAFE_TO_CONCAT
                | harfrust::BufferFlags::REMOVE_DEFAULT_IGNORABLES;
            if !scalars[0].grapheme_start {
                flags |= harfrust::BufferFlags::DO_NOT_INSERT_DOTTED_CIRCLE;
            }
            buffer.set_flags(flags);
            let features = &run_instance.features;
            shape_buffer(
                &mut cx.plans,
                found.id,
                shaper,
                &mut buffer,
                features,
                scalars.len(),
            )?;
            let mut shaped = buffer;
            Limits::check(
                output_limit,
                crate::limits::LimitKind::ShapedGlyphs,
                store.len() as u64 + shaped.len() as u64,
            )?;
            ledger.shaped_glyphs(
                scalars[0].item as usize,
                shaped.len() as u64,
                trial.then_some(store.len() as u64 + shaped.len() as u64),
            )?;
            // A later window could double a tightly reserved column for one glyph.
            // Keep geometric growth unless this window covers the entire input stream.
            if single_input && start == 0 && cursor == input.scalars.len() {
                store.reserve_glyphs_exact(shaped.len());
            }
            let scale = font_size / shaper.units_per_em() as f32;
            // Sort clusters into logical order while preserving the shaper's
            // intra-cluster order. Public output positions handle RTL groups.
            // Harfrust may merge a removed leading control into the next
            // glyph's cluster. Keep its source owner separate from the ink.
            let leading_end = scalars
                .iter()
                .find(|scalar| !crate::unicode::default_ignorable(scalar.c))
                .filter(|scalar| scalar.grapheme_start)
                .map_or(scalars[0].offset, |scalar| scalar.offset);
            let order = glyph_order(&mut shaped, leading_end);
            let window = window::GlyphWindow {
                shaping_input,
                shaped: &shaped,
                shaper,
                original,
                scalars,
                font: found.id,
                instance,
                run_instance,
                font_size,
                scale,
                mode,
                upright,
                leading_end,
                window_end,
                window_run_start,
                cff_without_vorg: cff_without_vorg.as_ref(),
                cff_origin_deltas: &mut cff_origin_deltas,
            };
            // Specialize the traversal once, including bounds checks, instead
            // of testing an optional permutation at every glyph lookup.
            if let Some(indices) = order.as_deref() {
                window.append(|at| indices[at], &mut store, &mut runs, warnings, sat);
            } else {
                window.append(|at| at, &mut store, &mut runs, warnings, sat);
            }
            recycle_buffer(cx, shaped, scalars.len());
            cx.bound_shaping_scratch(limits);
        }
    }
    Ok((store, runs))
}

/// Traverse monotone windows directly, returning indices only for mixed order.
fn glyph_order(shaped: &mut harfrust::Buffer, leading_end: u32) -> Option<Vec<usize>> {
    let infos = shaped.glyph_infos();
    let mut ascending = true;
    let mut descending = true;
    for pair in infos.windows(2) {
        let left = pair[0].cluster.max(leading_end);
        let right = pair[1].cluster.max(leading_end);
        ascending &= left <= right;
        descending &= left >= right;
    }
    if ascending {
        return None;
    }
    if descending {
        if infos
            .windows(2)
            .all(|pair| pair[0].cluster > pair[1].cluster.max(leading_end))
        {
            shaped.reverse();
            return None;
        }
        // Leading-control correction can merge the final groups. Give
        // Harfrust the same cluster boundaries used by GlyphWindow so it
        // keeps glyphs within each corrected cluster in their original order.
        for info in shaped.glyph_infos_mut().iter_mut().rev() {
            if info.cluster > leading_end {
                break;
            }
            info.cluster = leading_end;
        }
        shaped.reverse_clusters();
        return None;
    }
    let mut order: Vec<_> = (0..infos.len()).collect();
    #[cfg(test)]
    GLYPH_ORDER_ALLOCATIONS.with(|count| count.set(count.get() + 1));
    #[cfg(test)]
    GLYPH_ORDER_STABLE_SORTS.with(|count| count.set(count.get() + 1));
    order.sort_by_key(|&index| infos[index].cluster.max(leading_end));
    Some(order)
}

pub(crate) fn is_mark(c: char) -> bool {
    use icu_properties::{CodePointMapData, props::GeneralCategory};
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(c),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// Pushes one `.notdef` glyph for a scalar without a matching face, at pen
/// zero: one em of advance, or zero for marks (shifted back half an em) and
/// default ignorables. The caller places it in a run.
fn push_notdef_glyph(
    store: &mut GlyphStore,
    c: char,
    cluster: u32,
    font_size: f32,
    sat: &mut Saturation,
) -> Result<(), LimitExceeded> {
    // Converted per glyph so saturation counts stay per scalar.
    let em = LayoutUnit::from_f32_round(font_size, sat);
    let mark = is_mark(c);
    let advance = if mark || crate::unicode::default_ignorable(c) {
        LayoutUnit::ZERO
    } else {
        em
    };
    store.flags.push(0);
    store.id.push(0);
    store.advance.push(advance);
    store.pen.push(LayoutUnit::ZERO);
    store.push_offsets(
        if mark {
            LayoutUnit::ZERO - em.div_i32(2)
        } else {
            LayoutUnit::ZERO
        },
        LayoutUnit::ZERO,
    );
    store.cluster.push(cluster);
    Ok(())
}

pub(crate) fn shape_line_edge(
    data: &crate::paragraph::ParagraphData,
    unit: &crate::analysis::units::Unit,
    cx: &mut crate::LayoutContext,
    sat: &mut Saturation,
) -> Option<GlyphStore> {
    let mut warnings = crate::limits::WarningSink::new(data.limits.max_warnings);
    let result = shape_window(data, unit, cx, &mut warnings, sat).map(|(store, _)| store);
    for warning in warnings.take() {
        cx.warnings.push(warning.kind, warning.message);
    }
    result
}

/// Shape only real scalars from the original itemization. Transparent controls
/// and anchors remain in source offsets, but are never submitted as glyphs.
pub(crate) fn shape_window(
    data: &crate::paragraph::ParagraphData,
    unit: &crate::analysis::units::Unit,
    cx: &mut crate::LayoutContext,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
) -> Option<(GlyphStore, Vec<ShapedRun>)> {
    shape_window_budget(data, unit, data.limits.max_shaped_glyphs, cx, warnings, sat)
}

pub(crate) fn shape_window_budget(
    data: &crate::paragraph::ParagraphData,
    unit: &crate::analysis::units::Unit,
    glyph_budget: Option<u64>,
    cx: &mut crate::LayoutContext,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
) -> Option<(GlyphStore, Vec<ShapedRun>)> {
    shape_window_edit(data, unit, glyph_budget, None, cx, warnings, sat)
}

pub(crate) struct Replacement {
    pub(crate) text: Range<u32>,
    pub(crate) c: char,
    pub(crate) font: Option<std::sync::Arc<crate::font::FontMatch>>,
}

fn edited_shape_items(
    originals: &[crate::analysis::itemize::ShapeItem],
    text: &std::ops::Range<u32>,
    replacement: Option<&Replacement>,
) -> Vec<crate::analysis::itemize::ShapeItem> {
    use crate::analysis::itemize::{ShapeContext, ShapeItem};

    let replacement = replacement.filter(|r| text.start <= r.text.start && r.text.end <= text.end);
    let mut items: Vec<ShapeItem> = Vec::new();
    for original in originals
        .iter()
        .take_while(|item| item.scalars.first().is_some_and(|s| s.offset < text.end))
    {
        let begin = original.scalars.partition_point(|s| s.offset < text.start);
        let end = original.scalars.partition_point(|s| s.offset < text.end);
        if begin == end {
            continue;
        }
        // Font substitution can split an original item; newly identical
        // adjacent segments join before shaping so GPOS sees the hyphen.
        let mut at = begin;
        while at < end {
            let edited = replacement.filter(|r| original.scalars[at].offset == r.text.start);
            let font = edited.map_or_else(|| original.font.clone(), |r| r.font.clone());
            let mut finish = at + 1;
            if edited.is_none() {
                while finish < end
                    && replacement.is_none_or(|r| original.scalars[finish].offset != r.text.start)
                {
                    finish += 1;
                }
            }
            let mut reversed = ['\0'; 5];
            let mut count = 0;
            for c in original
                .before
                .as_str()
                .chars()
                .chain(original.scalars[..at].iter().map(|s| s.c))
                .rev()
                .take(5)
            {
                reversed[count] = c;
                count += 1;
            }
            let mut scalars = original.scalars[at..finish].to_vec();
            if let Some(r) = edited {
                scalars[0].c = r.c;
                scalars[0].end = r.text.end;
            }
            let part = ShapeItem {
                segment: original.segment,
                end: edited.map_or_else(|| scalars.last().unwrap().end, |r| r.text.end),
                scalars,
                style: original.style,
                level: original.level,
                script: original.script,
                font,
                orientation: original.orientation,
                combine: original.combine,
                width_feature: original.width_feature,
                before: ShapeContext::from_chars(reversed[..count].iter().rev().copied()),
                after: ShapeContext::from_chars(
                    original.scalars[finish..]
                        .iter()
                        .map(|s| s.c)
                        .chain(original.after.as_str().chars()),
                ),
            };
            if let Some(previous) = items.last_mut()
                && input::compatible(previous, &part)
            {
                previous.scalars.extend(part.scalars);
                previous.end = part.end;
                previous.after = part.after;
            } else {
                items.push(part);
            }
            at = finish;
        }
    }
    items
}

/// Return the target owner only for equivalent single-input windows in
/// the same paragraph. Clipping includes surrounding shaping context.
/// The absolute cluster offsets and the single source owner may differ.
pub(crate) fn matching_window(
    data: &crate::paragraph::ParagraphData,
    a: std::ops::Range<u32>,
    b: std::ops::Range<u32>,
) -> Option<u32> {
    let input = |r: std::ops::Range<u32>| {
        let index = data.shape_items.partition_point(|item| item.end <= r.start);
        let item = data.shape_items.get(index)?;
        if data
            .shape_items
            .get(index + 1)
            .and_then(|it| it.scalars.first())
            .is_some_and(|s| s.offset < r.end)
        {
            return None;
        }
        if item.end < r.end || item.combine.is_some() || item.level != 0 {
            return None;
        }
        input::clipped_items(std::slice::from_ref(item), r).next()
    };
    let left = input(a.clone())?;
    let right = input(b.clone())?;
    let (x, y) = (left.original, right.original);
    if x.style != y.style
        || x.script != y.script
        || x.orientation != y.orientation
        || x.width_feature != y.width_feature
        || !Arc::ptr_eq(x.font.as_ref()?, y.font.as_ref()?)
        || left.before.as_str() != right.before.as_str()
        || left.after.as_str() != right.after.as_str()
        || left.scalars.len() != right.scalars.len()
    {
        return None;
    }
    let owner = left.scalars.first()?.item;
    let target = right.scalars.first()?.item;
    for (l, r) in left.scalars.iter().zip(right.scalars) {
        if l.item != owner
            || r.item != target
            || l.c != r.c
            || l.grapheme_start != r.grapheme_start
            || l.offset - a.start != r.offset - b.start
            || l.end - a.start != r.end - b.start
        {
            return None;
        }
    }
    Some(target)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_window_edit(
    data: &crate::paragraph::ParagraphData,
    unit: &crate::analysis::units::Unit,
    glyph_budget: Option<u64>,
    replacement: Option<&Replacement>,
    cx: &mut crate::LayoutContext,
    warnings: &mut crate::limits::WarningSink,
    sat: &mut Saturation,
) -> Option<(GlyphStore, Vec<ShapedRun>)> {
    // A replacement outside the window does not apply to it.
    let replacement =
        replacement.filter(|r| unit.text.start <= r.text.start && r.text.end <= unit.text.end);
    let synthetic_extra = replacement.map_or(0, |r| {
        (r.c.len_utf8() as u64).saturating_sub(u64::from(r.text.end - r.text.start))
    });
    if data
        .limits
        .max_reshape_window_bytes
        .is_some_and(|max| u64::from(unit.text.end - unit.text.start) + synthetic_extra > max)
    {
        warnings.push(
            crate::limits::WarningKind::Unsupported,
            "line edge reshape window exceeded; keeping shared glyphs",
        );
        return None;
    }
    let index = data
        .shape_items
        .partition_point(|item| item.end <= unit.text.start);
    let mut limits = Limits::clone(&data.limits);
    limits.max_shaped_glyphs = glyph_budget;
    let mut ledger = LimitsLedger::new(&limits);
    let result =
        if replacement.is_none() && input::can_borrow(&data.shape_items[index..], &unit.text) {
            let mut instances = std::mem::take(&mut cx.window_instances);
            let result = shape_inputs(
                cx,
                input::clipped_items(&data.shape_items[index..], unit.text.clone()),
                &ShapeEnv {
                    styles: &data.styles,
                    fonts: &data.fonts,
                    mode: data.style.writing_mode,
                    limits: &limits,
                    feature_sets: &data.shape_features,
                },
                warnings,
                sat,
                &mut ledger,
                ShapeOptions {
                    window_instances: Some(&mut instances),
                    ..Default::default()
                },
            );
            cx.window_instances = instances;
            result
        } else {
            let items = edited_shape_items(&data.shape_items[index..], &unit.text, replacement);
            shape_items_env(
                cx,
                &items,
                &crate::shape::ShapeEnv {
                    styles: &data.styles,
                    fonts: &data.fonts,
                    mode: data.style.writing_mode,
                    limits: &limits,
                    feature_sets: &data.shape_features,
                },
                warnings,
                sat,
                &mut ledger,
            )
        };
    match result {
        Ok((store, mut runs)) => {
            if let Some(r) = replacement {
                for run in &mut runs {
                    if run.text.end == r.text.start + r.c.len_utf8() as u32 {
                        run.text.end = r.text.end;
                    }
                }
            }
            Some((store, runs))
        }
        Err(_) => {
            warnings.push(
                crate::limits::WarningKind::Unsupported,
                "line edge glyph budget exceeded; keeping shared glyphs",
            );
            None
        }
    }
}

#[cfg(test)]
mod tests;

// Observe the real derived GlyphStore clone without a shipping field or counter.
#[cfg(test)]
pub(crate) mod cache_clone_probe {
    use std::cell::Cell;
    thread_local! { static COUNT: Cell<usize> = const { Cell::new(0) }; }
    #[derive(Debug, Default)]
    pub(crate) struct CloneProbe;
    impl Clone for CloneProbe {
        fn clone(&self) -> Self {
            COUNT.with(|count| count.set(count.get() + 1));
            Self
        }
    }
    pub(crate) fn reset() {
        COUNT.with(|count| count.set(0));
    }
    pub(crate) fn count() -> usize {
        COUNT.with(Cell::get)
    }
}

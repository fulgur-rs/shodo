//! Font metrics resolved once from the same instance used for shaping.
use crate::font::{FontCollection, FontId, FontMatch, FontMetrics, FontQuery};
use crate::limits::WarningSink;
use crate::style::{
    InlineStyle,
    identity::{metric_float, same_metric_inputs},
};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::Arc,
};

#[cfg(test)]
pub(crate) mod resolve_counts {
    use std::cell::Cell;

    std::thread_local! {
        static RESOLVES: Cell<usize> = const { Cell::new(0) };
        static INSTANCE_RESOLVES: Cell<usize> = const { Cell::new(0) };
        static MATCHES: Cell<usize> = const { Cell::new(0) };
        static KEY_HASHES: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn reset() {
        RESOLVES.with(|count| count.set(0));
        INSTANCE_RESOLVES.with(|count| count.set(0));
        MATCHES.with(|count| count.set(0));
        KEY_HASHES.with(|count| count.set(0));
    }

    pub(crate) fn snapshot() -> (usize, usize) {
        (RESOLVES.with(Cell::get), INSTANCE_RESOLVES.with(Cell::get))
    }

    pub(crate) fn matches() -> usize {
        MATCHES.with(Cell::get)
    }

    pub(crate) fn key_hashes() -> usize {
        KEY_HASHES.with(Cell::get)
    }

    pub(crate) fn record_key_hash() {
        KEY_HASHES.with(|count| count.set(count.get() + 1));
    }

    pub(crate) fn record_resolve() {
        RESOLVES.with(|count| count.set(count.get() + 1));
    }

    pub(crate) fn record_instance_resolve() {
        INSTANCE_RESOLVES.with(|count| count.set(count.get() + 1));
    }

    pub(crate) fn record_match() {
        MATCHES.with(|count| count.set(count.get() + 1));
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StyleMetrics {
    pub(crate) font: FontId,
    pub(crate) size: f32,
    pub(crate) metrics: FontMetrics,
    pub(crate) vertical_metrics: Option<crate::font::VerticalFontMetrics>,
    pub(crate) space: f32,
    pub(crate) ch: f32,
    pub(crate) ic: f32,
    /// Ascent of the primary font's em box at `size`: its OS/2 typographic
    /// ascent, or hhea ascent, normalized so ascent plus descent is 1em. Only
    /// emphasized styles read the OS/2 table; others use the hhea ratio.
    pub(crate) em_ascent: f32,
    /// Block thickness of the style's emphasis marks: the primary font's em
    /// box at half `size`, in whole pixels when metrics are rounded.
    pub(crate) mark_height: f32,
}

/// Upright font metrics at the caller's chosen scale: the face's horizontal
/// height centered on the central baseline (see
/// [`crate::font::VerticalFontMetrics`]), or the em box without a face. CSS
/// style size, size-adjusted primary metrics and shaped-run size are
/// distinct inputs.
pub(crate) fn upright_or_em_box(
    vertical: Option<crate::font::VerticalFontMetrics>,
    size: f32,
) -> (f32, f32, f32) {
    vertical.map_or((size / 2.0, size / 2.0, 0.0), |v| {
        (v.ascent, v.descent, v.line_gap)
    })
}

impl StyleMetrics {
    /// Unleaded ascent and descent of the primary font: its vertical metrics
    /// for upright text, falling back to half of `size` on each side, and its
    /// horizontal metrics otherwise.
    pub(crate) fn ascent_descent(&self, upright: bool) -> (f32, f32) {
        if upright {
            let (a, d, _) = upright_or_em_box(self.vertical_metrics, self.size);
            (a, d)
        } else {
            (self.metrics.ascent, self.metrics.descent)
        }
    }
}

const PROBE_INSTANCE_CACHE_CAPACITY: usize = 4;

struct ProbeInstanceCacheEntry {
    matched: FontMatch,
    instance: Arc<crate::shape::RunInstance>,
    size: f32,
}

struct ProbeInstanceCache {
    entries: [Option<ProbeInstanceCacheEntry>; PROBE_INSTANCE_CACHE_CAPACITY],
    len: usize,
    generations: Option<(u64, Option<u64>)>,
}

impl Default for ProbeInstanceCache {
    fn default() -> Self {
        Self {
            entries: std::array::from_fn(|_| None),
            len: 0,
            generations: None,
        }
    }
}

impl ProbeInstanceCache {
    fn resolve(
        &mut self,
        fonts: &FontCollection,
        matched: FontMatch,
        bytes: &[u8],
        index: u32,
        style: &InlineStyle,
        warnings: &mut WarningSink,
    ) -> (Arc<crate::shape::RunInstance>, f32) {
        let generations = fonts.generations();
        if self.generations != Some(generations) {
            self.entries = std::array::from_fn(|_| None);
            self.len = 0;
            self.generations = Some(generations);
        }

        if let Some(entry) = self.entries[..self.len]
            .iter()
            .flatten()
            .find(|entry| entry.matched == matched)
            && fonts.generations() == generations
        {
            return (Arc::clone(&entry.instance), entry.size);
        }

        let before = warnings.checkpoint();
        #[cfg(test)]
        resolve_counts::record_instance_resolve();
        let (_, instance, size) =
            crate::shape::resolve_instance(bytes, index, &matched, style, *b"Latn", warnings);
        if before.unchanged(warnings)
            && fonts.generations() == generations
            && self.len < PROBE_INSTANCE_CACHE_CAPACITY
        {
            self.entries[self.len] = Some(ProbeInstanceCacheEntry {
                matched,
                instance: Arc::clone(&instance),
                size,
            });
            self.len += 1;
        }
        (instance, size)
    }
}

#[derive(Clone, Copy)]
struct StyleMetricsKey<'a> {
    style: &'a InlineStyle,
    generations: (u64, Option<u64>),
}

impl Hash for StyleMetricsKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        #[cfg(test)]
        resolve_counts::record_key_hash();
        let style = self.style;
        self.generations.hash(state);
        style.font_families.len().hash(state);
        for family in &style.font_families {
            match family {
                crate::style::FontFamily::Named(name) => {
                    0_u8.hash(state);
                    name.hash(state);
                }
                crate::style::FontFamily::Generic(generic) => {
                    1_u8.hash(state);
                    generic.hash(state);
                }
            }
        }
        hash_f32(style.font_weight, state);
        hash_f32(style.font_width, state);
        match style.font_style {
            crate::style::FontStyle::Normal => 0_u8.hash(state),
            crate::style::FontStyle::Italic => 1_u8.hash(state),
            crate::style::FontStyle::Oblique(angle) => {
                2_u8.hash(state);
                hash_f32(angle, state);
            }
        }
        style.lang.hash(state);
        style.font_synthesis.weight.hash(state);
        style.font_synthesis.style.hash(state);
        style.font_synthesis.small_caps.hash(state);
        hash_f32(style.font_size, state);
        style.font_variations.len().hash(state);
        for variation in &style.font_variations {
            variation.tag.hash(state);
            hash_f32(variation.value, state);
        }
        style.font_optical_sizing.hash(state);
        match style.font_size_adjust {
            Some(adjust) => {
                1_u8.hash(state);
                hash_metric_kind(adjust.metric, state);
                hash_f32(adjust.value, state);
            }
            None => 0_u8.hash(state),
        }
        // Only emphasized styles resolve the em box.
        style.text_emphasis.is_some().hash(state);
    }
}

impl PartialEq for StyleMetricsKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.generations == other.generations && same_metric_inputs(self.style, other.style)
    }
}

impl Eq for StyleMetricsKey<'_> {}

fn hash_f32<H: Hasher>(value: f32, state: &mut H) {
    metric_float(value).hash(state);
}

fn hash_metric_kind<H: Hasher>(metric: crate::style::FontMetricKind, state: &mut H) {
    use crate::style::FontMetricKind;
    match metric {
        FontMetricKind::ExHeight => 0_u8,
        FontMetricKind::CapHeight => 1,
        FontMetricKind::ChWidth => 2,
        FontMetricKind::IcWidth => 3,
        FontMetricKind::IcHeight => 4,
    }
    .hash(state);
}

pub(crate) fn resolve(
    fonts: &FontCollection,
    style: &InlineStyle,
    warnings: &mut WarningSink,
) -> StyleMetrics {
    #[cfg(test)]
    resolve_counts::record_resolve();
    let query = FontQuery {
        families: style.font_families.clone(),
        weight: style.font_weight,
        width: style.font_width,
        style: style.font_style,
        language: style.lang.clone(),
        synthesis: style.font_synthesis,
        ..Default::default()
    };
    let mut instance_cache = ProbeInstanceCache::default();
    let space = character_advance(
        fonts,
        style,
        &query,
        ' ',
        1.0,
        &mut instance_cache,
        warnings,
    );
    let ch = character_advance(
        fonts,
        style,
        &query,
        '0',
        0.5,
        &mut instance_cache,
        warnings,
    );
    let ic = character_advance(
        fonts,
        style,
        &query,
        '水',
        1.0,
        &mut instance_cache,
        warnings,
    );
    #[cfg(test)]
    resolve_counts::record_match();
    if let Some(found) = fonts.match_primary(&query)
        && let Some(data) = fonts.font_data(found.id)
    {
        let font = found.id;
        let (instance, size) = instance_cache.resolve(
            fonts,
            found,
            data.data.as_ref(),
            data.index,
            style,
            warnings,
        );
        let (metrics, vertical_metrics) =
            fonts.metrics_from_data(font, &data, size, &instance.coords);
        let metrics = metrics.expect("retained primary face");
        // Emphasis marks and ruby annotations rest on the em box.
        #[cfg(test)]
        crate::font::record_metric_font_ref_open();
        let typo_ratio = FontRef::from_index(data.data.as_ref(), data.index)
            .ok()
            .and_then(|face| em_ascent_ratio(&face));
        let em_ascent =
            typo_ratio.unwrap_or_else(|| hhea_ratio(metrics.ascent, metrics.descent)) * size;
        return StyleMetrics {
            font,
            size,
            space,
            ch,
            ic,
            metrics,
            vertical_metrics,
            em_ascent,
            mark_height: mark_height(fonts, size, em_ascent),
        };
    }
    let font = fonts.primary_font();
    let metrics = fonts.metrics(font, style.font_size);
    let em_ascent = hhea_ratio(metrics.ascent, metrics.descent) * style.font_size;
    StyleMetrics {
        font,
        size: style.font_size,
        space,
        ch,
        ic,
        metrics,
        vertical_metrics: Some(FontCollection::central(metrics)),
        em_ascent,
        mark_height: mark_height(fonts, style.font_size, em_ascent),
    }
}

/// Block thickness of the style's emphasis marks: the em box of the
/// primary font at half `size`, its ascent and descent each rounded to whole
/// pixels when the collection rounds font metrics, as Chromium reserves them.
fn mark_height(fonts: &FontCollection, size: f32, em_ascent: f32) -> f32 {
    let half = size / 2.0;
    if !fonts.whole_pixel_metrics() {
        return half;
    }
    let ascent = em_ascent / 2.0;
    ascent.round() + (half - ascent).round()
}

/// Blink's `NormalizedTypoAscentAndDescent`: the typographic ascent's share
/// of the em, or `None` without usable OS/2 typographic metrics.
fn em_ascent_ratio(face: &FontRef<'_>) -> Option<f32> {
    use skrifa::raw::TableProvider;
    let os2 = face.os2().ok()?;
    let ascent = f32::from(os2.s_typo_ascender());
    let height = ascent - f32::from(os2.s_typo_descender());
    if ascent > 0.0 && ascent <= height {
        Some(ascent / height)
    } else {
        None
    }
}

/// Horizontal glyph edges of a run set in `font` at `size` under a style
/// with primary metrics `metrics`, after Blink's `ComputeEmHeight`: the used
/// face's normalized em edges rounded up to whole pixels and capped at the
/// style's primary-font edges.
pub(crate) fn em_box_edges(
    fonts: &FontCollection,
    metrics: &StyleMetrics,
    font: FontId,
    size: f32,
) -> (f32, f32) {
    let primary = metrics.ascent_descent(false);
    let em = if font == metrics.font && size == metrics.size {
        metrics.em_ascent
    } else {
        em_ascent(fonts, font, size).unwrap_or(metrics.em_ascent)
    };
    (em.ceil().min(primary.0), (size - em).ceil().min(primary.1))
}

/// Em box ascent of `font` at `size`, for runs set in a fallback face.
pub(crate) fn em_ascent(fonts: &FontCollection, font: FontId, size: f32) -> Option<f32> {
    let data = fonts.font_data(font)?;
    #[cfg(test)]
    crate::font::record_metric_font_ref_open();
    let face = FontRef::from_index(data.data.as_ref(), data.index).ok()?;
    let ratio = em_ascent_ratio(&face).unwrap_or_else(|| {
        let metrics = fonts.metrics(font, size);
        hhea_ratio(metrics.ascent, metrics.descent)
    });
    Some(ratio * size)
}

fn hhea_ratio(ascent: f32, descent: f32) -> f32 {
    let height = ascent + descent;
    if height > 0.0 && height.is_finite() {
        ascent / height
    } else {
        0.5
    }
}

#[derive(Default)]
struct StyleMetricsCache<'a> {
    entries: HashMap<StyleMetricsKey<'a>, usize>,
}

impl<'a> StyleMetricsCache<'a> {
    fn resolve(
        &mut self,
        fonts: &FontCollection,
        style: &'a InlineStyle,
        resolved: &[StyleMetrics],
        warnings: &mut WarningSink,
    ) -> StyleMetrics {
        let generations = fonts.generations();
        let key = StyleMetricsKey { style, generations };
        match self.entries.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                if fonts.generations() == generations {
                    return resolved[*entry.get()];
                }
                resolve(fonts, style, warnings)
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let before = warnings.checkpoint();
                let metrics = resolve(fonts, style, warnings);
                if before.unchanged(warnings) && fonts.generations() == generations {
                    entry.insert(resolved.len());
                }
                metrics
            }
        }
    }
}

/// Entries kept by [`StyleMetricsMemo`]. A document uses a handful of
/// distinct font styles, and the lookup is a linear scan.
const STYLE_METRICS_MEMO_CAPACITY: usize = 16;

/// Style metrics resolved by earlier paragraphs of one layout context.
///
/// Resolving a style matches its primary face and probes three advances, which
/// costs as much as shaping a short paragraph. Paragraphs built with the same
/// context usually repeat their styles, so results are kept across calls,
/// keyed by the collection's layer identity and generations: loading or
/// registering a face makes every older entry unreachable. Only resolutions
/// that recorded no warning are kept, so a reuse never hides one.
#[derive(Default)]
pub(crate) struct StyleMetricsMemo {
    entries: Vec<MemoEntry>,
    /// Slot replaced next once the memo is full.
    next: usize,
}

struct MemoEntry {
    layer: u32,
    generations: (u64, Option<u64>),
    style: InlineStyle,
    metrics: StyleMetrics,
}

impl std::fmt::Debug for StyleMetricsMemo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StyleMetricsMemo")
            .field("entries", &self.entries.len())
            .finish()
    }
}

impl StyleMetricsMemo {
    fn get(
        &self,
        layer: u32,
        generations: (u64, Option<u64>),
        style: &InlineStyle,
    ) -> Option<StyleMetrics> {
        self.entries
            .iter()
            .find(|entry| {
                entry.layer == layer
                    && entry.generations == generations
                    && same_metric_inputs(&entry.style, style)
            })
            .map(|entry| entry.metrics)
    }

    fn insert(
        &mut self,
        layer: u32,
        generations: (u64, Option<u64>),
        style: &InlineStyle,
        metrics: StyleMetrics,
    ) {
        // Keep exactly the inputs compared by `same_metric_inputs`. Shaping
        // features, alternate selectors and hyphen strings can be large and
        // must not stay alive solely through this context's metrics memo.
        let mut metric_style = InlineStyle {
            font_weight: style.font_weight,
            font_width: style.font_width,
            font_style: style.font_style,
            font_size: style.font_size,
            font_synthesis: style.font_synthesis,
            font_optical_sizing: style.font_optical_sizing,
            font_size_adjust: style.font_size_adjust,
            text_emphasis: style.text_emphasis,
            ..Default::default()
        };
        metric_style.font_families.clone_from(&style.font_families);
        metric_style
            .font_variations
            .clone_from(&style.font_variations);
        metric_style.lang.clone_from(&style.lang);
        let entry = MemoEntry {
            layer,
            generations,
            style: metric_style,
            metrics,
        };
        if self.entries.len() < STYLE_METRICS_MEMO_CAPACITY {
            self.entries.push(entry);
        } else {
            self.entries[self.next] = entry;
            self.next = (self.next + 1) % STYLE_METRICS_MEMO_CAPACITY;
        }
    }
}

/// Resolve one root without allocating a one-element style table.
pub(crate) fn resolve_root(
    memo: &mut StyleMetricsMemo,
    fonts: &FontCollection,
    style: &InlineStyle,
    warnings: &mut WarningSink,
) -> StyleMetrics {
    let layer = fonts.layer_id();
    let generations = fonts.generations();
    if let Some(metrics) = memo.get(layer, generations, style) {
        return metrics;
    }
    let before = warnings.checkpoint();
    let metrics = resolve(fonts, style, warnings);
    if before.unchanged(warnings) && fonts.generations() == generations {
        memo.insert(layer, generations, style, metrics);
    }
    metrics
}

/// [`resolve_styles`] that first reuses metrics an earlier paragraph of the
/// same context resolved, and keeps the new ones for later paragraphs.
pub(crate) fn resolve_styles_memo(
    memo: &mut StyleMetricsMemo,
    fonts: &FontCollection,
    styles: &[InlineStyle],
    warnings: &mut WarningSink,
) -> Vec<StyleMetrics> {
    if let [style] = styles {
        return vec![resolve_root(memo, fonts, style, warnings)];
    }
    let layer = fonts.layer_id();
    let mut cache = None;
    let mut resolved = Vec::with_capacity(styles.len());
    for style in styles {
        let generations = fonts.generations();
        if let Some(metrics) = memo.get(layer, generations, style) {
            resolved.push(metrics);
            continue;
        }
        let before = warnings.checkpoint();
        let metrics = cache
            .get_or_insert_with(StyleMetricsCache::default)
            .resolve(fonts, style, &resolved, warnings);
        if before.unchanged(warnings) && fonts.generations() == generations {
            memo.insert(layer, generations, style, metrics);
        }
        resolved.push(metrics);
    }
    resolved
}

#[cfg(test)]
pub(crate) fn resolve_styles(
    fonts: &FontCollection,
    styles: &[InlineStyle],
    warnings: &mut WarningSink,
) -> Vec<StyleMetrics> {
    let mut cache = StyleMetricsCache::default();
    let mut resolved = Vec::with_capacity(styles.len());
    for style in styles {
        resolved.push(cache.resolve(fonts, style, &resolved, warnings));
    }
    resolved
}

/// Font-derived widths for the virtual French NBSP and narrow NBSP.
/// Missing glyphs fall back to the resolved word space and one fifth of the
/// effective primary em, respectively.
pub(crate) fn autospace_spaces(
    fonts: &FontCollection,
    style: &InlineStyle,
    metrics: StyleMetrics,
    warnings: &mut WarningSink,
) -> (f32, f32) {
    let query = FontQuery {
        families: style.font_families.clone(),
        weight: style.font_weight,
        width: style.font_width,
        style: style.font_style,
        language: style.lang.clone(),
        synthesis: style.font_synthesis,
        ..Default::default()
    };
    let mut cache = ProbeInstanceCache::default();
    let mut probe = |ch: char| {
        let mut encoded = [0; 4];
        let found = fonts.match_cluster(&query, ch.encode_utf8(&mut encoded))?;
        let data = fonts.font_data(found.id)?;
        let face = FontRef::from_index(data.data.as_ref(), data.index).ok()?;
        let glyph = face.charmap().map(ch)?;
        let (instance, size) = cache.resolve(
            fonts,
            found,
            data.data.as_ref(),
            data.index,
            style,
            warnings,
        );
        face.glyph_metrics(Size::new(size), LocationRef::new(&instance.coords))
            .advance_width(glyph)
    };
    let word = probe('\u{a0}').unwrap_or(metrics.space);
    let narrow = probe('\u{202f}').unwrap_or(metrics.size * 0.2);
    (word, narrow)
}

/// Resolve the character's fallback face and its actual adjusted instance,
/// including explicit variations, optical size and HVAR glyph advances.
fn character_advance(
    fonts: &FontCollection,
    style: &InlineStyle,
    query: &FontQuery,
    ch: char,
    fallback: f32,
    instance_cache: &mut ProbeInstanceCache,
    warnings: &mut WarningSink,
) -> f32 {
    let mut encoded = [0; 4];
    #[cfg(test)]
    resolve_counts::record_match();
    let Some(found) = fonts.match_cluster(query, ch.encode_utf8(&mut encoded)) else {
        return style.font_size * fallback;
    };
    let Some(data) = fonts.font_data(found.id) else {
        return style.font_size * fallback;
    };
    #[cfg(test)]
    crate::font::record_metric_font_ref_open();
    let Ok(font) = FontRef::from_index(data.data.as_ref(), data.index) else {
        return style.font_size * fallback;
    };
    let (instance, size) = instance_cache.resolve(
        fonts,
        found,
        data.data.as_ref(),
        data.index,
        style,
        warnings,
    );
    font.charmap()
        .map(ch)
        .and_then(|glyph| {
            font.glyph_metrics(Size::new(size), LocationRef::new(&instance.coords))
                .advance_width(glyph)
        })
        .unwrap_or(size * fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        font::FontFaceDescriptor,
        limits::{Limits, WarningKind},
        style::{
            FontFamily, FontMetricKind, FontSizeAdjust, FontStyle, FontSynthesis, FontVariation,
            GenericFamily, PaintStyle,
        },
        test_support::fonts::LATIN,
    };

    fn fonts() -> FontCollection {
        let fonts = crate::test_support::fonts::collection(&Limits::default());
        fonts
            .register_face(
                LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        fonts
    }

    fn style() -> InlineStyle {
        InlineStyle {
            font_families: vec![FontFamily::Named("Latin".into())],
            ..Default::default()
        }
    }

    #[test]
    fn metric_float_keys_merge_signed_zero_but_keep_nan_payloads() {
        use std::collections::hash_map::DefaultHasher;
        for (a, b, expected) in [
            (0.0, -0.0, true),
            (f32::NAN, f32::NAN, true),
            (f32::NAN, f32::from_bits(0x7fc0_0001), false),
        ] {
            let a = InlineStyle {
                font_size: a,
                ..Default::default()
            };
            let b = InlineStyle {
                font_size: b,
                ..Default::default()
            };
            let a = StyleMetricsKey {
                style: &a,
                generations: (0, None),
            };
            let b = StyleMetricsKey {
                style: &b,
                generations: (0, None),
            };
            assert_eq!(a == b, expected);
            if expected {
                let mut left = DefaultHasher::new();
                let mut right = DefaultHasher::new();
                a.hash(&mut left);
                b.hash(&mut right);
                assert_eq!(left.finish(), right.finish());
            }
        }
    }

    #[test]
    fn autospace_spaces_use_font_glyphs_and_effective_size_with_missing_glyph_fallback() {
        // Add a deliberately wide U+202F mapping to the last real Format 4
        // segment (Sigma). This keeps the fixture self-contained and proves
        // the inserted gap follows the font instead of a fixed em fraction.
        let mut bytes = LATIN.to_vec();
        let u16_at = |bytes: &[u8], at| u16::from_be_bytes(bytes[at..at + 2].try_into().unwrap());
        let u32_at =
            |bytes: &[u8], at| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let record = (0..u16_at(&bytes, 4) as usize)
            .map(|i| 12 + 16 * i)
            .find(|at| &bytes[*at..*at + 4] == b"cmap")
            .unwrap();
        let cmap = u32_at(&bytes, record + 8);
        let format4 = cmap + u32_at(&bytes, cmap + 8);
        assert_eq!(u16_at(&bytes, format4), 4);
        let count = u16_at(&bytes, format4 + 6) as usize / 2;
        let index = count - 2;
        let end = format4 + 14 + index * 2;
        let start = format4 + 16 + count * 2 + index * 2;
        let delta = format4 + 16 + count * 4 + index * 2;
        let range = format4 + 16 + count * 6 + index * 2;
        assert_eq!(u16_at(&bytes, start), 0x03a3);
        assert_eq!(u16_at(&bytes, end), 0x03a3);
        if u16_at(&bytes, range) == 0 {
            let replacement = u16_at(&bytes, delta)
                .wrapping_add(0x03a3)
                .wrapping_sub(0x202f);
            bytes[delta..delta + 2].copy_from_slice(&replacement.to_be_bytes());
        }
        bytes[start..start + 2].copy_from_slice(&0x202fu16.to_be_bytes());
        bytes[end..end + 2].copy_from_slice(&0x202fu16.to_be_bytes());
        let collection = crate::test_support::fonts::collection(&Limits::default());
        collection
            .register_face(
                bytes.clone(),
                0,
                FontFaceDescriptor {
                    family: "Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let face = FontRef::from_index(&bytes, 0).unwrap();
        for size_adjust in [
            None,
            Some(FontSizeAdjust {
                metric: FontMetricKind::ExHeight,
                value: 0.8,
            }),
        ] {
            let style = InlineStyle {
                font_size: 20.0,
                font_size_adjust: size_adjust,
                ..style()
            };
            let mut warnings = WarningSink::default();
            let metrics = resolve(&collection, &style, &mut warnings);
            let (word, narrow) = autospace_spaces(&collection, &style, metrics, &mut warnings);
            let glyph_metrics = face.glyph_metrics(Size::new(metrics.size), LocationRef::default());
            assert_eq!(
                word,
                glyph_metrics
                    .advance_width(face.charmap().map('\u{a0}').unwrap())
                    .unwrap()
            );
            assert_eq!(
                narrow,
                glyph_metrics
                    .advance_width(face.charmap().map('\u{202f}').unwrap())
                    .unwrap()
            );
            assert_ne!(narrow, metrics.size * 0.2);
            let ordinary = fonts();
            let metrics = resolve(&ordinary, &style, &mut warnings);
            assert_eq!(
                autospace_spaces(&ordinary, &style, metrics, &mut warnings).1,
                metrics.size * 0.2
            );
        }
    }

    #[test]
    fn warning_free_probes_reuse_the_same_font_instance() {
        let fonts = fonts();
        let mut warnings = WarningSink::default();

        resolve_counts::reset();
        crate::font::reset_metric_font_ref_opens();
        resolve(&fonts, &style(), &mut warnings);

        assert!(warnings.as_slice().is_empty());
        assert_eq!(resolve_counts::snapshot(), (1, 1));
        assert_eq!(resolve_counts::matches(), 4);
        assert_eq!(crate::font::metric_font_ref_opens(), 10);
    }

    #[test]
    fn fallback_face_keeps_a_separate_probe_instance() {
        let fonts = fonts();
        let cjk = fonts
            .register_face(
                crate::test_support::fonts::CJK.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "CJK".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let style = InlineStyle {
            font_families: vec![
                FontFamily::Named("Latin".into()),
                FontFamily::Named("CJK".into()),
            ],
            ..style()
        };
        let query = FontQuery {
            families: style.font_families.clone(),
            weight: style.font_weight,
            width: style.font_width,
            style: style.font_style,
            language: style.lang.clone(),
            synthesis: style.font_synthesis,
            ..Default::default()
        };

        assert_eq!(fonts.match_cluster(&query, "水").unwrap().id, cjk);
        let primary = fonts.match_primary(&query).unwrap().id;
        let mut warnings = WarningSink::default();
        resolve_counts::reset();
        crate::font::reset_metric_font_ref_opens();
        let metrics = resolve(&fonts, &style, &mut warnings);

        assert_eq!(metrics.font, primary);
        assert_eq!(resolve_counts::snapshot().1, 2);
        assert_eq!(resolve_counts::matches(), 4);
        // `match_primary` above already matched U+0020, so the space probe
        // reuses that match.
        assert_eq!(crate::font::metric_font_ref_opens(), 8);
        assert!(warnings.as_slice().is_empty());
    }

    fn assert_metrics_eq(actual: StyleMetrics, expected: StyleMetrics) {
        assert_eq!(actual.font, expected.font);
        assert_eq!(actual.size.to_bits(), expected.size.to_bits());
        assert_eq!(actual.metrics, expected.metrics);
        assert_eq!(actual.vertical_metrics, expected.vertical_metrics);
        assert_eq!(actual.space.to_bits(), expected.space.to_bits());
        assert_eq!(actual.ch.to_bits(), expected.ch.to_bits());
        assert_eq!(actual.ic.to_bits(), expected.ic.to_bits());
        assert_eq!(actual.em_ascent.to_bits(), expected.em_ascent.to_bits());
    }

    #[test]
    fn paint_only_styles_share_metrics_and_keep_the_full_result() {
        let fonts = fonts();
        let base = style();
        let styles: Vec<_> = (0..64)
            .map(|i| InlineStyle {
                paint: PaintStyle {
                    color: [i as u8, 20, 30, 255],
                    ..Default::default()
                },
                ..base.clone()
            })
            .collect();

        let mut expected_warnings = WarningSink::default();
        resolve_counts::reset();
        let expected = resolve(&fonts, &base, &mut expected_warnings);
        let expected_counts = resolve_counts::snapshot();

        let mut actual_warnings = WarningSink::default();
        resolve_counts::reset();
        let actual = resolve_styles(&fonts, &styles, &mut actual_warnings);
        let actual_counts = resolve_counts::snapshot();

        assert_eq!(actual.len(), styles.len());
        assert_eq!(actual_warnings.as_slice(), expected_warnings.as_slice());
        assert_eq!(actual_counts, expected_counts);
        for metrics in actual {
            assert_metrics_eq(metrics, expected);
        }
    }

    #[test]
    fn every_metric_input_keeps_a_distinct_cache_entry() {
        let fonts = fonts();
        let base = style();
        let styles = [
            base.clone(),
            InlineStyle {
                font_families: vec![FontFamily::Generic(GenericFamily::Serif)],
                ..base.clone()
            },
            InlineStyle {
                font_weight: 700.0,
                ..base.clone()
            },
            InlineStyle {
                font_width: 80.0,
                ..base.clone()
            },
            InlineStyle {
                font_style: FontStyle::Italic,
                ..base.clone()
            },
            InlineStyle {
                font_style: FontStyle::Oblique(10.0),
                ..base.clone()
            },
            InlineStyle {
                font_style: FontStyle::Oblique(20.0),
                ..base.clone()
            },
            InlineStyle {
                lang: Some("ja".into()),
                ..base.clone()
            },
            InlineStyle {
                font_synthesis: FontSynthesis {
                    weight: false,
                    ..base.font_synthesis
                },
                ..base.clone()
            },
            InlineStyle {
                font_synthesis: FontSynthesis {
                    style: false,
                    ..base.font_synthesis
                },
                ..base.clone()
            },
            InlineStyle {
                font_synthesis: FontSynthesis {
                    small_caps: false,
                    ..base.font_synthesis
                },
                ..base.clone()
            },
            InlineStyle {
                font_size: 19.0,
                ..base.clone()
            },
            InlineStyle {
                font_variations: vec![FontVariation {
                    tag: *b"wght",
                    value: 650.0,
                }],
                ..base.clone()
            },
            InlineStyle {
                font_variations: vec![FontVariation {
                    tag: *b"wght",
                    value: 700.0,
                }],
                ..base.clone()
            },
            InlineStyle {
                font_variations: vec![FontVariation {
                    tag: *b"wdth",
                    value: 650.0,
                }],
                ..base.clone()
            },
            InlineStyle {
                font_optical_sizing: false,
                ..base.clone()
            },
            InlineStyle {
                font_size_adjust: Some(FontSizeAdjust {
                    metric: FontMetricKind::ExHeight,
                    value: 0.5,
                }),
                ..base.clone()
            },
            InlineStyle {
                font_size_adjust: Some(FontSizeAdjust {
                    metric: FontMetricKind::ExHeight,
                    value: 0.6,
                }),
                ..base.clone()
            },
            InlineStyle {
                text_emphasis: Some(crate::style::TextEmphasis {
                    shape: crate::style::TextEmphasisShape::Dot,
                    filled: true,
                    position: Default::default(),
                }),
                ..base.clone()
            },
            InlineStyle {
                font_size_adjust: Some(FontSizeAdjust {
                    metric: FontMetricKind::CapHeight,
                    value: 0.5,
                }),
                ..base
            },
        ];

        let mut warnings = WarningSink::default();
        resolve_counts::reset();
        let metrics = resolve_styles(&fonts, &styles, &mut warnings);

        assert_eq!(metrics.len(), styles.len());
        assert_eq!(resolve_counts::snapshot().0, styles.len());
        assert!(warnings.as_slice().is_empty());

        let mut memo = StyleMetricsMemo::default();
        for (style, expected) in styles.iter().zip(metrics) {
            memo.insert(fonts.layer_id(), fonts.generations(), style, expected);
            assert_metrics_eq(
                memo.get(fonts.layer_id(), fonts.generations(), style)
                    .expect("memo retains every metric input"),
                expected,
            );
        }
    }

    #[test]
    fn distinct_cache_misses_hash_each_key_once() {
        let fonts = fonts();
        let styles: Vec<_> = (0..3)
            .map(|i| InlineStyle {
                font_size: 17.0 + i as f32,
                ..style()
            })
            .collect();
        let mut warnings = WarningSink::default();

        resolve_counts::reset();
        resolve_styles(&fonts, &styles, &mut warnings);

        assert_eq!(resolve_counts::key_hashes(), styles.len());
    }

    #[test]
    fn colliding_key_hashes_still_compare_exact_metric_inputs() {
        #[derive(Default)]
        struct ConstantHasher;

        impl std::hash::Hasher for ConstantHasher {
            fn finish(&self) -> u64 {
                0
            }

            fn write(&mut self, _: &[u8]) {}
        }

        let first = style();
        let second = InlineStyle {
            font_size: 21.0,
            ..first.clone()
        };
        let generations = (0, None);
        let first_key = StyleMetricsKey {
            style: &first,
            generations,
        };
        let second_key = StyleMetricsKey {
            style: &second,
            generations,
        };
        let mut entries =
            HashMap::with_hasher(std::hash::BuildHasherDefault::<ConstantHasher>::default());
        entries.insert(first_key, 1);
        entries.insert(second_key, 2);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries.get(&first_key), Some(&1));
        assert_eq!(entries.get(&second_key), Some(&2));
    }

    #[test]
    fn font_generation_invalidates_a_cached_metric_result() {
        let fonts = fonts();
        let style = style();
        let mut cache = StyleMetricsCache::default();
        let mut resolved = Vec::new();
        let mut warnings = WarningSink::default();

        resolve_counts::reset();
        let before = cache.resolve(&fonts, &style, &resolved, &mut warnings);
        resolved.push(before);
        let same_generation = cache.resolve(&fonts, &style, &resolved, &mut warnings);
        assert_metrics_eq(same_generation, before);
        assert_eq!(resolve_counts::snapshot().0, 1);

        let replacement = fonts
            .register_face(
                LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let after = cache.resolve(&fonts, &style, &resolved, &mut warnings);

        assert_eq!(after.font, replacement);
        assert_ne!(after.font, before.font);
        assert_eq!(resolve_counts::snapshot().0, 2);
    }

    #[test]
    fn unsupported_size_adjust_preserves_duplicate_and_suppressed_warnings() {
        let fonts = fonts();
        let style = InlineStyle {
            font_size_adjust: Some(FontSizeAdjust {
                metric: FontMetricKind::IcHeight,
                value: 0.5,
            }),
            ..style()
        };
        let styles = [style.clone(), style];

        let mut expected_warnings = WarningSink::new(Some(2));
        for style in &styles {
            resolve(&fonts, style, &mut expected_warnings);
        }
        let expected = expected_warnings.as_slice().to_vec();
        assert!(
            expected
                .iter()
                .any(|warning| warning.kind == WarningKind::Unsupported)
        );
        assert!(
            expected
                .iter()
                .any(|warning| warning.kind == WarningKind::Suppressed)
        );
        assert!(expected_warnings.is_suppressed());

        let mut actual_warnings = WarningSink::new(Some(2));
        resolve_counts::reset();
        let actual = resolve_styles(&fonts, &styles, &mut actual_warnings);

        assert_eq!(actual.len(), 2);
        assert_eq!(actual_warnings.as_slice(), expected.as_slice());
        assert!(actual_warnings.is_suppressed());
        assert_eq!(resolve_counts::snapshot().0, 2);
        assert_eq!(resolve_counts::snapshot().1, 6);
    }

    #[test]
    fn single_style_memo_miss_skips_the_paragraph_deduplication_cache() {
        let fonts = fonts();
        let styles = [style()];
        let mut warnings = WarningSink::default();
        let expected = resolve(&fonts, &styles[0], &mut warnings);
        let mut memo = StyleMetricsMemo::default();

        resolve_counts::reset();
        let first = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
        let again = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
        assert_metrics_eq(first[0], expected);
        assert_metrics_eq(again[0], expected);
        assert!(warnings.as_slice().is_empty());
        assert_eq!(resolve_counts::snapshot().0, 1);
        assert_eq!(resolve_counts::key_hashes(), 0);
    }

    #[test]
    fn memo_reuses_metrics_across_calls_of_one_collection_and_generation() {
        let fonts = fonts();
        let styles = [style()];
        let mut memo = StyleMetricsMemo::default();
        let mut warnings = WarningSink::default();

        resolve_counts::reset();
        let first = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
        let second = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
        assert_metrics_eq(second[0], first[0]);
        assert_eq!(resolve_counts::snapshot().0, 1);

        // Another collection never answers from this one's entries.
        let other = self::fonts();
        let elsewhere = resolve_styles_memo(&mut memo, &other, &styles, &mut warnings);
        assert_ne!(elsewhere[0].font, first[0].font);
        assert_eq!(resolve_counts::snapshot().0, 2);

        let replacement = fonts
            .register_face(
                LATIN.to_vec(),
                0,
                FontFaceDescriptor {
                    family: "Latin".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let after = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
        assert_eq!(after[0].font, replacement);
        assert_eq!(resolve_counts::snapshot().0, 3);
        assert!(warnings.as_slice().is_empty());
    }

    #[test]
    fn memo_does_not_retain_large_shaping_only_payloads() {
        use crate::style::{FontFeature, FontVariantAlternates};
        use crate::test_support::alloc::{live_bytes, measure_peak};

        let fonts = fonts();
        let style = InlineStyle {
            font_features: vec![
                FontFeature {
                    tag: *b"liga",
                    value: 1
                };
                8192
            ],
            font_variant_alternates: FontVariantAlternates {
                styleset: vec![1; 8192],
                character_variant: vec![(1, 1); 8192],
                ..Default::default()
            },
            hyphenate_character: Some("x".repeat(64 * 1024)),
            ..style()
        };
        let mut warnings = WarningSink::default();
        // Warm font caches outside the heap window; only the memo and returned
        // metrics remain owned by the measured operation.
        let expected = resolve(&fonts, &style, &mut warnings);
        let mut memo = StyleMetricsMemo::default();
        let before = live_bytes();
        let (metrics, peak) = measure_peak(|| {
            resolve_styles_memo(
                &mut memo,
                &fonts,
                std::slice::from_ref(&style),
                &mut warnings,
            )
        });
        let retained = live_bytes() - before;
        assert!(warnings.as_slice().is_empty());
        assert_metrics_eq(metrics[0], expected);
        resolve_counts::reset();
        let again = resolve_styles_memo(
            &mut memo,
            &fonts,
            std::slice::from_ref(&style),
            &mut warnings,
        );
        assert_metrics_eq(again[0], expected);
        assert_eq!(resolve_counts::snapshot().0, 0);
        println!("metric memo retained={retained} peak={peak}");
        assert!(retained < 16 * 1024, "shaping payload retained: {retained}");
        assert!(peak < 16 * 1024, "shaping payload copied: {peak}");
    }

    #[test]
    fn memo_matches_resolve_styles_and_keeps_no_warning_resolution() {
        let fonts = fonts();
        let warned = InlineStyle {
            font_size_adjust: Some(FontSizeAdjust {
                metric: FontMetricKind::IcHeight,
                value: 0.5,
            }),
            ..style()
        };
        let styles = [style(), warned.clone(), style(), warned];

        let mut expected_warnings = WarningSink::default();
        let expected = resolve_styles(&fonts, &styles, &mut expected_warnings);
        assert!(!expected_warnings.as_slice().is_empty());

        let mut memo = StyleMetricsMemo::default();
        for _ in 0..2 {
            let mut warnings = WarningSink::default();
            let actual = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
            assert_eq!(actual.len(), expected.len());
            for (actual, expected) in actual.into_iter().zip(&expected) {
                assert_metrics_eq(actual, *expected);
            }
            // A reused result must not hide a warning the style records.
            assert_eq!(warnings.as_slice(), expected_warnings.as_slice());
        }
    }

    #[test]
    fn memo_stays_bounded_and_still_resolves_evicted_styles() {
        let fonts = fonts();
        let styles: Vec<_> = (0..STYLE_METRICS_MEMO_CAPACITY * 2)
            .map(|i| InlineStyle {
                font_size: 8.0 + i as f32,
                ..style()
            })
            .collect();
        let mut memo = StyleMetricsMemo::default();
        let mut warnings = WarningSink::default();
        let expected = resolve_styles(&fonts, &styles, &mut warnings);
        for _ in 0..2 {
            let actual = resolve_styles_memo(&mut memo, &fonts, &styles, &mut warnings);
            assert!(memo.entries.len() <= STYLE_METRICS_MEMO_CAPACITY);
            for (actual, expected) in actual.into_iter().zip(&expected) {
                assert_metrics_eq(actual, *expected);
            }
        }
    }
}

#[cfg(test)]
mod upright_fallback_tests {
    use super::*;

    #[test]
    fn upright_fallback_uses_the_callers_size_and_keeps_real_vertical_metrics() {
        assert_eq!(upright_or_em_box(None, 20.0), (10.0, 10.0, 0.0));
        assert_eq!(upright_or_em_box(None, 40.0), (20.0, 20.0, 0.0));
        let vertical = crate::font::VerticalFontMetrics {
            ascent: 12.0,
            descent: 5.0,
            line_gap: 3.0,
        };
        assert_eq!(upright_or_em_box(Some(vertical), 100.0), (12.0, 5.0, 3.0));
    }
}

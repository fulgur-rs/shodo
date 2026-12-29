//! Punctuation classification and blank space from the actual shaping face.
use crate::geometry::{LayoutUnit, Saturation, WritingMode};
use crate::hashing::FastMap;
use crate::paragraph::ParagraphData;
use crate::style::{HangingPunctuation, TextSpacingTrim};
use icu_properties::{
    CodePointMapData,
    props::{BidiMirroringGlyph, EastAsianWidth, GeneralCategory},
};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
};

// Font IDs identify immutable faces across the lifetime of a context.
// Cache only raw measurements. Direction, language and synthetic style
// still affect placement on each use. No font bytes or runs are retained.
#[derive(Debug, Default)]
pub(crate) struct GeometryCache(Vec<FontGeometry>);

#[derive(Debug)]
struct FontGeometry {
    font: crate::font::FontId,
    size: u32,
    coords: Box<[crate::font::NormalizedCoord]>,
    nominal: Option<f32>,
    proportional: bool,
    bounds: FastMap<u32, Option<skrifa::metrics::BoundingBox>>,
}

impl FontGeometry {
    fn bounds(
        &mut self,
        metrics: &skrifa::metrics::GlyphMetrics<'_>,
        id: u32,
    ) -> Option<skrifa::metrics::BoundingBox> {
        if let Some(bounds) = self.bounds.get(&id) {
            return *bounds;
        }
        #[cfg(test)]
        tests::BOUNDS_REQUESTS.with(|count| count.set(count.get() + 1));
        let bounds = metrics.bounds(GlyphId::new(id));
        // A full cache remains useful for its existing glyphs; new glyphs use
        // the uncached path without growing context storage.
        if self.bounds.len() < 64 {
            self.bounds.insert(id, bounds);
        }
        bounds
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PunctuationClass {
    #[default]
    Other,
    Opening,
    Closing,
    Middle,
    Space,
    Ps,
    Pe,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Punctuation {
    pub(crate) source: u32,
    pub(crate) class: PunctuationClass,
    pub(crate) size: f32,
    pub(crate) trim: TextSpacingTrim,
    /// Unresolved per-box value; `edges` falls back to `LineOptions` so
    /// changing line options needs no rebuild.
    pub(crate) hanging: Option<HangingPunctuation>,
    pub(crate) left: LayoutUnit,
    pub(crate) right: LayoutUnit,
    pub(crate) advance: LayoutUnit,
    pub(crate) first: bool,
    pub(crate) last: bool,
    pub(crate) stop: bool,
}

impl Punctuation {
    pub(super) fn own_blanks(self) -> (LayoutUnit, LayoutUnit) {
        if self.trim == TextSpacingTrim::TrimAll {
            (self.left, self.right)
        } else {
            (LayoutUnit::ZERO, LayoutUnit::ZERO)
        }
    }
    fn layout_advance(self, sat: &mut Saturation) -> LayoutUnit {
        let (left, right) = self.own_blanks();
        self.advance
            .sub(left, sat)
            .sub(right, sat)
            .max(LayoutUnit::ZERO)
    }
}

pub(crate) fn classify(ch: char, language: Option<&str>) -> PunctuationClass {
    classify_with_category(
        ch,
        language,
        CodePointMapData::<GeneralCategory>::new().get(ch),
    )
}

fn classify_with_category(
    ch: char,
    language: Option<&str>,
    category: GeneralCategory,
) -> PunctuationClass {
    use PunctuationClass as P;
    // Only bracket punctuation reads the width, so look it up lazily.
    let full = || {
        ('\u{3000}'..='\u{303f}').contains(&ch)
            || CodePointMapData::<EastAsianWidth>::new().get(ch) == EastAsianWidth::Fullwidth
    };
    match ch {
        '\u{3000}' => P::Space,
        '\u{2018}' | '\u{201c}' => P::Opening,
        '\u{2019}' | '\u{201d}' => P::Closing,
        '\u{00b7}' | '\u{2027}' | '\u{30fb}' => P::Middle,
        '\u{ff1a}' | '\u{ff1b}' => {
            if chinese_traditional(language) == Some(false) {
                P::Closing
            } else {
                P::Middle
            }
        }
        '\u{3001}' | '\u{3002}' | '\u{ff0c}' | '\u{ff0e}' => {
            if chinese_traditional(language) == Some(true) {
                P::Middle
            } else {
                P::Closing
            }
        }
        _ => match category {
            GeneralCategory::OpenPunctuation if full() => P::Opening,
            GeneralCategory::ClosePunctuation if full() => P::Closing,
            GeneralCategory::OpenPunctuation => P::Ps,
            GeneralCategory::ClosePunctuation => P::Pe,
            _ => P::Other,
        },
    }
}

/// The explicit script takes precedence over the region. Read only the
/// language/script/region prefix; extensions and private use are not regions.
fn chinese_traditional(language: Option<&str>) -> Option<bool> {
    let mut subtags = language?.split('-');
    if !subtags.next()?.eq_ignore_ascii_case("zh") {
        return None;
    }
    let Some(second) = subtags.next() else {
        return Some(false);
    };
    if second.eq_ignore_ascii_case("Hant") {
        return Some(true);
    }
    if second.eq_ignore_ascii_case("Hans") {
        return Some(false);
    }
    let region = if second.len() == 4 {
        subtags.next().unwrap_or("")
    } else {
        second
    };
    Some(
        ["TW", "HK", "MO"]
            .iter()
            .any(|r| region.eq_ignore_ascii_case(r)),
    )
}

pub(super) fn last_edge(data: &ParagraphData, end: usize) -> bool {
    data.last_content_unit.is_some_and(|i| i < end)
}

// Each pass usually visits consecutive clusters or repeats an offset.
// Keep the upper bound so duplicates always select the last equal start.
// Jumps, reordered runs and non-start offsets use the full sorted slice.
fn start_lookup(starts: &[u32]) -> impl FnMut(u32) -> Option<usize> + '_ {
    let mut next = 0;
    move |offset| {
        if starts.get(next) == Some(&offset) && starts.get(next + 1) != Some(&offset) {
            next += 1;
        } else if next == 0 || starts[next - 1] != offset {
            next = starts.partition_point(|&s| s <= offset);
        }
        next.checked_sub(1).filter(|&i| starts[i] == offset)
    }
}

/// One entry per typographic start, so compressed/shared storage pieces do
/// not substitute their first character's punctuation class for every glyph.
pub(crate) fn build(
    data: &ParagraphData,
    sat: &mut Saturation,
    cache: &mut GeometryCache,
) -> Vec<Punctuation> {
    let mut item = 0;
    let mut shaping = 0;
    let mut result: Vec<_> = data
        .breaks
        .typographic_starts()
        .iter()
        .map(|&offset| {
            while data.items.get(item).is_some_and(|i| i.text.end <= offset) {
                item += 1;
            }
            let Some(source) = data.items.get(item) else {
                return Punctuation::default();
            };
            let style = &data.styles[source.style as usize];
            let ch = data.text[offset as usize..].chars().next().unwrap_or('\0');
            let gc = CodePointMapData::<GeneralCategory>::new().get(ch);
            while data
                .shape_items
                .get(shaping)
                .is_some_and(|i| i.end <= offset)
            {
                shaping += 1;
            }
            let mirrored = data
                .shape_items
                .get(shaping)
                .map_or(data.base_level % 2 == 1, |i| {
                    i.level % 2 == 1
                        && i.orientation != crate::shape::orientation::RunOrientation::Upright
                });
            // RTL shaping mirrors brackets, but upright runs shape top-to-bottom
            // without mirroring even at odd bidi levels. Classify the physical
            // glyph so its class agrees with the measured blanks.
            let shaped = if mirrored {
                CodePointMapData::<BidiMirroringGlyph>::new()
                    .get(ch)
                    .mirroring_glyph
                    .unwrap_or(ch)
            } else {
                ch
            };
            Punctuation {
                source: offset,
                class: if shaped == ch {
                    classify_with_category(ch, style.lang.as_deref(), gc)
                } else {
                    classify(shaped, style.lang.as_deref())
                },
                size: style.font_size,
                trim: style.text_spacing_trim,
                hanging: style.hanging_punctuation,
                first: matches!(
                    gc,
                    GeneralCategory::OpenPunctuation
                        | GeneralCategory::InitialPunctuation
                        | GeneralCategory::FinalPunctuation
                ) || matches!(ch, '\'' | '"' | '\u{3000}'),
                last: matches!(
                    gc,
                    GeneralCategory::ClosePunctuation
                        | GeneralCategory::InitialPunctuation
                        | GeneralCategory::FinalPunctuation
                ) || matches!(ch, '\'' | '"'),
                stop: matches!(
                    ch,
                    ',' | '.'
                        | '\u{060c}'
                        | '\u{06d4}'
                        | '\u{3001}'
                        | '\u{3002}'
                        | '\u{ff0c}'
                        | '\u{ff0e}'
                        | '\u{fe50}'
                        | '\u{fe51}'
                        | '\u{fe52}'
                        | '\u{ff61}'
                        | '\u{ff64}'
                ),
                ..Default::default()
            }
        })
        .collect();
    let starts = data.breaks.typographic_starts();
    let mut start_index = start_lookup(starts);
    for (g, &offset) in data.glyphs.cluster.iter().enumerate() {
        if let Some(index) = start_index(offset) {
            result[index].advance = result[index].advance.add(data.glyphs.advance[g], sat);
        }
    }
    if !result.iter().any(|p| {
        matches!(
            p.class,
            PunctuationClass::Opening | PunctuationClass::Closing | PunctuationClass::Middle
        )
    }) {
        return result;
    }
    let mut shaping = 0;
    let mut start_index = start_lookup(starts);
    let geometry = &mut cache.0;
    'runs: for run in &data.runs {
        while data
            .shape_items
            .get(shaping)
            .is_some_and(|i| i.end <= run.text.start)
        {
            shaping += 1;
        }
        let level = data
            .shape_items
            .get(shaping)
            .map_or(data.base_level, |i| i.level);
        let Some(blob) = data.fonts.font_data(run.font) else {
            continue;
        };
        let mut metrics = None;
        let cached = geometry.iter().rposition(|entry| {
            entry.font == run.font
                && entry.size == run.font_size.to_bits()
                && entry.coords.as_ref() == run.instance.coords.as_slice()
        });
        let cached = if let Some(cached) = cached {
            cached
        } else {
            // FontRef and metrics are needed to probe a new font instance,
            // but a warm instance needs neither until a later path asks.
            let Ok(font) = FontRef::from_index(blob.data.as_ref(), blob.index) else {
                continue;
            };
            #[cfg(test)]
            tests::FONT_REFS_CREATED.with(|count| count.set(count.get() + 1));
            metrics = Some(font.glyph_metrics(
                Size::new(run.font_size),
                LocationRef::new(&run.instance.coords),
            ));
            #[cfg(test)]
            tests::GLYPH_METRICS_CREATED.with(|count| count.set(count.get() + 1));
            // Bound both the number of instances and glyphs per instance.
            if geometry.len() == 8 {
                geometry.clear();
            }
            #[cfg(test)]
            tests::METRIC_PROBES.with(|count| count.set(count.get() + 1));
            let charmap = font.charmap();
            let run_metrics = metrics.as_ref().expect("instance probes have metrics");
            let nominal = charmap
                .map('水')
                .and_then(|glyph| run_metrics.advance_width(glyph));
            // A proportional ideograph face cannot supply a dependable
            // fullwidth measure. Only compare glyphs the face contains.
            let fullwidth_probes = ['卜', '一'].map(|ch| {
                charmap
                    .map(ch)
                    .and_then(|glyph| run_metrics.advance_width(glyph))
            });
            let proportional = fullwidth_probes
                .iter()
                .flatten()
                .any(|width| (*width - nominal.unwrap_or(run.font_size)).abs() > 1.0 / 64.0);
            geometry.push(FontGeometry {
                font: run.font,
                size: run.font_size.to_bits(),
                coords: run.instance.coords.as_slice().into(),
                nominal,
                proportional,
                bounds: FastMap::default(),
            });
            geometry.len() - 1
        };
        let cached = &mut geometry[cached];
        macro_rules! ensure_metrics {
            () => {{
                if metrics.is_none() {
                    let Ok(font) = FontRef::from_index(blob.data.as_ref(), blob.index) else {
                        continue 'runs;
                    };
                    #[cfg(test)]
                    tests::FONT_REFS_CREATED.with(|count| count.set(count.get() + 1));
                    metrics = Some(font.glyph_metrics(
                        Size::new(run.font_size),
                        LocationRef::new(&run.instance.coords),
                    ));
                    #[cfg(test)]
                    tests::GLYPH_METRICS_CREATED.with(|count| count.set(count.get() + 1));
                }
                metrics.as_ref().expect("requested metrics are initialized")
            }};
        }
        let nominal_metric = cached.nominal;
        let nominal = nominal_metric.unwrap_or(run.font_size);
        let proportional = cached.proportional;
        let reliable_fullwidth_metric = nominal_metric.is_some() && !proportional;
        if proportional {
            continue;
        }
        // Synthetic emboldening and slanting keep the outline position, so
        // the glyph still classifies punctuation, but its blanks are unsafe.
        let synthetic = run.instance.embolden || run.instance.skew.is_some();
        let mut g = run.glyphs.start as usize;
        while g < run.glyphs.end as usize {
            let begin = g;
            let offset = data.glyphs.cluster[g];
            while g < run.glyphs.end as usize && data.glyphs.cluster[g] == offset {
                g += 1;
            }
            let Some(index) = start_index(offset) else {
                continue;
            };
            let p = &mut result[index];
            // Only these classes need the source scalar for quote or dot tailoring.
            if !matches!(
                p.class,
                PunctuationClass::Opening | PunctuationClass::Closing | PunctuationClass::Middle
            ) {
                continue;
            }
            let source_char = data.text[offset as usize..].chars().next().unwrap_or('\0');
            let quote_advance = if data.style.writing_mode == WritingMode::HorizontalTb
                && p.class == PunctuationClass::Closing
                && matches!(source_char, '\u{2019}' | '\u{201d}')
                && g == begin + 1
                // Pen-budget splits may place one cluster across multiple runs.
                && (begin == 0 || data.glyphs.cluster[begin - 1] != offset)
                && (g == data.glyphs.cluster.len() || data.glyphs.cluster[g] != offset)
                && reliable_fullwidth_metric
                && !run.instance.embolden
                && run.instance.skew.is_none()
            {
                // Use the selected glyph's nominal metric: shaping features
                // such as author-provided `halt` may change its advance.
                ensure_metrics!().advance_width(GlyphId::new(data.glyphs.id[begin]))
            } else {
                None
            };
            if let (Some(nominal), Some(glyph)) = (nominal_metric, quote_advance)
                && glyph < nominal - 1.0 / 64.0
            {
                p.class = PunctuationClass::Pe;
                continue;
            }
            let advance = data.glyphs.advance[begin..g]
                .iter()
                .fold(LayoutUnit::ZERO, |w, a| w.add(*a, sat));
            if (advance.to_f32() - nominal).abs() > 1.0 / 64.0 {
                continue;
            }
            // Upright vertical glyphs advance along the font's y axis, and
            // their inline offset already carries the vertical origin.
            let upright = run.orientation == crate::shape::orientation::RunOrientation::Upright;
            let mut bounds: Option<(f32, f32)> = None;
            for glyph in begin..g {
                let glyph_id = data.glyphs.id[glyph];
                let raw_bounds = if let Some(bounds) = cached.bounds.get(&glyph_id) {
                    *bounds
                } else {
                    cached.bounds(ensure_metrics!(), glyph_id)
                };
                if let Some(b) = raw_bounds {
                    let (start, end) = if upright {
                        (-b.y_max, -b.y_min)
                    } else {
                        (b.x_min, b.x_max)
                    };
                    let pen = data.glyphs.pen[glyph]
                        .sub(data.glyphs.pen[begin], sat)
                        .add(data.glyphs.offset_inline[glyph], sat);
                    let pen = if level % 2 == 1 {
                        advance.sub(pen, sat).sub(data.glyphs.advance[glyph], sat)
                    } else {
                        pen
                    }
                    .to_f32();
                    bounds = Some(bounds.map_or((pen + start, pen + end), |(l, r)| {
                        (l.min(pen + start), r.max(pen + end))
                    }));
                }
            }
            let Some((left, right)) = bounds else {
                continue;
            };
            if matches!(
                source_char,
                '\u{3001}' | '\u{3002}' | '\u{ff0c}' | '\u{ff0e}' | '\u{ff1a}' | '\u{ff1b}'
            ) {
                // Dot and colon punctuation is closing or middle punctuation
                // depending on where the glyph draws it. A glyph that fills
                // the em, such as an upright vertical colon without a `vert`
                // form, or one drawn in the trailing half takes part in
                // neither. Compare with the face metric, not the rounded
                // advance, so the class does not flip with the font size.
                // Clusters that cannot be measured keep the language class.
                let half = nominal / 2.0;
                p.class = if right <= half {
                    PunctuationClass::Closing
                } else if left < half && right - left <= half && left >= half / 2.0 {
                    PunctuationClass::Middle
                } else {
                    PunctuationClass::Other
                };
            }
            if synthetic {
                continue;
            }
            let half = advance.div_i32(2);
            match p.class {
                PunctuationClass::Opening if left >= half.to_f32() => p.left = half,
                PunctuationClass::Closing if advance.to_f32() - right >= half.to_f32() => {
                    p.right = half
                }
                PunctuationClass::Middle => {
                    let quarter = half.div_i32(2);
                    if left >= quarter.to_f32() && advance.to_f32() - right >= quarter.to_f32() {
                        p.left = quarter;
                        p.right = quarter;
                    }
                }
                _ => {}
            }
        }
    }
    result
}

pub(super) fn pair(a: Punctuation, b: Punctuation) -> (LayoutUnit, LayoutUnit) {
    use PunctuationClass as P;
    let left = if !matches!(b.trim, TextSpacingTrim::SpaceAll | TextSpacingTrim::TrimAll)
        && b.class == P::Opening
        && (matches!(a.class, P::Opening | P::Middle | P::Space | P::Ps)
            || a.class == P::Closing && a.size >= b.size)
    {
        b.left
    } else {
        LayoutUnit::ZERO
    };
    let right = if !matches!(a.trim, TextSpacingTrim::SpaceAll | TextSpacingTrim::TrimAll)
        && a.class == P::Closing
        && (matches!(b.class, P::Closing | P::Middle | P::Space | P::Pe)
            || b.class == P::Opening && b.size > a.size)
    {
        a.right
    } else {
        LayoutUnit::ZERO
    };
    (right, left)
}

#[inline]
pub(super) fn boundary(
    data: &ParagraphData,
    a: super::spacing_summary::Edge,
    b: super::spacing_summary::Edge,
    blocked: bool,
) -> (LayoutUnit, LayoutUnit) {
    // Most neighbors are ordinary letters whose pair adjustment is zero
    // either way, so decide that before consulting the spacing tree.
    let first = a.punctuation(data);
    if first.class == PunctuationClass::Other {
        return (LayoutUnit::ZERO, LayoutUnit::ZERO);
    }
    let adjustment = pair(first, b.punctuation(data));
    if adjustment == (LayoutUnit::ZERO, LayoutUnit::ZERO)
        || blocked
        || !super::spacing_summary::allowed(a, b)
        || !data
            .spacing_tree
            .unobstructed(a.box_node as usize, b.box_node as usize)
    {
        return (LayoutUnit::ZERO, LayoutUnit::ZERO);
    }
    adjustment
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EdgeAdjustment {
    pub(super) start_trim: LayoutUnit,
    pub(super) end_trim: LayoutUnit,
    pub(crate) hang_start: LayoutUnit,
    pub(super) hang_end: LayoutUnit,
    start_unit: Option<u32>,
    end_unit: Option<u32>,
}

impl EdgeAdjustment {
    /// Width taken off the line by the edges. Every component is clamped to
    /// be non-negative when computed, so an adjustment never widens a line.
    pub(super) fn removed(self, sat: &mut Saturation) -> LayoutUnit {
        self.start_trim
            .add(self.end_trim, sat)
            .add(self.hang_start, sat)
            .add(self.hang_end, sat)
    }
}

/// `options` is `None` for ruby range measurement, which never hangs: a
/// per-box `hanging` must not bypass that, since nothing reports the hang.
#[allow(clippy::too_many_arguments)]
pub(super) fn edges(
    data: &ParagraphData,
    summary: super::spacing_summary::Summary,
    flags: u8,
    last: bool,
    options: Option<&crate::style::LineOptions>,
    available: LayoutUnit,
    natural: LayoutUnit,
    sat: &mut Saturation,
) -> EdgeAdjustment {
    use crate::paragraph::BreakToken;
    let mut value = EdgeAdjustment::default();
    let ltr = data.base_level.is_multiple_of(2);
    let (first, end) = if ltr {
        (summary.first, summary.last)
    } else {
        (summary.last, summary.first)
    };
    if let Some(first) = first {
        value.start_unit = Some(first.unit);
        let p = first.punctuation(data);
        let blocked = (if ltr {
            summary.hang_before
        } else {
            summary.hang_after
        }) || !data
            .spacing_tree
            .cloned_outer_clear(first.box_node as usize, data.base_level.is_multiple_of(2));
        if !blocked {
            if p.class
                == if ltr {
                    PunctuationClass::Opening
                } else {
                    PunctuationClass::Closing
                }
                && (matches!(
                    p.trim,
                    TextSpacingTrim::TrimStart | TextSpacingTrim::TrimBoth | TextSpacingTrim::Auto
                ) || p.trim == TextSpacingTrim::SpaceFirst
                    && flags & (BreakToken::FIRST_LINE | BreakToken::AFTER_FORCED) == 0)
            {
                value.start_trim = (if ltr { p.left } else { p.right }).max(LayoutUnit::ZERO);
            }
            let hanging = options.map_or_else(HangingPunctuation::default, |o| {
                p.hanging.unwrap_or(o.hanging_punctuation)
            });
            if flags & BreakToken::FIRST_LINE != 0 && hanging.first && p.first {
                value.hang_start = p
                    .layout_advance(sat)
                    .sub(value.start_trim, sat)
                    .max(LayoutUnit::ZERO);
            }
        }
    }
    if let Some(end) = end {
        value.end_unit = Some(end.unit);
        let p = end.punctuation(data);
        let blocked = (if ltr {
            summary.hang_after
        } else {
            summary.hang_before
        }) || !data
            .spacing_tree
            .cloned_outer_clear(end.box_node as usize, !data.base_level.is_multiple_of(2));
        if !blocked {
            let need = natural
                .sub(value.start_trim, sat)
                .sub(value.hang_start, sat)
                .sub(available, sat);
            // Storage units may contain several typographic characters. Only
            // deductions on this very source character share its advance.
            let start_removed = first
                .filter(|first| first.punctuation(data).source == p.source)
                .map_or(LayoutUnit::ZERO, |_| {
                    value.start_trim.add(value.hang_start, sat)
                });
            let remaining = p
                .layout_advance(sat)
                .sub(start_removed, sat)
                .max(LayoutUnit::ZERO);
            if p.class
                == if ltr {
                    PunctuationClass::Closing
                } else {
                    PunctuationClass::Opening
                }
                && (matches!(p.trim, TextSpacingTrim::TrimBoth | TextSpacingTrim::Auto)
                    || matches!(
                        p.trim,
                        TextSpacingTrim::Normal
                            | TextSpacingTrim::TrimStart
                            | TextSpacingTrim::SpaceFirst
                    ) && need > LayoutUnit::ZERO)
            {
                value.end_trim = (if ltr { p.right } else { p.left })
                    .max(LayoutUnit::ZERO)
                    .min(remaining);
            }
            let advance = remaining.sub(value.end_trim, sat).max(LayoutUnit::ZERO);
            let hanging = options.map_or_else(HangingPunctuation::default, |o| {
                p.hanging.unwrap_or(o.hanging_punctuation)
            });
            if hanging.force_end && p.stop || last && hanging.last && p.last {
                value.hang_end = advance;
            } else if hanging.allow_end && p.stop {
                value.hang_end = need
                    .sub(value.end_trim, sat)
                    .max(LayoutUnit::ZERO)
                    .min(advance);
            }
        }
    }
    value
}

/// Keep visible tail boundaries with and without an edge blocking preserved
/// whitespace. Both include earlier closing-edge barriers and work for zero
/// advances, without rebuilding prefixes at every closer.
#[derive(Default)]
pub(super) struct HangingTail {
    visible: Option<super::spacing_summary::Summary>,
    blocked_visible: Option<super::spacing_summary::Summary>,
    obstruction: Option<bool>,
}

impl HangingTail {
    /// Observe the unit before adding it to the live spacing cursor.
    pub(super) fn observe<'a>(
        &mut self,
        data: &'a ParagraphData,
        at: usize,
        spacing: &super::spacing_summary::Cursor<'a>,
        hangs: bool,
        transparent: bool,
    ) {
        if hangs {
            self.obstruction = None;
            self.visible
                .get_or_insert_with(|| spacing.summary(Some(data)));
            if super::whitespace::preserved(data, at) {
                self.blocked_visible = None;
            } else {
                self.blocked_visible
                    .get_or_insert_with(|| spacing.summary(Some(data)));
            }
        } else if !transparent {
            self.obstruction = None;
            self.visible = None;
            self.blocked_visible = None;
        } else if let crate::analysis::units::UnitKind::Close { box_index } = data.units[at].kind
            && super::quirk::end_edge(data, box_index)
        {
            self.visible = self.blocked_visible;
        }
    }

    pub(super) fn summary(
        &mut self,
        data: &ParagraphData,
        end: usize,
    ) -> Option<super::spacing_summary::Summary> {
        // Reuse the lookahead throughout one transparent tail. Scanning the
        // remaining suffix at each PDF/PDI would otherwise be quadratic.
        if self.visible.is_some()
            && *self
                .obstruction
                .get_or_insert_with(|| super::whitespace::obstructed(data, end))
        {
            self.blocked_visible
        } else {
            self.visible
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(super) fn prepare(
    data: &ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    flags: u8,
    options: Option<&crate::style::LineOptions>,
    available: LayoutUnit,
    indent: LayoutUnit,
    sat: &mut Saturation,
) {
    let mut cursor = super::spacing_summary::Cursor::default();
    for i in start..scan.hang_start {
        super::spacing::push(data, &mut cursor, i);
    }
    scan.punctuation_edges = edges(
        data,
        cursor.summary(Some(data)),
        flags,
        last_edge(data, scan.end),
        options,
        available,
        scan.content.add(indent, sat),
        sat,
    );
    scan.content = scan.content.sub(scan.punctuation_edges.removed(sat), sat);
}

pub(super) fn apply(
    data: &ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    sat: &mut Saturation,
) {
    let e = scan.punctuation_edges;
    if e.start_trim == LayoutUnit::ZERO && e.end_trim == LayoutUnit::ZERO {
        return;
    }
    let leading = scan
        .leading
        .get_or_insert_with(|| vec![LayoutUnit::ZERO; scan.end - start]);
    for (unit, amount, at_start) in [
        (e.start_unit, e.start_trim, true),
        (e.end_unit, e.end_trim, false),
    ] {
        if let Some(unit) = unit {
            let unit = unit as usize;
            scan.widths[unit - start] = scan.widths[unit - start].sub(amount, sat);
            let reversed = data.units[unit].level % 2 != data.base_level % 2;
            if at_start != reversed {
                leading[unit - start] = leading[unit - start].sub(amount, sat);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn intrinsic(
    data: &ParagraphData,
    summary: super::spacing_summary::Summary,
    flags: u8,
    last: bool,
    options: &crate::style::LineOptions,
    natural: LayoutUnit,
    minimum: bool,
    sat: &mut Saturation,
) -> LayoutUnit {
    let adjustment = edges(
        data,
        summary,
        flags,
        last,
        Some(options),
        if minimum {
            LayoutUnit::ZERO
        } else {
            LayoutUnit::MAX
        },
        natural,
        sat,
    );
    natural.sub(adjustment.removed(sat), sat)
}

/// JLREQ expansion exclusions are independent of line-break prohibitions.
/// Source offsets also work inside an owned or compressed shaping cluster.
pub(super) fn justify_boundary(data: &ParagraphData, left: u32, right: u32) -> bool {
    use icu_properties::props::{LineBreak, Script};
    let profile = |offset: u32| {
        if data.combine_at_text(offset).is_some() {
            return ('\u{fffc}', false, false);
        }
        let ch = data.text[offset as usize..].chars().next().unwrap_or('\0');
        let item = data.items.partition_point(|i| i.text.end <= offset);
        let language = data
            .items
            .get(item)
            .and_then(|i| data.styles[i.style as usize].lang.as_deref());
        let japanese = language.map_or_else(
            || {
                matches!(
                    CodePointMapData::<Script>::new().get(ch),
                    Script::Han | Script::Hiragana | Script::Katakana
                ) || ('\u{3000}'..='\u{303f}').contains(&ch)
                    || CodePointMapData::<EastAsianWidth>::new().get(ch)
                        == EastAsianWidth::Fullwidth
            },
            |lang| {
                lang.split('-')
                    .next()
                    .is_some_and(|l| l.eq_ignore_ascii_case("ja"))
            },
        );
        // Expansion opportunities depend on the character, not the glyph, so
        // this keeps the language class even where `build` measured another.
        let protected = matches!(
            classify(ch, language),
            PunctuationClass::Opening
                | PunctuationClass::Closing
                | PunctuationClass::Middle
                | PunctuationClass::Space
                | PunctuationClass::Ps
                | PunctuationClass::Pe
        ) || CodePointMapData::<GeneralCategory>::new().get(ch)
            == GeneralCategory::DashPunctuation
            || matches!(
                ch,
                '\u{ad}' | '\'' | '"' | '！' | '？' | '‼' | '⁇' | '⁈' | '⁉'
            );
        (ch, japanese, protected)
    };
    let (a, a_japanese, a_protected) = profile(left);
    let (b, b_japanese, b_protected) = profile(right);
    if CodePointMapData::<LineBreak>::new().get(a) == LineBreak::Inseparable
        && CodePointMapData::<LineBreak>::new().get(b) == LineBreak::Inseparable
        || matches!(a, '—' | '―') && matches!(b, '—' | '―')
    {
        return false;
    }
    !(a_japanese || b_japanese) || !(a_protected || b_protected)
}

#[cfg(test)]
pub(crate) mod tests;

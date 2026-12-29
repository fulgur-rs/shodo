//! Script, style, bidi and grapheme font selection across transparent nodes.
use super::bidi::BidiAnalysis;
use super::{Item, ItemKind, whitespace::Processed};
use crate::font::{FontCluster, FontCollection, FontMatch, FontQuery};
use crate::limits::{LimitExceeded, Limits};
use crate::style::{FontFamily, FontStyle, InlineStyle, identity::shaping_compatible};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

mod ascii;
mod graphemes;
mod single;

#[cfg(test)]
std::thread_local! {
    pub(crate) static MATCH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug)]
#[cfg_attr(not(test), derive(Clone))]
pub(crate) struct Scalar {
    pub(crate) c: char,
    pub(crate) offset: u32,
    pub(crate) end: u32,
    pub(crate) item: u32,
    pub(crate) grapheme_start: bool,
}
#[cfg(test)]
std::thread_local! {
    pub(crate) static SCALAR_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Observe actual cloning (including slice::to_vec), not a reported estimate.
#[cfg(test)]
impl Clone for Scalar {
    fn clone(&self) -> Self {
        SCALAR_CLONES.with(|count| count.set(count.get() + 1));
        Self {
            c: self.c,
            offset: self.offset,
            end: self.end,
            item: self.item,
            grapheme_start: self.grapheme_start,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShapeContext {
    bytes: [u8; 20],
    len: u8,
}

impl ShapeContext {
    pub(crate) fn from_chars(chars: impl Iterator<Item = char>) -> Self {
        let mut bytes = [0; 20];
        let mut len = 0usize;
        for c in chars.take(5) {
            len += c.encode_utf8(&mut bytes[len..]).len();
        }
        Self {
            bytes,
            len: len as u8,
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len as usize])
            .expect("shape context is encoded from Unicode scalars")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ShapeItem {
    /// Hard-boundary context; substitutions may join only within this segment.
    pub(crate) segment: u32,
    pub(crate) scalars: Vec<Scalar>,
    pub(crate) end: u32,
    pub(crate) style: u32,
    pub(crate) level: u8,
    pub(crate) script: [u8; 4],
    pub(crate) font: Option<std::sync::Arc<FontMatch>>,
    pub(crate) orientation: crate::shape::orientation::RunOrientation,
    pub(crate) combine: Option<u32>,
    pub(crate) width_feature: Option<[u8; 4]>,
    pub(crate) before: ShapeContext,
    pub(crate) after: ShapeContext,
}

/// Whether an inline box boundary separates shaping. A side with a
/// percentage edge always does, whatever its resolved length, so paragraphs
/// resolved against different percentage bases shape identically.
pub(crate) fn inline_boundary_breaks_shaping(
    style: &InlineStyle,
    edges: &crate::node::InlineEdges,
    percent_sides: u8,
    start: bool,
) -> bool {
    let side = if start {
        crate::node::InlineEdgePercents::INLINE_START
    } else {
        crate::node::InlineEdgePercents::INLINE_END
    };
    let values = if start {
        [
            edges.margin.inline_start,
            edges.border.inline_start,
            edges.padding.inline_start,
        ]
    } else {
        [
            edges.margin.inline_end,
            edges.border.inline_end,
            edges.padding.inline_end,
        ]
    };
    style.vertical_align != crate::style::VerticalAlign::Baseline
        || percent_sides & side != 0
        || values.into_iter().any(|v| v != 0.0)
}

#[derive(Hash, PartialEq, Eq)]
struct QueryKey<'a> {
    families: &'a [FontFamily],
    weight: u32,
    width: u32,
    style: (u8, u32),
    language: Option<QueryLanguage<'a>>,
    synthesis: u8,
}
impl<'a> QueryKey<'a> {
    fn new(s: &'a InlineStyle) -> Self {
        let (weight, width, style) =
            FontQuery::normalized_attributes(s.font_weight, s.font_width, s.font_style);
        Self {
            families: &s.font_families,
            weight: weight.to_bits(),
            width: width.to_bits(),
            style: match style {
                FontStyle::Normal => (0, 0),
                FontStyle::Italic => (1, 0),
                FontStyle::Oblique(angle) => (2, if angle == 0.0 { 0 } else { angle.to_bits() }),
            },
            language: s.lang.as_deref().map(QueryLanguage),
            synthesis: u8::from(s.font_synthesis.weight)
                | u8::from(s.font_synthesis.style) << 1
                | u8::from(s.font_synthesis.small_caps) << 2,
        }
    }
}

/// Dense query id of each key, numbered in first-appearance order.
///
/// Keys hold caller-chosen family and language names, so a large style set
/// keeps the randomized SipHash map rather than `hashing::FastMap`. A few
/// styles (one, for a plain label) compare linearly instead, which skips
/// hashing; the quadratic scan is bounded by the limit.
fn query_ids<'a>(keys: impl ExactSizeIterator<Item = QueryKey<'a>>) -> Vec<usize> {
    const LINEAR_QUERY_STYLES: usize = 8;
    if keys.len() <= LINEAR_QUERY_STYLES {
        let mut known: Vec<QueryKey<'a>> = Vec::with_capacity(keys.len());
        keys.map(|key| {
            known.iter().position(|k| *k == key).unwrap_or_else(|| {
                known.push(key);
                known.len() - 1
            })
        })
        .collect()
    } else {
        let mut ids = HashMap::new();
        keys.map(|key| {
            let next = ids.len();
            *ids.entry(key).or_insert(next)
        })
        .collect()
    }
}

/// Match FontQuery's ASCII-only normalization without an owned lowercase copy.
#[derive(Eq)]
struct QueryLanguage<'a>(&'a str);

impl PartialEq for QueryLanguage<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(other.0)
    }
}

impl Hash for QueryLanguage<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.len().hash(state);
        // Feed blocks, not one hasher call per byte of an author-supplied tag.
        let mut folded = [0; 64];
        for chunk in self.0.as_bytes().chunks(folded.len()) {
            for (out, byte) in folded.iter_mut().zip(chunk) {
                *out = byte.to_ascii_lowercase();
            }
            state.write(&folded[..chunk.len()]);
        }
    }
}

fn after_context(scalars: &[Scalar]) -> ShapeContext {
    #[cfg(test)]
    tests::AFTER_CONTEXT_CALLS.with(|calls| calls.set(calls.get() + 1));
    ShapeContext::from_chars(scalars.iter().map(|s| s.c))
}

pub(crate) fn font_query(s: &InlineStyle) -> FontQuery {
    FontQuery {
        families: s.font_families.clone(),
        weight: s.font_weight,
        width: s.font_width,
        style: s.font_style,
        language: s.lang.clone(),
        synthesis: s.font_synthesis,
        script: *b"Latn",
        presentation: crate::font::FontPresentation::Auto,
    }
    .normalized()
}

pub(crate) fn font_selector<'a>(
    fonts: &'a FontCollection,
    query: &'a FontQuery,
) -> impl FnMut([u8; 4], &mut FontCluster<'_>) -> Option<std::sync::Arc<FontMatch>> + 'a {
    let mut select = fonts.script_matcher(query);
    move |script, cluster| {
        #[cfg(test)]
        MATCH_CALLS.with(|calls| calls.set(calls.get() + 1));
        #[cfg(test)]
        tests::record_cluster(cluster.as_str());
        if cluster.as_str().is_empty() {
            return None;
        }
        select(script, cluster)
    }
}

// Inline edges can only split shaping at the ends of this one text item.
// Keep its processed index for scalar ownership and limit accounting.
fn single_text(items: &[Item]) -> Option<(usize, &Item)> {
    let mut iter = items.iter().enumerate();
    let (index, item) = iter.find(|(_, item)| !matches!(item.kind, ItemKind::OpenInline { .. }))?;
    (matches!(item.kind, ItemKind::Text)
        && iter.all(|(_, item)| matches!(item.kind, ItemKind::CloseInline)))
    .then_some((index, item))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn itemize(
    input: &Processed,
    styles: &[InlineStyle],
    bidi: &BidiAnalysis,
    breaks: &super::breaks::BreakAnalysis,
    fonts: &FontCollection,
    mode: crate::geometry::WritingMode,
    combined: &[super::combine::CombineSpan],
    _limits: &Limits,
    ledger: &mut crate::limits::ledger::LimitsLedger,
) -> Result<Vec<ShapeItem>, LimitExceeded> {
    let starts = breaks.typographic_starts();
    if mode == crate::geometry::WritingMode::HorizontalTb
        && combined.is_empty()
        && let Some((index, item)) = single_text(&input.items)
        && item.text == (0..input.text.len() as u32)
    {
        let style = &styles[item.style as usize];
        if ascii::eligible(&input.text)
            && starts.len() == input.text.len() + 1
            && breaks.graphemes.len() == input.text.len() + 1
        {
            return ascii::runs(
                &input.text,
                (index, item),
                &font_query(style),
                bidi,
                fonts,
                ledger,
            );
        }
        // Transparent markers and authored controls can require local cuts.
        if !input.text.is_empty()
            && breaks.authored_bidi_controls.is_empty()
            && breaks.has_matching_starts()
            && breaks.graphemes.first() == Some(&0)
            && breaks.graphemes.last() == Some(&item.text.end)
        {
            return single::runs(
                &input.text,
                &breaks.graphemes,
                (index, item),
                &font_query(style),
                bidi,
                fonts,
                ledger,
            );
        }
    }

    let revert_width: Vec<_> = combined
        .iter()
        .map(|span| {
            let start = starts.partition_point(|offset| *offset < span.text.start);
            let end = starts.partition_point(|offset| *offset < span.text.end);
            end - start > 1
        })
        .collect();
    let combined_levels: Vec<_> = combined
        .iter()
        .map(|span| {
            let style = &styles[input.items[span.item as usize].style as usize];
            let level = unicode_bidi::Level::new(u8::from(
                style.direction == crate::geometry::Direction::Rtl,
            ))
            .unwrap();
            unicode_bidi::BidiInfo::new(
                &input.text[span.text.start as usize..span.text.end as usize],
                Some(level),
            )
            .levels
        })
        .collect();
    // Borrow canonical keys from the retained styles. Only a new query identity
    // needs owned family/language payloads; paint-only styles reuse that query.
    let style_queries = query_ids(styles.iter().map(QueryKey::new));
    let mut queries = Vec::new();
    for (s, &id) in styles.iter().zip(&style_queries) {
        // Ids are assigned in first-appearance order.
        if id == queries.len() {
            queries.push(font_query(s));
        }
    }
    let mut result = Vec::new();
    let mut text = String::new();
    let mut scalars = Vec::new();
    let mut style_indices = Vec::new();
    let mut compatible_styles = crate::hashing::FastMap::default();
    // Input styles may split flushes, but source offsets remain ordered across them.
    let mut grapheme_cursor = 0;
    let mut flush = |text: &mut String,
                     scalars: &mut Vec<Scalar>,
                     style_indices: &mut Vec<u32>,
                     result: &mut Vec<ShapeItem>|
     -> Result<(), LimitExceeded> {
        if scalars.is_empty() {
            return Ok(());
        }
        let segment_start = result.len();
        let scalar_scripts = super::scripts::resolve(scalars);
        let boundaries = graphemes::boundaries(scalars, breaks);
        // `text` holds exactly the scalars' characters and boundaries ascend,
        // so a running byte cursor maps scalar indices to text offsets.
        let mut cursor = (0, 0);
        let advance = |scalars: &[Scalar], (scalar, byte): &mut (usize, usize), to: usize| {
            *byte += scalars[*scalar..to]
                .iter()
                .map(|s| s.c.len_utf8())
                .sum::<usize>();
            *scalar = to;
            *byte
        };
        for window in boundaries.windows(2) {
            let scalar_start = window[0];
            let scalar_end = window[1];
            let cluster_start = advance(scalars, &mut cursor, scalar_start);
            let cluster = &text[cluster_start..advance(scalars, &mut cursor, scalar_end)];
            let mut prepared = FontCluster::new(cluster);
            let mut matched = crate::hashing::FastMap::default();
            let grapheme_offset = scalars[scalar_start].offset;
            // Paragraph grapheme cuts sit before transparent markers (isolate
            // controls of ruby bases and isolating inlines, out-of-flow
            // placeholders, authored bidi controls), so
            // after such a gap they never equal the next grapheme's first
            // scalar. Match the actual character starts instead: exactly one
            // scalar per paragraph grapheme is then flagged.
            while let Some(&cut) = starts.get(grapheme_cursor) {
                #[cfg(test)]
                tests::record_paragraph_grapheme_comparison();
                if cut >= grapheme_offset {
                    break;
                }
                grapheme_cursor += 1;
            }
            scalars[scalar_start].grapheme_start = starts.get(grapheme_cursor).is_some_and(|cut| {
                #[cfg(test)]
                tests::record_paragraph_grapheme_comparison();
                *cut == grapheme_offset
            });
            let mut part_start = scalar_start;
            while part_start < scalar_end {
                let style = style_indices[part_start];
                let mut part_end = part_start + 1;
                while part_end < scalar_end && style_indices[part_end] == style {
                    part_end += 1;
                }
                let source = &scalars[part_start];
                let combine_index = combined.partition_point(|span| span.text.end <= source.offset);
                let combine = combined.get(combine_index).and_then(|span| {
                    (span.text.start <= source.offset && source.offset < span.text.end)
                        .then_some(combine_index as u32)
                });
                let orientation = combine.map_or_else(
                    || {
                        crate::shape::orientation::resolve(
                            mode,
                            styles[style as usize].text_orientation,
                            scalars[scalar_start].c,
                        )
                    },
                    |_| crate::shape::orientation::RunOrientation::Combined,
                );
                let locale_script: icu_locale_core::subtags::Script =
                    scalar_scripts[part_start].into();
                let script: [u8; 4] = locale_script
                    .as_str()
                    .as_bytes()
                    .try_into()
                    .expect("script tag");
                let level = combine.map_or_else(
                    || bidi.levels[source.offset as usize],
                    |index| {
                        combined_levels[index as usize]
                            [(source.offset - combined[index as usize].text.start) as usize]
                            .number()
                    },
                );
                let query_id = style_queries[style as usize];
                let mut select = || font_selector(fonts, &queries[query_id])(script, &mut prepared);
                let font = if part_start == scalar_start && part_end == scalar_end {
                    // Ordinary one-style graphemes need no local cache allocation.
                    select()
                } else {
                    matched
                        .entry((query_id, script))
                        .or_insert_with(select)
                        .clone()
                };
                let end = scalars[part_end - 1].end;
                if result.len() > segment_start
                    && let Some(previous) = result.last_mut()
                    && (previous.style == style
                        || *compatible_styles
                            .entry((previous.style, style))
                            .or_insert_with(|| {
                                shaping_compatible(
                                    &styles[previous.style as usize],
                                    &styles[style as usize],
                                )
                            }))
                    && previous.level == level
                    && previous.script == script
                    && previous.font == font
                    && previous.orientation == orientation
                    && previous.combine == combine
                {
                    previous
                        .scalars
                        .extend_from_slice(&scalars[part_start..part_end]);
                    previous.end = end;
                } else {
                    ledger.shape_item(scalars[part_start].item as usize)?;
                    if result.len() > segment_start {
                        // The preceding run is now complete. Intermediate
                        // grapheme suffixes are never used by the shaper.
                        result.last_mut().unwrap().after = after_context(&scalars[part_start..]);
                    }
                    result.push(ShapeItem {
                        segment: segment_start as u32,
                        scalars: scalars[part_start..part_end].to_vec(),
                        end,
                        style,
                        level,
                        script,
                        font,
                        orientation,
                        combine,
                        width_feature: None,
                        before: ShapeContext::from_chars(
                            scalars[part_start.saturating_sub(5)..part_start]
                                .iter()
                                .map(|s| s.c),
                        ),
                        after: ShapeContext::default(),
                    });
                }
                part_start = part_end;
            }
        }
        // The final run has no following context inside this hard segment.
        result.last_mut().unwrap().after = after_context(&[]);
        text.clear();
        scalars.clear();
        style_indices.clear();
        Ok(())
    };
    let mut close_boundaries = Vec::new();
    let mut active_combine = None;
    for (index, item) in input.items.iter().enumerate() {
        match item.kind {
            ItemKind::Text => {
                let mut chars = input.text[item.text.start as usize..item.text.end as usize]
                    .char_indices()
                    .peekable();
                while let Some((at, c)) = chars.next() {
                    let offset = item.text.start + at as u32;
                    let ci = combined.partition_point(|span| span.text.end <= offset);
                    let combine = combined
                        .get(ci)
                        .and_then(|span| (span.text.start <= offset).then_some(ci));
                    if combine != active_combine {
                        // The horizontal composition is a shaping isolate on
                        // both edges. Context must not join neighboring Arabic.
                        flush(&mut text, &mut scalars, &mut style_indices, &mut result)?;
                        active_combine = combine;
                    }
                    let origin_index = input
                        .width_origins
                        .partition_point(|origin| origin.text.end <= offset);
                    let origin = input.width_origins.get(origin_index).filter(|origin| {
                        origin.text.start == offset
                            && combined
                                .get(ci)
                                .is_some_and(|span| span.text.start <= offset && revert_width[ci])
                    });
                    if let Some(origin) = origin {
                        let mapped: Vec<_> = input.text
                            [origin.text.start as usize..origin.text.end as usize]
                            .char_indices()
                            .collect();
                        let source: Vec<_> = origin.before_width.chars().collect();
                        for (part, c) in source.iter().copied().enumerate() {
                            let (offset, end) = if mapped.len() == source.len() {
                                let (at, mapped_c) = mapped[part];
                                let offset = origin.text.start + at as u32;
                                (offset, offset + mapped_c.len_utf8() as u32)
                            } else {
                                (origin.text.start, origin.text.end)
                            };
                            let (forms, count) = super::width::narrow(c);
                            for c in forms.into_iter().take(count) {
                                text.push(c);
                                scalars.push(Scalar {
                                    c,
                                    offset,
                                    end,
                                    item: index as u32,
                                    grapheme_start: false,
                                });
                                style_indices.push(item.style);
                            }
                        }
                        while chars
                            .peek()
                            .is_some_and(|(at, _)| item.text.start + (*at as u32) < origin.text.end)
                        {
                            chars.next();
                        }
                    } else {
                        let end = offset + c.len_utf8() as u32;
                        let revert = combine.is_some_and(|i| revert_width[i]);
                        // A decomposed voiced mark follows a narrowed Katakana
                        // base. Leave marks on unrelated scripts unchanged.
                        let narrow_mark = !matches!(c, '\u{3099}' | '\u{309a}')
                            || scalars
                                .last()
                                .is_some_and(|s| matches!(s.c, '\u{ff66}'..='\u{ff9d}'));
                        let (forms, count) = if revert && narrow_mark {
                            super::width::narrow(c)
                        } else {
                            ([c, '\0'], 1)
                        };
                        for c in forms.into_iter().take(count) {
                            text.push(c);
                            scalars.push(Scalar {
                                c,
                                offset,
                                end,
                                item: index as u32,
                                grapheme_start: false,
                            });
                            style_indices.push(item.style);
                        }
                    }
                }
            }
            ItemKind::OpenInline {
                edges,
                percent_sides,
            } => {
                let style = &styles[item.style as usize];
                close_boundaries.push(inline_boundary_breaks_shaping(
                    style,
                    &edges,
                    percent_sides,
                    false,
                ));
                if inline_boundary_breaks_shaping(style, &edges, percent_sides, true) {
                    flush(&mut text, &mut scalars, &mut style_indices, &mut result)?;
                }
            }
            ItemKind::CloseInline => {
                if close_boundaries.pop().unwrap_or(false) {
                    flush(&mut text, &mut scalars, &mut style_indices, &mut result)?;
                }
            }
            ItemKind::OutOfFlow { .. } => {}
            _ => flush(&mut text, &mut scalars, &mut style_indices, &mut result)?,
        }
    }
    flush(&mut text, &mut scalars, &mut style_indices, &mut result)?;
    Ok(result)
}

#[cfg(test)]
mod tests;

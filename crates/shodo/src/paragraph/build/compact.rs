//! Immutable storage for one short, untransformed horizontal text node.
//! All optional work happens before admission or can be derived from the
//! retained records. No context, neighboring paragraph or font query is
//! needed to reconstruct the full dataset.
use super::*;
use crate::LayoutContext;
use crate::analysis::{
    bidi, breaks,
    itemize::{self, Scalar},
    scripts,
};
use crate::font::{FontCluster, FontMatch, FontQuery};
use crate::geometry::LayoutUnit;
use crate::line::{
    autospace,
    font_metrics::{self, StyleMetrics},
    punctuation,
};
use crate::node::TextSource;
use crate::shape::compact::{self as shape, Glyph};
use crate::style::{
    Hyphens, LineBreak, OverflowWrap, TextTransform, UnicodeBidi, WhiteSpaceCollapse, WordBreak,
    WordSpaceTransform,
};
use icu_properties::{CodePointMapData, props};
use std::sync::{OnceLock, Weak};

mod expand;
mod storage;
pub(crate) use shape::{UNSAFE_BREAK, UNSAFE_CONCAT};
use storage::{Cluster, Clusters, Runs, Text};

/// Bounds speculation on a failed candidate and lets a glyph refer to
/// any cluster in this paragraph with a single byte.
pub(crate) const MAX_BYTES: usize = u8::MAX as usize + 1;

#[derive(Clone, Debug)]
pub(super) struct Root {
    query: FontQuery,
    features: Arc<[harfrust::Feature]>,
}

#[derive(Debug, Default)]
pub(crate) struct Scratch {
    scalars: Vec<Scalar>,
    scripts: Vec<props::Script>,
    // Match the two styles in SharedInputs. Expired slots keep only
    // the Arc allocations, and explicit context shrink releases both.
    roots: [Weak<ResolvedRoot>; 2],
}

/// Immutable style data only. There is no paragraph or shaping output
/// reachable through the root. Scratch holds only weak references.
pub(crate) struct ResolvedRoot {
    pub(crate) fonts: FontCollection,
    pub(crate) generations: (u64, Option<u64>),
    pub(crate) font_layer: WeakFontLayer,
    pub(crate) style: Arc<ParagraphStyle>,
    pub(crate) styles: Arc<Vec<InlineStyle>>,
    pub(crate) limits: Arc<Limits>,
    pub(crate) metrics: StyleMetrics,
    pub(crate) font_extents: (f32, f32),
    pub(crate) line_extents: (f32, f32),
}

impl ResolvedRoot {
    fn get(
        cx: &mut LayoutContext,
        fonts: &FontCollection,
        generations: (u64, Option<u64>),
        style: &Arc<ParagraphStyle>,
        styles: &Arc<Vec<InlineStyle>>,
        limits: &Limits,
    ) -> Option<Arc<Self>> {
        let limits = cx.paragraph_inputs.limits(limits);
        let slots = &mut cx.compact.roots;
        for (i, entry) in slots.iter().enumerate() {
            if let Some(root) = entry.upgrade()
                && Arc::ptr_eq(&root.style, style)
                && Arc::ptr_eq(&root.styles, styles)
                && Arc::ptr_eq(&root.limits, &limits)
                && root.font_layer.id() == fonts.layer_id()
                && root.generations == generations
            {
                slots.swap(0, i);
                return Some(root);
            }
        }
        let mut warnings = WarningSink::new(limits.max_warnings);
        let metrics =
            font_metrics::resolve_root(&mut cx.style_metrics, fonts, &style.root, &mut warnings);
        if !warnings.pristine() || fonts.generations() != generations {
            return None;
        }
        let root = Arc::new(Self {
            fonts: fonts.clone(),
            generations,
            font_layer: fonts.layer_handle(),
            style: style.clone(),
            styles: styles.clone(),
            limits,
            metrics,
            font_extents: metrics.ascent_descent(false),
            line_extents: crate::line::metrics::extents(
                &style.root,
                metrics.metrics,
                metrics.vertical_metrics,
                false,
            ),
        });
        slots.swap(0, 1);
        slots[0] = Arc::downgrade(&root);
        Some(root)
    }
}

pub(crate) struct CompactParagraph {
    pub(crate) id: u64,
    pub(crate) root: Arc<ResolvedRoot>,
    pub(crate) text: Text,
    pub(crate) source: TextSource,
    pub(crate) mapping_enabled: bool,
    face: Arc<FontMatch>,
    pub(crate) runs: Runs,
    pub(crate) glyphs: Box<[Glyph]>,
    pub(crate) offsets: Box<[(u32, [LayoutUnit; 2])]>,
    pub(crate) clusters: Clusters,
    pub(crate) autospace: LayoutUnit,
    pub(crate) total_advance: LayoutUnit,
    pub(crate) visible_advance: LayoutUnit,
    pub(crate) any_unsafe: bool,
    pub(crate) has_breaks: bool,
    mapping: OnceLock<Box<OffsetMapping>>,
    full: OnceLock<Arc<ParagraphData>>,
}

// Breaks, spaces and optional gaps belong to the preceding cluster.
pub(crate) const SPACE: u8 = 4;
pub(crate) const ALLOWED: u8 = 8;
pub(crate) const AUTOSPACE: u8 = 16;

impl CompactParagraph {
    pub(crate) fn source_at(&self, node: NodeId, byte: u32) -> TextSource {
        match self.source {
            TextSource::Dom { offset, .. } => TextSource::Dom {
                node,
                offset: offset.saturating_add(byte),
            },
            TextSource::Generated { .. } => TextSource::Generated { node },
        }
    }

    pub(crate) fn cluster(&self, i: usize) -> Cluster {
        self.clusters.at(&self.glyphs, i)
    }

    pub(crate) fn glyph_index(&self, i: usize) -> u32 {
        if i < self.clusters.len() {
            self.cluster(i).first.into()
        } else {
            self.glyphs.len() as u32
        }
    }

    pub(crate) fn byte(&self, i: usize) -> u32 {
        self.glyphs
            .get(self.glyph_index(i) as usize)
            .map_or(self.text.len() as u32, |g| g.cluster.into())
    }

    pub(crate) fn mapping(&self) -> &OffsetMapping {
        self.mapping
            .get_or_init(|| Box::new(OffsetMapping::single(self.source, self.text.len() as u32)))
    }
}

impl Root {
    pub(super) fn new(p: &ParagraphStyle, limits: &Limits, warnings: &WarningSink) -> Option<Self> {
        let s = &p.root;
        if !warnings.pristine()
            || p.first_line.is_some()
            || p.writing_mode != WritingMode::HorizontalTb
            || p.direction != Direction::Ltr
            || p.unicode_bidi_plaintext
            || p.line_height_quirk
            || s.direction != Direction::Ltr
            || s.unicode_bidi != UnicodeBidi::Normal
            || s.white_space_collapse != WhiteSpaceCollapse::Collapse
            || s.text_transform != TextTransform::None
            || s.word_space_transform != WordSpaceTransform::None
            || !matches!(s.line_break, LineBreak::Auto | LineBreak::Normal)
            || s.word_break != WordBreak::Normal
            || s.overflow_wrap != OverflowWrap::Normal
            || s.hyphens == Hyphens::Auto
            || s.letter_spacing != 0.0
            || s.word_spacing != 0.0
            || s.word_spacing_percent != 0.0
            || s.text_emphasis.is_some()
            || s.hanging_punctuation
                .is_some_and(|h| h != Default::default())
            || autospace::french_punctuation(s)
        {
            return None;
        }
        if limits.max_styles == Some(0) {
            return None;
        }
        // The optional cache retains copies beyond the sanitized root and table.
        // Fall back to ordinary analysis if only the original styles fit.
        if let Some(limit) = limits.max_style_bytes {
            use crate::style::memory;
            let bytes = memory::paragraph(p)
                .saturating_add(memory::inline(s))
                .saturating_add(memory::font_query(s))
                .saturating_add(shape::feature_bytes(s));
            if bytes > limit {
                return None;
            }
        }
        Some(Self {
            query: itemize::font_query(s),
            features: shape::features(s),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
        &self,
        style: &Arc<ParagraphStyle>,
        styles: &Arc<Vec<InlineStyle>>,
        limits: &Limits,
        source: TextSource,
        text: &str,
        mapping_enabled: bool,
        cx: &mut LayoutContext,
        fonts: &FontCollection,
    ) -> Option<CompactParagraph> {
        let bytes = text.len() as u64;
        // Single processed item, <= bytes shaping inputs, no boxes, no
        // transforms, one identity source span and an optional mapping.
        // Defer to the full ledger for tight limits (including error order).
        debug_assert!((1..=MAX_BYTES).contains(&text.len()));
        if limits.max_mapping_bytes.is_some_and(|n| {
            let mapping = if mapping_enabled {
                OffsetMapping::single_cost(source)
            } else {
                0
            };
            n < crate::mapping::TRANSFORM_SPAN_BYTES + mapping
        }) || limits
            .max_analysis_bytes
            .is_some_and(|n| n < super::analysis_cost::single_bound(bytes))
            || limits.max_items.is_some_and(|n| n < bytes + 1)
            || limits.max_shaping_run_bytes.is_some_and(|n| n < bytes)
            || limits.max_reshape_window_bytes.is_some_and(|n| n < bytes)
        {
            return None;
        }
        let s = &style.root;
        let facts = cx.compact.scan(text, s)?;
        if limits
            .max_shaped_glyphs
            .is_some_and(|n| n < facts.count as u64)
        {
            return None;
        }
        cx.bound_shaping_scratch(limits);
        let scratch = std::mem::take(&mut cx.compact);
        let generations = fonts.generations();
        let result = self.shape(&scratch, &facts, text, s, limits, cx, fonts);
        cx.compact = scratch;
        cx.bound_shaping_scratch(limits);
        let (face, runs, mut output) = result?;
        let root = ResolvedRoot::get(cx, fonts, generations, style, styles, limits)?;
        if root.metrics.font != face.id || fonts.generations() != generations {
            return None;
        }
        let mut sat = Saturation::default();
        let autospace = LayoutUnit::from_f32_round(root.metrics.ic * 0.125, &mut sat);
        let mut clusters = Clusters::new(facts.count, output.glyphs.len())?;
        let mut glyph = 0;
        let mut run = 0;
        let mut any_unsafe = false;
        let mut has_gap = false;
        let mut total = LayoutUnit::ZERO;
        let mut prev = autospace::Class::Other;
        let chinese = autospace::chinese(s.lang.as_deref());
        for (i, scalar) in cx
            .compact
            .scalars
            .iter()
            .filter(|v| v.grapheme_start)
            .enumerate()
        {
            let first = glyph;
            let mut advance = LayoutUnit::ZERO;
            let mut flags = 0;
            while let Some(g) = output.glyphs.get_mut(glyph)
                && u32::from(g.cluster) == scalar.offset
            {
                g.ordinal = i as u8;
                flags |= g.flags;
                advance = advance.add(g.advance, &mut sat);
                glyph += 1;
            }
            // A missing start means a ligature/shared cluster. Multiple
            // glyphs *at* the same start (e.g. a base and mark) are fine.
            if first == glyph {
                return None;
            }
            if first == runs[run].glyphs.end as usize {
                run += 1;
            }
            any_unsafe |= flags & (UNSAFE_BREAK | UNSAFE_CONCAT) != 0;
            if scalar.c == ' ' {
                flags |= SPACE;
            }
            if !facts.ascii {
                let class = autospace::classify(
                    scalar.c,
                    CodePointMapData::<props::GeneralCategory>::new().get(scalar.c),
                    style.writing_mode,
                    s.text_orientation,
                    chinese,
                );
                if autospace::inter_script(prev, class, s.text_autospace) {
                    clusters.flag(&mut output.glyphs, i.checked_sub(1)?, AUTOSPACE);
                    has_gap = true;
                    total = total.add(autospace, &mut sat);
                }
                prev = class;
            }
            total = total.add(advance, &mut sat);
            clusters.put(
                &mut output.glyphs,
                i,
                Cluster {
                    first: first.try_into().ok()?,
                    run: run as u8,
                    flags,
                    advance,
                },
            )?;
        }
        if glyph != output.glyphs.len()
            || !sat.is_clean()
            || total.raw() > crate::shape::RUN_PEN_LIMIT
        {
            return None;
        }
        // Two disjoint edges can be live at once. Even the shaper's
        // maximum expansion has to fit without a budget split.
        if any_unsafe
            && limits
                .max_shaped_glyphs
                .is_some_and(|n| n < 2 * crate::shape::expansion_ceiling(text.len()))
        {
            return None;
        }
        let mut has_breaks = false;
        let mut next = 1;
        breaks::simple_breaks(text, s, |at| {
            while next < clusters.len() {
                let c = clusters.at(&output.glyphs, next);
                let offset = u32::from(output.glyphs[c.first as usize].cluster);
                if offset >= at {
                    if offset == at {
                        clusters.flag(&mut output.glyphs, next - 1, ALLOWED);
                        has_breaks = true;
                    }
                    break;
                }
                next += 1;
            }
        });
        Some(CompactParagraph {
            id: NEXT_PARAGRAPH_ID.fetch_add(1, Ordering::Relaxed),
            root,
            text: text.into(),
            source,
            mapping_enabled,
            face,
            runs,
            glyphs: output.glyphs.into_boxed_slice(),
            offsets: output.offsets.into_boxed_slice(),
            clusters,
            autospace: if has_gap { autospace } else { LayoutUnit::ZERO },
            total_advance: total,
            visible_advance: total,
            any_unsafe,
            has_breaks,
            mapping: OnceLock::new(),
            full: OnceLock::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn shape(
        &self,
        scratch: &Scratch,
        facts: &TextFacts,
        text: &str,
        s: &InlineStyle,
        limits: &Limits,
        cx: &mut LayoutContext,
        fonts: &FontCollection,
    ) -> Option<(Arc<FontMatch>, Runs, shape::Output)> {
        let mut select = itemize::font_selector(fonts, &self.query);
        let mut face = None;
        let mut output = shape::Output {
            glyphs: Vec::with_capacity(facts.count),
            offsets: Vec::new(),
        };
        // Emit earlier runs only when another script follows. The last
        // run can go straight into the paragraph if it was the only one.
        let mut runs = Vec::new();
        let mut emit = |face: &Arc<FontMatch>, script, range, index| {
            let remaining = limits
                .max_shaped_glyphs
                .unwrap_or(u64::MAX)
                .checked_sub(output.glyphs.len() as u64)?;
            let mut run =
                shape::prepare(cx, fonts, face, s, script, &self.features, range, remaining)?;
            let start = output.glyphs.len();
            shape::shape(cx, fonts, &run, text, run.text.clone(), |buffer, scale| {
                if buffer.is_empty()
                    || buffer.len() as u64 > remaining
                    || start + buffer.len() > u16::MAX as usize
                {
                    return None;
                }
                output.append(buffer, scale)
            })?;
            run.glyphs = start as u32..output.glyphs.len() as u32;
            run.shaping_input = index;
            Some(run)
        };
        let mut start = 0;
        let mut script = *b"Latn";
        let mut cursor = 0;
        while let Some(scalar) = scratch.scalars.get(cursor) {
            let first = cursor;
            cursor += 1;
            while scratch
                .scalars
                .get(cursor)
                .is_some_and(|v| !v.grapheme_start)
            {
                cursor += 1;
            }
            let at = scalar.offset;
            let end = scratch.scalars[cursor - 1].end;
            let tag = if facts.ascii {
                *b"Latn"
            } else {
                let locale: icu_locale_core::subtags::Script = scratch.scripts[first].into();
                locale.as_str().as_bytes().try_into().ok()?
            };
            let mut cluster = FontCluster::new(&text[at as usize..end as usize]);
            let found = select(tag, &mut cluster)?;
            if let Some(previous) = &face {
                if *previous != found {
                    return None;
                }
                if tag != script {
                    runs.push(emit(previous, script, start..at, runs.len() as u32)?);
                    start = at;
                }
            } else {
                face = Some(found);
            }
            script = tag;
        }
        let face = face?;
        let last = emit(&face, script, start..text.len() as u32, runs.len() as u32)?;
        let runs = if runs.is_empty() {
            Runs::One(last)
        } else {
            runs.push(last);
            Runs::Many(runs.into_boxed_slice())
        };
        Some((face, runs, output))
    }
}

struct TextFacts {
    ascii: bool,
    count: usize,
}

impl Scratch {
    /// Fuse identity whitespace processing, scalar extraction and the
    /// eligibility checks. ICU handles the first non-trivial grapheme.
    fn scan(&mut self, text: &str, style: &InlineStyle) -> Option<TextFacts> {
        let mut space = true;
        let mut ascii = true;
        let mut simple = true;
        self.scalars.clear();
        for (i, c) in text.char_indices() {
            if c == ' ' {
                if space {
                    return None;
                }
                space = true;
            } else {
                space = false;
                if c.is_ascii() {
                    if c.is_ascii_control() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}') {
                        return None;
                    }
                } else {
                    ascii = false;
                    if c.is_whitespace()
                        || c.is_control()
                        || crate::unicode::default_ignorable(c)
                        || crate::unicode::bidi_control(c)
                        || bidi::classify(c) != bidi::BidiPlan::SingleLtr
                        || CodePointMapData::<props::LineBreak>::new().get(c)
                            == props::LineBreak::ComplexContext
                        || punctuation::classify(c, style.lang.as_deref())
                            != punctuation::PunctuationClass::Other
                    {
                        return None;
                    }
                    simple &= CodePointMapData::<props::GraphemeClusterBreak>::new().get(c)
                        == props::GraphemeClusterBreak::Other;
                }
            }
            self.scalars.push(Scalar {
                c,
                offset: i as u32,
                end: (i + c.len_utf8()) as u32,
                item: 0,
                grapheme_start: true,
            });
        }
        if space {
            return None;
        }
        let mut count = self.scalars.len();
        if !simple {
            let mut cuts = breaks::icu_graphemes(text).peekable();
            let mut after_space = false;
            for scalar in &mut self.scalars {
                scalar.grapheme_start = cuts.next_if_eq(&(scalar.offset as usize)).is_some();
                if !scalar.grapheme_start {
                    if after_space || scalar.c == ' ' {
                        return None;
                    }
                    count -= 1;
                }
                after_space = scalar.c == ' ';
            }
        }
        if !ascii {
            scripts::resolve_into(&self.scalars, &mut self.scripts);
        }
        Some(TextFacts { ascii, count })
    }
}

#[cfg(test)]
mod tests;

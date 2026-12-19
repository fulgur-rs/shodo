//! Whole-IFC segmentation with CSS tailoring and explicit emergency breaks.
use crate::analysis::phrase;
use crate::analysis::units::BreakClass;
use crate::analysis::whitespace::Processed;
use crate::analysis::{Item, ItemKind};
use crate::limits::{WarningKind, WarningSink};
use crate::style::{
    Hyphens, InlineStyle, LineBreak, OverflowWrap, TextWrapMode, WhiteSpaceCollapse, WordBreak,
};
use icu_locale_core::LanguageIdentifier;
use icu_properties::{CodePointMapData, CodePointSetData, props};
use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness, LineBreakWordOption};
use icu_segmenter::{GraphemeClusterSegmenter, LineSegmenter, LineSegmenterBorrowed};
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::OnceLock;

/// A projection can create at most one span and authored-control offset per
/// scalar. Keep private producer representation sizes next to the producer.
pub(crate) const PROJECTION_SCALAR_BYTES: u64 =
    (std::mem::size_of::<ProjectionSpan>() + std::mem::size_of::<u32>()) as u64;
pub(crate) const PROFILE_BYTES: u64 = std::mem::size_of::<Profile>() as u64;

#[cfg(test)]
std::thread_local! {
    pub(crate) static SOURCE_CUT_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A soft line-break opportunity after CSS and Unicode line-break analysis.
/// Mandatory breaks are not passed to a caller override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftBreakOpportunity {
    /// No ordinary soft break is available.
    Prohibited,
    /// An ordinary soft break is available.
    Allowed,
    /// A break is available only when an unbreakable run overflows.
    Emergency,
    /// A break is available with a visible hyphen.
    Hyphen,
}

/// Input to a caller's line-break override during paragraph construction.
/// `offset` is a UTF-8 byte boundary in `text`, after whitespace processing
/// and text transformation. The text can contain inserted bidi controls.
#[derive(Clone, Copy, Debug)]
pub struct LineBreakContext<'a> {
    /// Processed paragraph text. Inserted bidi controls may be present.
    pub text: &'a str,
    /// UTF-8 byte boundary in `text` immediately after the preceding content.
    pub offset: usize,
    /// The standard opportunity at this boundary.
    pub standard: SoftBreakOpportunity,
    /// The U+FFFC characters in `text` that stand for out-of-flow boxes
    /// rather than atomic inlines.
    out_of_flow: OutOfFlowStarts<'a>,
}

/// Where the out-of-flow boxes of a context start: the paragraph's items, or
/// caller-supplied byte offsets.
#[derive(Clone, Copy, Debug)]
enum OutOfFlowStarts<'a> {
    Items(&'a [Item]),
    Offsets(&'a [usize]),
}

impl<'a> LineBreakContext<'a> {
    /// A context for `offset` in `text` with no out-of-flow boxes, as an
    /// override sees it in a paragraph without floats or positioned boxes.
    pub fn new(text: &'a str, offset: usize, standard: SoftBreakOpportunity) -> Self {
        Self {
            text,
            offset,
            standard,
            out_of_flow: OutOfFlowStarts::Offsets(&[]),
        }
    }

    /// The same context where the characters starting at the byte offsets
    /// `starts` stand for out-of-flow boxes. `starts` must be in ascending
    /// order.
    pub fn with_out_of_flow(self, starts: &'a [usize]) -> Self {
        debug_assert!(starts.is_sorted(), "out-of-flow starts must be sorted");
        Self {
            out_of_flow: OutOfFlowStarts::Offsets(starts),
            ..self
        }
    }

    /// Whether the character starting at byte `offset` of `text` stands for
    /// an out-of-flow box (a float or an absolutely positioned box). Both
    /// those boxes and atomic inlines appear as U+FFFC in `text`, but only
    /// atomic inlines take part in line breaking; out-of-flow boxes are
    /// transparent to it.
    pub fn is_out_of_flow(&self, offset: usize) -> bool {
        match self.out_of_flow {
            OutOfFlowStarts::Offsets(starts) => starts.binary_search(&offset).is_ok(),
            // Items are in text order, so their starts ascend.
            OutOfFlowStarts::Items(items) => {
                let first = items.partition_point(|item| (item.text.start as usize) < offset);
                items[first..]
                    .iter()
                    .take_while(|item| item.text.start as usize == offset)
                    .any(|item| matches!(item.kind, ItemKind::OutOfFlow { .. }))
            }
        }
    }
}

/// Caller decision for an eligible soft boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineBreakOverride {
    /// Preserve the standard Unicode/CSS opportunity, including hyphenation.
    UseStandard,
    /// Allow an ordinary soft break here, without an inserted hyphen.
    Allow,
    /// Forbid this soft break, including an emergency or hyphen opportunity.
    Prohibit,
}

pub(crate) type OverrideCallback =
    dyn for<'a> Fn(LineBreakContext<'a>) -> LineBreakOverride + Send + Sync;

#[derive(Clone, Copy, Debug)]
pub(crate) struct BreakOpportunity {
    pub(crate) offset: u32,
    pub(crate) class: BreakClass,
    pub(crate) min_content: bool,
}

#[derive(Clone)]
pub(crate) struct BreakAnalysis {
    pub(crate) graphemes: Vec<u32>,
    /// Actual character starts after transparent bidi controls. Break cuts
    /// intentionally stay before those controls for source consumption.
    pub(crate) typographic_starts: Vec<u32>,
    /// Authored controls omitted from projection but retained in shaping text.
    pub(crate) authored_bidi_controls: Vec<u32>,
    pub(crate) caret_cuts: Vec<u32>,
    pub(crate) opportunities: Vec<BreakOpportunity>,
}

impl BreakAnalysis {
    pub(crate) fn at(&self, offset: u32) -> BreakOpportunity {
        self.opportunities
            .binary_search_by_key(&offset, |o| o.offset)
            .ok()
            .map_or(
                BreakOpportunity {
                    offset,
                    class: BreakClass::Prohibited,
                    min_content: false,
                },
                |i| self.opportunities[i],
            )
    }

    /// Materialize the callback before building units, so all layout and
    /// intrinsic-width paths observe the same opportunities.
    pub(crate) fn apply_override(
        &mut self,
        input: &Processed,
        styles: &[InlineStyle],
        combine_spans: &[super::combine::CombineSpan],
        callback: &OverrideCallback,
    ) {
        let end = self.graphemes.last().copied().unwrap_or(0);
        for opportunity in &mut self.opportunities {
            let offset = opportunity.offset;
            if offset == 0 || offset == end || opportunity.class == BreakClass::Mandatory {
                continue;
            }
            let Some(item) = item_before(&input.items, offset) else {
                continue;
            };
            if styles[item.style as usize].text_wrap_mode == TextWrapMode::NoWrap {
                continue;
            }
            let indivisible = input
                .indivisible
                .partition_point(|range| range.end <= offset);
            if input
                .indivisible
                .get(indivisible)
                .is_some_and(|range| range.start < offset)
            {
                continue;
            }
            let combined = combine_spans.partition_point(|span| span.text.end <= offset);
            if combine_spans
                .get(combined)
                .is_some_and(|span| span.text.start < offset)
            {
                continue;
            }
            let standard = match opportunity.class {
                BreakClass::Prohibited => SoftBreakOpportunity::Prohibited,
                BreakClass::Allowed => SoftBreakOpportunity::Allowed,
                BreakClass::Emergency | BreakClass::Fallback => SoftBreakOpportunity::Emergency,
                BreakClass::Hyphen => SoftBreakOpportunity::Hyphen,
                BreakClass::Mandatory => unreachable!(),
            };
            match callback(LineBreakContext {
                out_of_flow: OutOfFlowStarts::Items(&input.items),
                ..LineBreakContext::new(&input.text, offset as usize, standard)
            }) {
                LineBreakOverride::UseStandard => {}
                LineBreakOverride::Allow => {
                    opportunity.class = BreakClass::Allowed;
                    opportunity.min_content = true;
                }
                LineBreakOverride::Prohibit => {
                    opportunity.class = BreakClass::Prohibited;
                    opportunity.min_content = false;
                }
            }
        }
    }
}

struct ProjectionSpan {
    original: Range<u32>,
    projected: Range<u32>,
}
struct Projection {
    text: String,
    spans: Vec<ProjectionSpan>,
    authored_bidi_controls: Vec<u32>,
}
impl Projection {
    fn new(input: &Processed) -> Self {
        let mut p = Self {
            text: String::new(),
            spans: Vec::new(),
            authored_bidi_controls: Vec::new(),
        };
        let bidi_control = CodePointSetData::new::<props::BidiControl>();
        for item in &input.items {
            if matches!(
                item.kind,
                ItemKind::OutOfFlow { .. } | ItemKind::BidiControl
            ) {
                continue;
            }
            for (i, c) in
                input.text[item.text.start as usize..item.text.end as usize].char_indices()
            {
                if bidi_control.contains(c) {
                    if matches!(item.kind, ItemKind::Text) {
                        p.authored_bidi_controls.push(item.text.start + i as u32);
                    }
                    continue;
                }
                let original = item.text.start + i as u32;
                let begin = p.text.len() as u32;
                p.text.push(c);
                let next = ProjectionSpan {
                    original: original..original + c.len_utf8() as u32,
                    projected: begin..p.text.len() as u32,
                };
                if let Some(last) = p.spans.last_mut()
                    && last.original.end == next.original.start
                    && last.projected.end == next.projected.start
                {
                    last.original.end = next.original.end;
                    last.projected.end = next.projected.end;
                } else {
                    p.spans.push(next);
                }
            }
        }
        p
    }
    // A break before a transparent marker belongs to the preceding content.
    fn upstream(&self, offset: usize) -> u32 {
        let index = self
            .spans
            .partition_point(|s| s.projected.end < offset as u32);
        self.upstream_at(index, offset)
    }
    /// `upstream` for ascending offsets: `cursor` is the span index of the
    /// previous call (start at 0). Projected ends strictly ascend.
    fn upstream_from(&self, cursor: &mut usize, offset: usize) -> u32 {
        while self
            .spans
            .get(*cursor)
            .is_some_and(|s| s.projected.end < offset as u32)
        {
            *cursor += 1;
        }
        self.upstream_at(*cursor, offset)
    }
    fn upstream_at(&self, index: usize, offset: usize) -> u32 {
        self.spans
            .get(index)
            .map_or(0, |s| s.original.start + offset as u32 - s.projected.start)
    }
}

/// Common input grapheme cuts include the transparent-marker gap at a cut.
/// A transform can consume a combining scalar beyond such a marker; only
/// these source cuts may switch from the alternate to the normal text set.
pub(crate) fn source_cursor_ranges(input: &Processed) -> Vec<std::ops::RangeInclusive<u32>> {
    #[cfg(test)]
    SOURCE_CUT_PASSES.with(|n| n.set(n.get() + 1));
    let projection = Projection::new(input);
    GraphemeClusterSegmenter::new()
        .segment_str(&projection.text)
        .map(|offset| {
            let before = if offset == 0 {
                0
            } else {
                projection.upstream(offset)
            };
            let index = projection
                .spans
                .partition_point(|s| s.projected.end <= offset as u32);
            let after = projection
                .spans
                .get(index)
                .map_or(input.text.len() as u32, |s| {
                    s.original.start + offset as u32 - s.projected.start
                });
            before..=after
        })
        .collect()
}

// At most 5*4*2=40 active profiles can each run a segmenter pass (two for
// phrases), independently of the number of distinct inline styles. Manual
// uses ICU's normal word option but needs its own post-filtering profile.
// Japanese `auto-phrase` is its own profile; in other languages it breaks
// like `normal`, as in browsers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Profile {
    strict: u8,
    word: u8,
    ja_zh: bool,
}
impl Profile {
    fn new(s: &InlineStyle) -> Self {
        let lang = s
            .lang
            .as_deref()
            .unwrap_or("")
            .split('-')
            .next()
            .unwrap_or("");
        let ja = lang.eq_ignore_ascii_case("ja");
        Self {
            strict: match s.line_break {
                LineBreak::Auto | LineBreak::Normal => 0,
                LineBreak::Loose => 1,
                LineBreak::Strict => 2,
                LineBreak::Anywhere => 3,
            },
            word: match s.word_break {
                WordBreak::AutoPhrase if ja => PHRASE,
                WordBreak::Normal | WordBreak::AutoPhrase | WordBreak::BreakWord => 0,
                WordBreak::BreakAll => 1,
                WordBreak::KeepAll => 2,
                WordBreak::Manual => 3,
            },
            ja_zh: ja || lang.eq_ignore_ascii_case("zh"),
        }
    }
}

fn item_before(items: &[Item], offset: u32) -> Option<&Item> {
    let first = items.partition_point(|item| item.text.end < offset);
    item_before_at(items, first, offset)
}

/// `item_before` for ascending offsets: `cursor` is the first item of the
/// previous call (start at 0). Item ends ascend in source order.
fn item_before_from<'a>(items: &'a [Item], cursor: &mut usize, offset: u32) -> Option<&'a Item> {
    while items
        .get(*cursor)
        .is_some_and(|item| item.text.end < offset)
    {
        *cursor += 1;
    }
    item_before_at(items, *cursor, offset)
}

fn item_before_at(items: &[Item], first: usize, offset: u32) -> Option<&Item> {
    items[first..]
        .iter()
        .take_while(|item| item.text.start < offset)
        .find(|item| {
            !item.text.is_empty()
                && !matches!(
                    item.kind,
                    ItemKind::OutOfFlow { .. } | ItemKind::BidiControl
                )
        })
}

/// The word profile of Japanese `word-break: auto-phrase`.
const PHRASE: u8 = 4;

/// Line segmenters for every `(strictness, word option, ja/zh)` profile,
/// built on first use. Construction looks up ICU's baked line and
/// complex-script payloads, which costs more than segmenting a short
/// paragraph; the result borrows only `'static` data and is reused.
static LINE_SEGMENTERS: [OnceLock<LineSegmenterBorrowed<'static>>; 24] =
    [const { OnceLock::new() }; 24];

/// Index of a profile's segmenter in [`LINE_SEGMENTERS`], with the clamped
/// strictness and word option index it was built from.
fn line_segmenter_slot(profile: Profile, word: LineBreakWordOption) -> (usize, u8, u8) {
    let strict = profile.strict.min(3);
    let word_index: u8 = match word {
        LineBreakWordOption::BreakAll => 1,
        LineBreakWordOption::KeepAll => 2,
        _ => 0,
    };
    let slot = (usize::from(strict) * 3 + usize::from(word_index)) * 2 + usize::from(profile.ja_zh);
    (slot, strict, word_index)
}

fn line_segmenter(profile: Profile, word: LineBreakWordOption) -> LineSegmenterBorrowed<'static> {
    let (slot, strict, word_index) = line_segmenter_slot(profile, word);
    *LINE_SEGMENTERS[slot].get_or_init(|| {
        let ja: LanguageIdentifier = "ja".parse().expect("constant language");
        let mut options = LineBreakOptions::default();
        options.strictness = Some(match strict {
            0 => LineBreakStrictness::Normal,
            1 => LineBreakStrictness::Loose,
            2 => LineBreakStrictness::Strict,
            _ => LineBreakStrictness::Anywhere,
        });
        options.word_option = Some(match word_index {
            1 => LineBreakWordOption::BreakAll,
            2 => LineBreakWordOption::KeepAll,
            _ => LineBreakWordOption::Normal,
        });
        options.content_locale = profile.ja_zh.then_some(&ja);
        #[cfg(feature = "complex-scripts")]
        let line = LineSegmenter::new_auto(options);
        #[cfg(not(feature = "complex-scripts"))]
        let line = LineSegmenter::new_for_non_complex_scripts(options);
        line
    })
}

pub(crate) fn analyze_breaks(
    input: &Processed,
    styles: &[InlineStyle],
    warnings: &mut WarningSink,
) -> BreakAnalysis {
    let projection = Projection::new(input);
    let segmenter = GraphemeClusterSegmenter::new();
    let boundaries = segmenter.segment_str(&projection.text);
    #[cfg(test)]
    let boundaries = tests::observe_graphemes(boundaries);
    // Boundaries ascend, so both span lookups advance monotonic cursors.
    let mut upstream_span = 0;
    let mut start_span = 0;
    let (graphemes, typographic_starts): (Vec<u32>, Vec<u32>) = boundaries
        .map(|at| {
            while projection
                .spans
                .get(start_span)
                .is_some_and(|s| s.projected.end <= at as u32)
            {
                start_span += 1;
            }
            let start = projection
                .spans
                .get(start_span)
                .map_or(input.text.len() as u32, |s| {
                    s.original.start + at as u32 - s.projected.start
                });
            (projection.upstream_from(&mut upstream_span, at), start)
        })
        .unzip();
    let mut caret_cuts = crate::sorted::merge_sorted_unique(&graphemes, &typographic_starts);
    caret_cuts.retain(|cut| {
        let index = input.indivisible.partition_point(|r| r.end <= *cut);
        !input
            .indivisible
            .get(index)
            .is_some_and(|r| r.start < *cut && *cut < r.end)
    });
    let mut opportunities: Vec<_> = graphemes
        .iter()
        .map(|offset| BreakOpportunity {
            offset: *offset,
            class: BreakClass::Prohibited,
            min_content: false,
        })
        .collect();
    let profiles: Vec<_> = styles.iter().map(Profile::new).collect();
    let active: BTreeSet<_> = input
        .items
        .iter()
        .filter(|i| {
            !i.text.is_empty()
                && !matches!(i.kind, ItemKind::OutOfFlow { .. } | ItemKind::BidiControl)
        })
        .map(|i| profiles[i.style as usize])
        .collect();
    for s in styles {
        if s.hyphens == Hyphens::Auto {
            warnings.push(
                WarningKind::Unsupported,
                "automatic hyphenation unavailable; using manual soft hyphens",
            );
        }
    }
    let lb = CodePointMapData::<props::LineBreak>::new();
    let gc = CodePointMapData::<props::GeneralCategory>::new();
    // CSS Text 4 word-break:manual resolves SA letters as AL. Substitute AL
    // scalars of the same UTF-8 width so ICU applies all UAX #14 rules while
    // its returned byte offsets still index the original projection.
    let manual_text = active
        .iter()
        .any(|profile| profile.word == 3 && profile.strict != 3)
        .then(|| {
            projection
                .text
                .chars()
                .map(|c| {
                    if lb.get(c) == props::LineBreak::ComplexContext
                        && !matches!(
                            gc.get(c),
                            props::GeneralCategory::NonspacingMark
                                | props::GeneralCategory::SpacingMark
                        )
                    {
                        match c.len_utf8() {
                            1 => 'a',
                            2 => 'Ā',
                            3 => 'ꓐ',
                            _ => '𐐀',
                        }
                    } else {
                        c
                    }
                })
                .collect::<String>()
        });
    for profile in active {
        let segmenter = |word: LineBreakWordOption| line_segmenter(profile, word);
        let segment_text = if profile.word == 3 && profile.strict != 3 {
            manual_text.as_deref().unwrap_or(&projection.text)
        } else {
            &projection.text
        };
        // Marks the opportunity at projected boundary `at` with `class`. A
        // fallback opportunity only replaces a prohibited one, and a phrase
        // break only promotes a fallback one, so phrases never break where
        // `normal` would not. Each pass
        // gives ascending boundaries, and so ascending upstream offsets:
        // upstream is injective over the projection, so `graphemes` strictly
        // ascends and a forward scan with the pass's own cursor finds the
        // unique binary-search match.
        let mut mark = |at: usize, class: BreakClass, phrase: bool, cursor: &mut [usize; 3]| {
            let [upstream_span, first_item, grapheme] = cursor;
            // ICU's Normal mode relaxes CJ as well as CJK hyphen-like
            // characters. CSS Text §6.2 only permits CJ (small kana and
            // prolonged sound marks) in Loose mode. Tailor the projected
            // boundary so transparent source items cannot hide the CJ.
            if profile.strict == 0
                && projection.text[at..]
                    .chars()
                    .next()
                    .is_some_and(|c| lb.get(c) == props::LineBreak::ConditionalJapaneseStarter)
            {
                return;
            }
            let offset = projection.upstream_from(upstream_span, at);
            if let Some(item) = item_before_from(&input.items, first_item, offset)
                && profiles[item.style as usize] == profile
            {
                while graphemes.get(*grapheme).is_some_and(|g| *g < offset) {
                    *grapheme += 1;
                }
                let current = graphemes
                    .get(*grapheme)
                    .filter(|g| **g == offset)
                    .map(|_| opportunities[*grapheme].class);
                if match class {
                    BreakClass::Fallback => current == Some(BreakClass::Prohibited),
                    BreakClass::Allowed if phrase => current == Some(BreakClass::Fallback),
                    _ => current.is_some(),
                } {
                    opportunities[*grapheme].class = class;
                    opportunities[*grapheme].min_content = class == BreakClass::Allowed;
                }
            }
        };
        let word = match profile.word {
            1 => LineBreakWordOption::BreakAll,
            2 | PHRASE => LineBreakWordOption::KeepAll,
            _ => LineBreakWordOption::Normal,
        };
        // Only the profiles that take the browser ASCII table tailor the
        // boundaries; the others pass them through.
        let ascii = matches!(profile.word, 0 | 2 | PHRASE) && profile.strict != 3;
        let mut cursor = [0; 3];
        for at in AsciiTailored::new(
            segment_text,
            segmenter(word).segment_str(segment_text),
            ascii,
        ) {
            mark(at, BreakClass::Allowed, false, &mut cursor);
        }
        if profile.word == PHRASE {
            // Phrases keep kana and kanji together as `keep-all` does. The
            // `normal` opportunities stay as a fallback for a line that
            // overflows at every phrase break (Chromium retries such a line
            // with normal breaks), which leaves min-content at the phrases.
            let mut cursor = [0; 3];
            for at in AsciiTailored::new(
                segment_text,
                segmenter(LineBreakWordOption::Normal).segment_str(segment_text),
                ascii,
            ) {
                mark(at, BreakClass::Fallback, false, &mut cursor);
            }
            // The phrase model then adds the breaks between phrases.
            let mut cursor = [0; 3];
            phrase::phrase_boundaries(segment_text, |at| {
                mark(at, BreakClass::Allowed, true, &mut cursor);
            });
        }
    }
    let logical_end = projection.upstream(projection.text.len());
    let mut indivisible_index = 0;
    let mut following_span = 0;
    let mut following_item = 0;
    let mut first_item = 0;
    for o in &mut opportunities {
        if o.offset == 0 {
            o.class = BreakClass::Prohibited;
            o.min_content = false;
            continue;
        }
        let Some(item) = item_before_from(&input.items, &mut first_item, o.offset) else {
            continue;
        };
        let s = &styles[item.style as usize];
        let last = input.text[item.text.start as usize..o.offset as usize]
            .chars()
            .next_back();
        let preserved_spaces = matches!(
            s.white_space_collapse,
            WhiteSpaceCollapse::Preserve
                | WhiteSpaceCollapse::PreserveSpaces
                | WhiteSpaceCollapse::BreakSpaces
        );
        let break_spaces_separator = s.white_space_collapse == WhiteSpaceCollapse::BreakSpaces
            && last.is_some_and(|c| {
                !matches!(c, '\u{00a0}' | '\u{2007}' | '\u{202f}')
                    && gc.get(c) == props::GeneralCategory::SpaceSeparator
            });
        if matches!(item.kind, ItemKind::ForcedBreak)
            || last.is_some_and(|c| {
                matches!(
                    lb.get(c),
                    props::LineBreak::MandatoryBreak | props::LineBreak::NextLine
                )
            })
        {
            o.class = BreakClass::Mandatory;
            o.min_content = true;
        } else if o.offset == logical_end || s.text_wrap_mode == TextWrapMode::NoWrap {
            o.class = BreakClass::Prohibited;
            o.min_content = false;
        } else if s.line_break == LineBreak::Anywhere {
            // ICU's opportunities include preserved whitespace; do not
            // replace them with the normal nonbreaking-space sequence rule.
        } else if preserved_spaces && (matches!(last, Some(' ' | '\t')) || break_spaces_separator) {
            while projection
                .spans
                .get(following_span)
                .is_some_and(|span| span.original.end <= o.offset)
            {
                following_span += 1;
            }
            let next = projection.spans.get(following_span).and_then(|span| {
                input.text[span.original.start.max(o.offset) as usize..]
                    .chars()
                    .next()
            });
            let unicode_prohibited = o.class == BreakClass::Prohibited
                && next.is_some_and(|c| {
                    matches!(
                        lb.get(c),
                        props::LineBreak::WordJoiner
                            | props::LineBreak::Glue
                            | props::LineBreak::ZWJ
                    )
                });
            let allowed = !unicode_prohibited
                && (s.white_space_collapse == WhiteSpaceCollapse::BreakSpaces
                    || !matches!(next, Some(' ' | '\t')));
            o.class = if allowed {
                BreakClass::Allowed
            } else {
                BreakClass::Prohibited
            };
            o.min_content = allowed;
        } else if last == Some('\u{AD}') && s.line_break != LineBreak::Anywhere {
            while projection
                .spans
                .get(following_span)
                .is_some_and(|span| span.original.end <= o.offset)
            {
                following_span += 1;
            }
            // A soft hyphen directly before white space takes no hyphenated
            // break: UAX #14 forbids a break before the space (LB7, or LB21
            // for the ideographic space a full-width transform makes of
            // it), and the line breaks after it instead, where the space
            // hangs or is removed (CSS Text 3 section 4.1.3).
            let mut space_follows = false;
            let mandatory_follows = projection.spans.get(following_span).is_some_and(|span| {
                let pos = span.original.start.max(o.offset);
                space_follows = matches!(
                    input.text[pos as usize..].chars().next(),
                    Some(' ' | '\t' | '\u{3000}')
                );
                while input
                    .items
                    .get(following_item)
                    .is_some_and(|item| item.text.end <= pos)
                {
                    following_item += 1;
                }
                input.items.get(following_item).is_some_and(|item| {
                    matches!(
                        item.kind,
                        ItemKind::ForcedBreak | ItemKind::BlockInInline { .. }
                    )
                }) || input.text[pos as usize..].chars().next().is_some_and(|c| {
                    matches!(
                        lb.get(c),
                        props::LineBreak::MandatoryBreak | props::LineBreak::NextLine
                    )
                })
            });
            o.class = if s.hyphens == Hyphens::None || mandatory_follows || space_follows {
                BreakClass::Prohibited
            } else {
                BreakClass::Hyphen
            };
            // Browsers lay `auto-phrase` text out without hyphenation and
            // turn it back on only for a line that overflows, so its soft
            // hyphens do not shrink min-content.
            o.min_content = o.class == BreakClass::Hyphen && s.word_break != WordBreak::AutoPhrase;
        } else if o.class == BreakClass::Fallback {
            // `overflow-wrap: anywhere` makes every break count for
            // min-content, the fallback ones included.
            o.min_content = s.overflow_wrap == OverflowWrap::Anywhere;
        } else if o.class == BreakClass::Prohibited {
            #[cfg(not(feature = "complex-scripts"))]
            if s.word_break != WordBreak::Manual
                && last.is_some_and(|c| lb.get(c) == props::LineBreak::ComplexContext)
            {
                o.class = BreakClass::Allowed;
                o.min_content = true;
            }
            if o.class == BreakClass::Prohibited
                && (s.overflow_wrap != OverflowWrap::Normal || s.word_break == WordBreak::BreakWord)
            {
                o.class = BreakClass::Emergency;
                o.min_content = s.overflow_wrap == OverflowWrap::Anywhere
                    || s.word_break == WordBreak::BreakWord;
            }
        }
        // Expanded transform scalars remain a single typographic unit even
        // with optional DOM mapping turned off.
        while input
            .indivisible
            .get(indivisible_index)
            .is_some_and(|r| r.end <= o.offset)
        {
            indivisible_index += 1;
        }
        if input
            .indivisible
            .get(indivisible_index)
            .is_some_and(|r| r.start < o.offset && o.offset < r.end)
        {
            o.class = BreakClass::Prohibited;
            o.min_content = false;
        }
    }
    BreakAnalysis {
        graphemes,
        typographic_starts,
        authored_bidi_controls: projection.authored_bidi_controls,
        caret_cuts,
        opportunities,
    }
}
/// Replace the opportunities between two printable ASCII characters with
/// Blink's fast line-break table, which browsers follow instead of UAX #14
/// for compatibility (Chromium `LineBreakData::FillAscii`). For example it
/// keeps `!A` together, where UAX #14 breaks after the `!`, and breaks after
/// `?` and before `(` following some punctuation.
/// Ascending segmenter boundaries tailored by the browser ASCII table: a
/// boundary between two printable ASCII characters exists exactly when the
/// table allows a break there. Streams without allocating.
struct AsciiTailored<'a, I: Iterator<Item = usize>> {
    bytes: &'a [u8],
    icu: core::iter::Peekable<I>,
    enabled: bool,
    // The next position the table has not yet considered.
    scan: usize,
}

impl<'a, I: Iterator<Item = usize>> AsciiTailored<'a, I> {
    fn new(text: &'a str, icu: I, enabled: bool) -> Self {
        Self {
            bytes: text.as_bytes(),
            icu: icu.peekable(),
            enabled,
            scan: 1,
        }
    }

    /// The table's decision at `at`, when both neighbours are printable ASCII.
    fn pair(&self, at: usize) -> Option<bool> {
        let bytes = self.bytes;
        let printable = |b: u8| (b'!'..=0x7f).contains(&b);
        (at > 0 && at < bytes.len() && printable(bytes[at - 1]) && printable(bytes[at])).then(
            || {
                ascii_pair_breaks(
                    at.checked_sub(2).map(|i| bytes[i]),
                    bytes[at - 1],
                    bytes[at],
                )
            },
        )
    }
}

impl<I: Iterator<Item = usize>> Iterator for AsciiTailored<'_, I> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if !self.enabled {
            return self.icu.next();
        }
        // Drop segmenter boundaries the table forbids.
        let icu_next = loop {
            match self.icu.peek().copied() {
                Some(at) if self.pair(at) == Some(false) => {
                    self.icu.next();
                }
                other => break other,
            }
        };
        // Add the table's breaks that come before the next kept boundary.
        let limit = icu_next.unwrap_or(self.bytes.len());
        while self.scan < limit {
            let at = self.scan;
            self.scan += 1;
            if self.pair(at) == Some(true) {
                return Some(at);
            }
        }
        let at = self.icu.next()?;
        self.scan = self.scan.max(at + 1);
        Some(at)
    }
}

/// Whether Blink's fast table allows a break between printable ASCII
/// characters `last` and `next`; `before` is the character before `last`.
fn ascii_pair_breaks(before: Option<u8>, last: u8, next: u8) -> bool {
    // Between '-' and a digit, a minus sign keeps the number, while
    // 'ABCD-1234' and '1234-5678' may break (Blink `ShouldBreakFast`).
    if last == b'-' && next.is_ascii_digit() {
        return before.is_some_and(|b| b.is_ascii_alphanumeric());
    }
    if matches!(
        last,
        b'$' | b'\'' | b'(' | b'/' | b'0'..=b'9' | b'<' | b'@' | b'A'..=b'Z' | b'['
            | b'^'..=b'`' | b'a'..=b'z' | b'{' | 0x7f
    ) || matches!(
        next,
        b'!' | b')' | b',' | b'.' | b'/' | b':' | b';' | b'?' | b']' | b'}'
    ) {
        return false;
    }
    match last {
        b'-' => next != b'$',
        b'?' => !matches!(next, b'"' | b'\''),
        _ => matches!(next, b'(' | b'<' | b'[' | b'{'),
    }
}

#[cfg(test)]
mod tests {
    use super::{BreakAnalysis, analyze_breaks};
    use crate::analysis::units::BreakClass;
    use crate::analysis::{process, transform};
    use crate::builder::ParagraphBuilder;
    use crate::limits::{Limits, WarningSink};
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{
        Hyphens, InlineStyle, LineBreak, OverflowWrap, ParagraphStyle, TextTransform, TextWrapMode,
        WhiteSpaceCollapse, WordBreak,
    };

    std::thread_local! {
        static GRAPHEME_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn observe_graphemes(
        boundaries: impl Iterator<Item = usize>,
    ) -> impl Iterator<Item = usize> {
        boundaries.inspect(|_| GRAPHEME_VISITS.with(|visits| visits.set(visits.get() + 1)))
    }

    #[test]
    fn cached_line_segmenters_match_fresh_construction() {
        use icu_locale_core::LanguageIdentifier;
        use icu_segmenter::LineSegmenter;
        use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness, LineBreakWordOption};
        // Small kana, CJ starters, hyphens, Latin words and Thai so that
        // strictness, word option, ja/zh tailoring and complex payloads
        // each change some boundary.
        let text = "ぁゃーっ東京-to well-known ２０２６年。ภาษาไทยง่าย";
        let ja: LanguageIdentifier = "ja".parse().unwrap();
        let words = [
            LineBreakWordOption::Normal,
            LineBreakWordOption::BreakAll,
            LineBreakWordOption::KeepAll,
        ];
        let mut slots = std::collections::BTreeSet::new();
        for strict in 0..4u8 {
            for word in words {
                for ja_zh in [false, true] {
                    let profile = super::Profile {
                        strict,
                        word: 0,
                        ja_zh,
                    };
                    let mut options = LineBreakOptions::default();
                    options.strictness = Some(
                        [
                            LineBreakStrictness::Normal,
                            LineBreakStrictness::Loose,
                            LineBreakStrictness::Strict,
                            LineBreakStrictness::Anywhere,
                        ][usize::from(strict)],
                    );
                    options.word_option = Some(word);
                    options.content_locale = ja_zh.then_some(&ja);
                    #[cfg(feature = "complex-scripts")]
                    let fresh = LineSegmenter::new_auto(options);
                    #[cfg(not(feature = "complex-scripts"))]
                    let fresh = LineSegmenter::new_for_non_complex_scripts(options);
                    assert!(slots.insert(super::line_segmenter_slot(profile, word).0));
                    // Twice: the first call fills the slot, the second reads it.
                    for _ in 0..2 {
                        let cached: Vec<_> = super::line_segmenter(profile, word)
                            .segment_str(text)
                            .collect();
                        let expected: Vec<_> = fresh.segment_str(text).collect();
                        assert_eq!(cached, expected, "strict={strict} {word:?} ja_zh={ja_zh}");
                    }
                }
            }
        }
        // Every profile owns its own slot, so no profile can read another's
        // segmenter even where this text segments them alike.
        assert_eq!(slots.len(), super::LINE_SEGMENTERS.len());
    }

    fn analyze(text: &str, style: InlineStyle, mapping: bool) -> BreakAnalysis {
        let limits = Limits::default();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style,
                ..ParagraphStyle::default()
            },
            &limits,
        );
        b.with_offset_mapping(mapping).push_text(
            TextSource::Dom {
                node: NodeId(1),
                offset: 0,
            },
            text,
        );
        let processed = process(&b.text, &b.items, &b.styles, mapping, &limits).unwrap();
        let mut warnings = WarningSink::default();
        let processed = transform(
            processed,
            &b.styles,
            &limits,
            &mut warnings,
            b.style.writing_mode,
        )
        .unwrap();
        analyze_breaks(&processed, &b.styles, &mut warnings)
    }

    #[test]
    fn grapheme_boundaries_are_segmented_once_for_both_coordinate_tables() {
        let cases: &[(&str, &[u32])] = &[
            ("", &[0]),
            ("ab", &[0, 1, 2]),
            ("e\u{301}👩\u{200D}💻 x", &[0, 3, 14, 15, 16]),
            ("🇯🇵x", &[0, 8, 9]),
        ];
        for &(text, expected) in cases {
            GRAPHEME_VISITS.with(|visits| visits.set(0));
            let result = analyze(text, InlineStyle::default(), true);
            assert_eq!(result.graphemes.as_slice(), expected, "{text:?}");
            assert_eq!(result.typographic_starts.as_slice(), expected, "{text:?}");
            assert_eq!(
                GRAPHEME_VISITS.with(std::cell::Cell::get),
                expected.len(),
                "each actual ICU boundary should be visited once for {text:?}"
            );
        }
    }

    #[test]
    fn projected_graphemes_keep_both_sides_of_transparent_source_gaps() {
        let bidi = analyze("\u{200E}a\u{200F}b\u{200E}", InlineStyle::default(), true);
        assert_eq!(bidi.graphemes, vec![3, 4, 8]);
        assert_eq!(bidi.typographic_starts, vec![3, 7, 11]);
        assert_eq!(bidi.caret_cuts, vec![3, 4, 7, 8, 11]);

        let limits = Limits::default();
        let mut builder = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        builder
            .push_text(TextSource::Generated { node: NodeId(1) }, "a")
            .push_out_of_flow(NodeId(2), crate::node::OutOfFlowKind::Float)
            .push_text(TextSource::Generated { node: NodeId(3) }, "b");
        let processed = process(
            &builder.text,
            &builder.items,
            &builder.styles,
            true,
            &limits,
        )
        .unwrap();
        assert_eq!(processed.text, "a\u{FFFC}b");
        let result = analyze_breaks(&processed, &builder.styles, &mut WarningSink::default());
        assert_eq!(result.graphemes, vec![0, 1, 5]);
        assert_eq!(result.typographic_starts, vec![0, 4, 5]);
        assert_eq!(result.caret_cuts, vec![0, 1, 4, 5]);
    }

    #[test]
    fn css_japanese_strictness_matrix() {
        // CSS Text 4 §6.2: these are literal wrapping expectations, not
        // expectations computed using ICU's strictness options.
        let rows = [
            ("日〜本", [true, true, false]),
            ("日゠本", [true, true, false]),
            ("日ぁ本", [true, false, false]),
            ("日ー本", [true, false, false]),
            ("日々本", [true, false, false]),
            ("……日", [true, false, false]),
            ("日・本", [true, false, false]),
            ("日：本", [true, false, false]),
            ("日；本", [true, false, false]),
            ("日！本", [true, false, false]),
            ("日？本", [true, false, false]),
            ("日％本", [true, false, false]),
            ("＄日本", [true, false, false]),
            ("日‐本", [true, false, false]),
            ("日–本", [true, false, false]),
        ];
        let mut failures = Vec::new();
        for lang in ["ja", "zh"] {
            for (text, expected) in rows {
                for (mode, allowed) in [LineBreak::Loose, LineBreak::Normal, LineBreak::Strict]
                    .into_iter()
                    .zip(expected)
                {
                    let result = analyze(
                        text,
                        InlineStyle {
                            lang: Some(lang.into()),
                            line_break: mode,
                            ..InlineStyle::default()
                        },
                        true,
                    );
                    let opportunity = result.at(3);
                    let expected = if allowed {
                        BreakClass::Allowed
                    } else {
                        BreakClass::Prohibited
                    };
                    if opportunity.class != expected || opportunity.min_content != allowed {
                        failures.push(format!(
                            "{lang} {mode:?} {text:?}: {:?}/min={} expected {expected:?}/min={allowed}",
                            opportunity.class, opportunity.min_content
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn css_strictness_preserves_other_break_contracts() {
        for lang in [None, Some("en"), Some("ja-JP"), Some("zh-Hant")] {
            for mode in [LineBreak::Loose, LineBreak::Normal, LineBreak::Strict] {
                let style = InlineStyle {
                    lang: lang.map(str::to_owned),
                    line_break: mode,
                    ..InlineStyle::default()
                };
                assert_eq!(
                    analyze("日ぁ本", style.clone(), true).at(3).class,
                    if mode == LineBreak::Loose {
                        BreakClass::Allowed
                    } else {
                        BreakClass::Prohibited
                    },
                    "CJ {lang:?} {mode:?}"
                );
                assert_eq!(
                    analyze("日〜本", style.clone(), true).at(3).class,
                    if matches!(lang, Some("ja-JP" | "zh-Hant")) && mode != LineBreak::Strict {
                        BreakClass::Allowed
                    } else {
                        BreakClass::Prohibited
                    },
                    "hyphen-like {lang:?} {mode:?}"
                );
                assert_eq!(
                    analyze("a‐b", style.clone(), true).at(1).class,
                    BreakClass::Prohibited
                );
                assert_eq!(
                    analyze(
                        "日ぁ本",
                        InlineStyle {
                            text_wrap_mode: TextWrapMode::NoWrap,
                            ..style.clone()
                        },
                        true,
                    )
                    .at(3)
                    .class,
                    BreakClass::Prohibited
                );
                assert_eq!(
                    analyze(
                        "日ぁ本",
                        InlineStyle {
                            line_break: LineBreak::Anywhere,
                            ..style.clone()
                        },
                        true,
                    )
                    .at(3)
                    .class,
                    BreakClass::Allowed
                );
                assert_eq!(
                    analyze(
                        "日本",
                        InlineStyle {
                            word_break: WordBreak::KeepAll,
                            ..style
                        },
                        true,
                    )
                    .at(3)
                    .class,
                    BreakClass::Prohibited
                );
            }
        }
    }

    #[test]
    fn normal_cj_tailoring_looks_through_inline_bidi_controls() {
        for mode in [LineBreak::Normal, LineBreak::Loose, LineBreak::Anywhere] {
            let limits = Limits::default();
            let style = InlineStyle {
                lang: Some("ja".into()),
                line_break: mode,
                ..InlineStyle::default()
            };
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    root: style.clone(),
                    ..ParagraphStyle::default()
                },
                &limits,
            );
            b.push_text(TextSource::Generated { node: NodeId(1) }, "日")
                .open_inline(NodeId(2), &style, InlineEdges::default())
                .push_text(
                    TextSource::Generated { node: NodeId(3) },
                    "\u{2066}ぁ\u{3099}\u{2069}",
                )
                .close_inline();
            let processed = process(&b.text, &b.items, &b.styles, true, &limits).unwrap();
            let mut warnings = WarningSink::default();
            let processed = transform(
                processed,
                &b.styles,
                &limits,
                &mut warnings,
                b.style.writing_mode,
            )
            .unwrap();
            let breaks = analyze_breaks(&processed, &b.styles, &mut warnings);
            assert_eq!(
                breaks.at(3).class,
                if mode == LineBreak::Normal {
                    BreakClass::Prohibited
                } else {
                    BreakClass::Allowed
                }
            );
            // The combining mark remains in its base character even with
            // anywhere; source byte positions are not new character cuts.
            assert!(breaks.opportunities.iter().all(|o| o.offset != 9));
        }
    }

    #[test]
    fn ascii_pairs_follow_the_browser_table() {
        let class =
            |text: &str, at: u32, style: InlineStyle| analyze(text, style, true).at(at).class;
        let normal = InlineStyle::default;
        // UAX #14 breaks after '!' before a letter; browsers keep "!A".
        assert_eq!(class("!A", 1, normal()), BreakClass::Prohibited);
        // Browsers break after '?' and before '(' after some punctuation,
        // which UAX #14 does not.
        assert_eq!(class("?A", 1, normal()), BreakClass::Allowed);
        assert_eq!(class("?\"", 1, normal()), BreakClass::Prohibited);
        assert_eq!(class("!(", 1, normal()), BreakClass::Allowed);
        assert_eq!(class("a(", 1, normal()), BreakClass::Prohibited);
        // A hyphen breaks before letters, and before digits only after an
        // alphanumeric (not a minus sign).
        assert_eq!(class("a-b", 2, normal()), BreakClass::Allowed);
        assert_eq!(class("a-1", 2, normal()), BreakClass::Allowed);
        assert_eq!(class("(-1", 2, normal()), BreakClass::Prohibited);
        assert_eq!(class("-1", 1, normal()), BreakClass::Prohibited);
        assert_eq!(class("a-$", 2, normal()), BreakClass::Prohibited);
        // Spaces and non-ASCII neighbors keep UAX #14.
        assert_eq!(class("a b", 2, normal()), BreakClass::Allowed);
        assert_eq!(class("!\u{3042}", 1, normal()), BreakClass::Allowed);
        // Keep-all uses the table; break-all and anywhere keep their own
        // rules.
        let keep_all = InlineStyle {
            word_break: WordBreak::KeepAll,
            ..InlineStyle::default()
        };
        assert_eq!(class("!A", 1, keep_all), BreakClass::Prohibited);
        let break_all = InlineStyle {
            word_break: WordBreak::BreakAll,
            ..InlineStyle::default()
        };
        assert_eq!(class("aa", 1, break_all), BreakClass::Allowed);
        let anywhere = InlineStyle {
            line_break: LineBreak::Anywhere,
            ..InlineStyle::default()
        };
        assert_eq!(class("!A", 1, anywhere), BreakClass::Allowed);
    }

    #[test]
    fn japanese_auto_phrase_breaks_between_phrases_and_falls_back_to_normal() {
        let style = |lang: &str| InlineStyle {
            word_break: WordBreak::AutoPhrase,
            lang: Some(lang.to_owned()),
            ..InlineStyle::default()
        };
        // Offsets of each opportunity class, ignoring the paragraph start.
        let classes = |text: &str, style: InlineStyle| {
            let analysis = analyze(text, style, true);
            let pick = |class| {
                analysis
                    .opportunities
                    .iter()
                    .filter(|o| o.class == class)
                    .map(|o| (o.offset, o.min_content))
                    .collect::<Vec<_>>()
            };
            (
                pick(BreakClass::Allowed),
                pick(BreakClass::Fallback),
                pick(BreakClass::Emergency),
            )
        };
        // 東京へ|行きましょう。: one phrase break, after へ (9 bytes); every
        // other boundary that `normal` allows is a fallback break that does
        // not count for min-content (none before the small kana ょ).
        let text = "東京へ行きましょう。";
        let (allowed, fallback, emergency) = classes(text, style("ja"));
        assert_eq!(allowed, [(9, true)]);
        assert_eq!(
            fallback,
            [3, 6, 12, 15, 18, 24].map(|at| (at, false)).to_vec()
        );
        assert_eq!(emergency, []);
        // A phrase never breaks where `normal` does not, as after the
        // opening quotation mark before a run.
        assert_eq!(classes("\"東京\"へ", style("ja")).0, []);
        // Japanese with a region subtag still takes phrases.
        assert_eq!(classes(text, style("ja-JP")).0, [(9, true)]);
        // Other languages break as normal.
        let normal = classes(
            text,
            InlineStyle {
                lang: Some("ja".to_owned()),
                ..InlineStyle::default()
            },
        );
        assert_eq!(
            classes(text, style("zh")),
            classes(
                text,
                InlineStyle {
                    lang: Some("zh".to_owned()),
                    ..InlineStyle::default()
                }
            )
        );
        assert_eq!(
            normal.0.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
            [3, 6, 9, 12, 15, 18, 24]
        );
        // A run of kana and kanji breaks before Latin letters.
        let (allowed, _, _) = classes("ロゴがUnicode", style("ja"));
        assert_eq!(allowed, [(9, true)]);
        // overflow-wrap keeps the fallback breaks ahead of its own emergency
        // breaks; `anywhere` makes both count for min-content.
        for (overflow_wrap, min_content) in [
            (OverflowWrap::BreakWord, false),
            (OverflowWrap::Anywhere, true),
        ] {
            let (allowed, fallback, emergency) = classes(
                text,
                InlineStyle {
                    overflow_wrap,
                    ..style("ja")
                },
            );
            assert_eq!(allowed, [(9, true)]);
            assert_eq!(
                fallback,
                [3, 6, 12, 15, 18, 24].map(|at| (at, min_content)).to_vec()
            );
            assert_eq!(emergency, [(21, min_content), (27, min_content)]);
        }
    }

    #[test]
    fn auto_phrase_soft_hyphens_do_not_count_for_min_content() {
        let normal = analyze("con\u{ad}sid", InlineStyle::default(), true).at(5);
        assert_eq!(
            (normal.class, normal.min_content),
            (BreakClass::Hyphen, true)
        );
        for lang in ["en", "ja"] {
            let style = InlineStyle {
                word_break: WordBreak::AutoPhrase,
                lang: Some(lang.to_owned()),
                ..InlineStyle::default()
            };
            let phrase = analyze("con\u{ad}sid", style, true).at(5);
            assert_eq!(
                (phrase.class, phrase.min_content),
                (BreakClass::Hyphen, false),
                "{lang}"
            );
        }
    }

    #[test]
    fn strictness_and_locale() {
        let ja = InlineStyle {
            lang: Some("ja".to_owned()),
            ..InlineStyle::default()
        };
        assert_eq!(
            analyze(
                "あぁい",
                InlineStyle {
                    line_break: LineBreak::Strict,
                    ..ja.clone()
                },
                true
            )
            .at(3)
            .class,
            BreakClass::Prohibited
        );
        assert_eq!(
            analyze(
                "あぁい",
                InlineStyle {
                    line_break: LineBreak::Loose,
                    ..ja
                },
                true
            )
            .at(3)
            .class,
            BreakClass::Allowed
        );
    }

    #[test]
    fn break_all_keep_all_anywhere() {
        assert_eq!(
            analyze("abc", InlineStyle::default(), true).at(1).class,
            BreakClass::Prohibited
        );
        assert_eq!(
            analyze(
                "abc",
                InlineStyle {
                    word_break: WordBreak::BreakAll,
                    ..InlineStyle::default()
                },
                true
            )
            .at(1)
            .class,
            BreakClass::Allowed
        );
        assert_eq!(
            analyze("日本語", InlineStyle::default(), true).at(3).class,
            BreakClass::Allowed
        );
        assert_eq!(
            analyze(
                "日本語",
                InlineStyle {
                    word_break: WordBreak::KeepAll,
                    ..InlineStyle::default()
                },
                true
            )
            .at(3)
            .class,
            BreakClass::Prohibited
        );
        assert_eq!(
            analyze(
                "a\u{A0}b",
                InlineStyle {
                    line_break: LineBreak::Anywhere,
                    word_break: WordBreak::KeepAll,
                    ..InlineStyle::default()
                },
                true
            )
            .at(1)
            .class,
            BreakClass::Allowed
        );
    }

    #[test]
    fn manual_suppresses_thai_lexical_breaks_but_preserves_explicit_and_anywhere_breaks() {
        let thai = "ภาษาไทยภาษาไทย";
        let boundary = "ภาษา".len() as u32;
        assert_eq!(
            analyze(thai, InlineStyle::default(), true)
                .at(boundary)
                .class,
            BreakClass::Allowed,
            "normal uses Thai lexical word boundaries"
        );
        let manual = InlineStyle {
            word_break: WordBreak::Manual,
            ..InlineStyle::default()
        };
        let blocked = analyze(thai, manual.clone(), true).at(boundary);
        assert_eq!(blocked.class, BreakClass::Prohibited);
        assert!(!blocked.min_content);
        assert_eq!(
            analyze("ภาษา\u{200B}ไทย", manual.clone(), true)
                .at(("ภาษา\u{200B}".len()) as u32)
                .class,
            BreakClass::Allowed,
            "authored zero-width space remains a break opportunity"
        );
        assert_eq!(
            analyze(
                thai,
                InlineStyle {
                    line_break: LineBreak::Anywhere,
                    ..manual.clone()
                },
                true
            )
            .at(boundary)
            .class,
            BreakClass::Allowed
        );
        let emergency = analyze(
            thai,
            InlineStyle {
                overflow_wrap: OverflowWrap::Anywhere,
                ..manual.clone()
            },
            true,
        )
        .at(boundary);
        assert_eq!(emergency.class, BreakClass::Emergency);
        assert!(emergency.min_content);
        assert_eq!(
            analyze("日本語", manual, true).at(3).class,
            BreakClass::Allowed,
            "manual must retain normal CJK breaks"
        );
    }

    #[test]
    fn manual_treats_thai_as_alphabetic_at_other_class_boundaries() {
        let lb = icu_properties::CodePointMapData::<icu_properties::props::LineBreak>::new();
        for c in ['a', 'Ā', 'ꓐ', '𐐀'] {
            assert_eq!(
                lb.get(c),
                icu_properties::props::LineBreak::Alphabetic,
                "{c:?}"
            );
        }
        let manual = InlineStyle {
            word_break: WordBreak::Manual,
            ..InlineStyle::default()
        };
        for text in ["ภาษา๐", "ภาษา§"] {
            assert_eq!(
                analyze(text, InlineStyle::default(), true)
                    .at("ภาษา".len() as u32)
                    .class,
                BreakClass::Allowed,
                "ICU normal initially permits this SA boundary in {text:?}"
            );
        }
        for (text, at) in [
            ("ภาษา๐", "ภาษา".len() as u32),
            ("ภาษา§", "ภาษา".len() as u32),
            ("ภาษา$", "ภาษา".len() as u32),
            ("$ภาษา", "$".len() as u32),
        ] {
            let result = analyze(text, manual.clone(), true).at(at);
            assert_eq!(result.class, BreakClass::Prohibited, "{text:?}");
            assert!(!result.min_content, "{text:?}");
        }
    }

    #[test]
    fn nowrap_no_soft_breaks() {
        let p = analyze(
            "ab\ncd",
            InlineStyle {
                word_break: WordBreak::BreakAll,
                overflow_wrap: OverflowWrap::Anywhere,
                text_wrap_mode: TextWrapMode::NoWrap,
                white_space_collapse: WhiteSpaceCollapse::Preserve,
                ..InlineStyle::default()
            },
            true,
        );
        assert_eq!(p.at(1).class, BreakClass::Prohibited);
        assert_eq!(p.at(3).class, BreakClass::Mandatory);
        let p = analyze("a\u{2028}b", InlineStyle::default(), true);
        assert_eq!(p.at(4).class, BreakClass::Mandatory);
    }

    #[test]
    fn overflow_wrap_intrinsic_distinction() {
        let p = analyze(
            "abc",
            InlineStyle {
                overflow_wrap: OverflowWrap::BreakWord,
                ..InlineStyle::default()
            },
            true,
        );
        assert_eq!(p.at(1).class, BreakClass::Emergency);
        assert!(!p.at(1).min_content);
        let p = analyze(
            "abc",
            InlineStyle {
                overflow_wrap: OverflowWrap::Anywhere,
                ..InlineStyle::default()
            },
            true,
        );
        assert_eq!(p.at(1).class, BreakClass::Emergency);
        assert!(p.at(1).min_content);
    }

    #[test]
    fn word_break_break_word_uses_anywhere_breaks_for_min_content() {
        for overflow_wrap in [
            OverflowWrap::Normal,
            OverflowWrap::BreakWord,
            OverflowWrap::Anywhere,
        ] {
            let p = analyze(
                "abc",
                InlineStyle {
                    word_break: WordBreak::BreakWord,
                    overflow_wrap,
                    ..InlineStyle::default()
                },
                true,
            );
            for offset in [1, 2] {
                let opportunity = p.at(offset);
                assert_eq!(
                    opportunity.class,
                    BreakClass::Emergency,
                    "overflow-wrap={overflow_wrap:?}, offset={offset}"
                );
                assert!(
                    opportunity.min_content,
                    "overflow-wrap={overflow_wrap:?}, offset={offset}"
                );
            }
        }
    }

    #[test]
    fn manual_soft_hyphen() {
        assert_eq!(
            analyze("ab\u{AD}cd", InlineStyle::default(), true)
                .at(4)
                .class,
            BreakClass::Hyphen
        );
        assert_eq!(
            analyze(
                "ab\u{AD}cd",
                InlineStyle {
                    hyphens: Hyphens::None,
                    ..InlineStyle::default()
                },
                true
            )
            .at(4)
            .class,
            BreakClass::Prohibited
        );
        assert_eq!(
            analyze(
                "ab\u{AD}cd",
                InlineStyle {
                    line_break: LineBreak::Anywhere,
                    ..InlineStyle::default()
                },
                true
            )
            .at(4)
            .class,
            BreakClass::Allowed
        );
        let before_space = analyze("ab\u{AD} cd", InlineStyle::default(), true);
        assert_eq!(before_space.at(4).class, BreakClass::Prohibited);
        assert!(!before_space.at(4).min_content);
        assert_eq!(before_space.at(5).class, BreakClass::Allowed);
        let full_width = analyze(
            "ab\u{AD} cd",
            InlineStyle {
                text_transform: TextTransform::FullWidth,
                ..InlineStyle::default()
            },
            true,
        );
        assert_eq!(full_width.at(8).class, BreakClass::Prohibited);
        assert_eq!(full_width.at(11).class, BreakClass::Allowed);
    }

    #[test]
    fn nbsp_word_joiner_zwj_graphemes() {
        let p = analyze(
            "e\u{301}👩\u{200D}💻 x",
            InlineStyle {
                line_break: LineBreak::Anywhere,
                ..InlineStyle::default()
            },
            true,
        );
        assert_eq!(p.graphemes, vec![0, 3, 14, 15, 16]);
        assert_eq!(p.at(3).class, BreakClass::Allowed);
        assert_eq!(p.at(7).class, BreakClass::Prohibited);
        for (text, at) in [("ab\u{A0}cd", 2), ("ab\u{A0}cd", 4), ("ab\u{2060}cd", 2)] {
            assert_eq!(
                analyze(text, InlineStyle::default(), true).at(at).class,
                BreakClass::Prohibited
            );
        }
    }

    #[test]
    fn complex_scripts_feature_modes() {
        let p = analyze("ภาษาไทย", InlineStyle::default(), true);
        #[cfg(feature = "complex-scripts")]
        {
            assert_eq!(p.at(3).class, BreakClass::Prohibited);
            assert_eq!(p.at(12).class, BreakClass::Allowed);
        }
        #[cfg(not(feature = "complex-scripts"))]
        {
            for at in &p.graphemes[1..p.graphemes.len() - 1] {
                assert_eq!(p.at(*at).class, BreakClass::Allowed);
            }
        }
    }

    #[test]
    fn expanded_transform_is_indivisible_without_dom_mapping() {
        for mapping in [true, false] {
            let p = analyze(
                "ßx",
                InlineStyle {
                    text_transform: TextTransform::Uppercase,
                    line_break: LineBreak::Anywhere,
                    ..InlineStyle::default()
                },
                mapping,
            );
            assert_eq!(p.at(1).class, BreakClass::Prohibited);
            assert_eq!(p.at(2).class, BreakClass::Allowed);
        }
    }

    #[test]
    fn many_styles_shared_segmenter_passes() {
        let limits = Limits::default();
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        for i in 0..4096 {
            let s = InlineStyle {
                font_size: 16.0 + i as f32,
                ..InlineStyle::default()
            };
            b.open_inline(NodeId(i + 1), &s, InlineEdges::default())
                .push_text(
                    TextSource::Generated {
                        node: NodeId(i + 10000),
                    },
                    "a",
                )
                .close_inline();
        }
        let p = process(&b.text, &b.items, &b.styles, false, &limits).unwrap();
        GRAPHEME_VISITS.with(|visits| visits.set(0));
        let p = analyze_breaks(&p, &b.styles, &mut WarningSink::default());
        assert_eq!(p.graphemes.len(), 4097);
        assert_eq!(GRAPHEME_VISITS.with(std::cell::Cell::get), 4097);
        assert!(
            p.opportunities
                .iter()
                .all(|o| o.class == BreakClass::Prohibited)
        );
    }
    #[test]
    fn final_forced_separator_stays_mandatory() {
        let s = InlineStyle {
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..Default::default()
        };
        assert_eq!(analyze("a\n", s, true).at(2).class, BreakClass::Mandatory);
    }

    #[test]
    fn nowrap_atomic_and_tab_units_do_not_introduce_soft_breaks() {
        let limits = Limits::default();
        let root = InlineStyle {
            text_wrap_mode: TextWrapMode::NoWrap,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..Default::default()
        };
        let style = ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.push_text(TextSource::Generated { node: NodeId(1) }, "a\t")
            .push_atomic(NodeId(2), &root, InlineEdges::default())
            .push_text(TextSource::Generated { node: NodeId(3) }, "b");
        let fonts = crate::test_support::fonts::collection(&limits);
        let mut cx = crate::LayoutContext::new();
        let p = b.build(&mut cx, &fonts).unwrap();
        assert!(
            p.data
                .units
                .iter()
                .all(|u| u.break_after == BreakClass::Prohibited)
        );
    }
}

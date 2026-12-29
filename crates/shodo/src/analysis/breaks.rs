//! Whole-IFC segmentation with CSS tailoring and explicit emergency breaks.
use crate::analysis::phrase;
use crate::analysis::units::BreakClass;
use crate::analysis::whitespace::Processed;
use crate::analysis::{Item, ItemKind};
use crate::limits::{WarningKind, WarningSink};
use crate::style::{
    Hyphens, InlineStyle, LineBreak, OverflowWrap, TextWrapMode, WhiteSpaceCollapse, WordBreak,
};
use crate::unicode::{bidi_control, has_bidi_control};
use icu_locale_core::LanguageIdentifier;
use icu_properties::{CodePointMapData, props};
use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness, LineBreakWordOption};
use icu_segmenter::{GraphemeClusterSegmenter, LineSegmenter, LineSegmenterBorrowed};
use std::borrow::Cow;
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
    distinct_starts: Option<Vec<u32>>,
    /// Authored controls omitted from projection but retained in shaping text.
    pub(crate) authored_bidi_controls: Vec<u32>,
    distinct_carets: Option<Vec<u32>>,
    pub(crate) opportunities: Vec<BreakOpportunity>,
}

impl BreakAnalysis {
    // Ordinary paragraphs use the same byte offsets for all three views.
    pub(crate) fn typographic_starts(&self) -> &[u32] {
        self.distinct_starts.as_deref().unwrap_or(&self.graphemes)
    }

    pub(crate) fn has_matching_starts(&self) -> bool {
        self.distinct_starts.is_none()
    }

    pub(crate) fn caret_cuts(&self) -> &[u32] {
        self.distinct_carets.as_deref().unwrap_or(&self.graphemes)
    }

    pub(crate) fn trim_extra_cuts(&mut self) {
        for cuts in [&mut self.distinct_starts, &mut self.distinct_carets]
            .into_iter()
            .flatten()
        {
            crate::paragraph::trim(cuts);
        }
    }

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
// The common identity mapping has one span regardless of style count.
enum ProjectionSpans {
    Identity(ProjectionSpan),
    Mapped(Vec<ProjectionSpan>),
}

impl std::ops::Deref for ProjectionSpans {
    type Target = [ProjectionSpan];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Identity(span) => std::slice::from_ref(span),
            Self::Mapped(spans) => spans,
        }
    }
}

struct Projection<'a> {
    text: Cow<'a, str>,
    spans: ProjectionSpans,
    authored_bidi_controls: Vec<u32>,
}
impl<'a> Projection<'a> {
    fn new(input: &'a Processed) -> Self {
        // Empty inline markers do not change coordinates. A skipped placeholder
        // or bidi control requires the full projection and gap mapping below.
        let mut covered = 0;
        let contiguous = input
            .items
            .iter()
            .filter(|item| !item.text.is_empty())
            .all(|item| {
                let start = covered;
                covered = item.text.end;
                item.text.start == start
                    && !matches!(
                        item.kind,
                        ItemKind::OutOfFlow { .. } | ItemKind::BidiControl
                    )
            });
        if contiguous && covered as usize == input.text.len() && !has_bidi_control(&input.text) {
            return Self {
                text: Cow::Borrowed(&input.text),
                spans: if covered == 0 {
                    ProjectionSpans::Mapped(Vec::new())
                } else {
                    ProjectionSpans::Identity(ProjectionSpan {
                        original: 0..covered,
                        projected: 0..covered,
                    })
                },
                authored_bidi_controls: Vec::new(),
            };
        }
        let mut text = String::new();
        let mut spans: Vec<ProjectionSpan> = Vec::new();
        let mut authored_bidi_controls = Vec::new();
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
                if bidi_control(c) {
                    if matches!(item.kind, ItemKind::Text) {
                        authored_bidi_controls.push(item.text.start + i as u32);
                    }
                    continue;
                }
                let original = item.text.start + i as u32;
                let begin = text.len() as u32;
                text.push(c);
                let next = ProjectionSpan {
                    original: original..original + c.len_utf8() as u32,
                    projected: begin..text.len() as u32,
                };
                if let Some(last) = spans.last_mut()
                    && last.original.end == next.original.start
                    && last.projected.end == next.projected.start
                {
                    last.original.end = next.original.end;
                    last.projected.end = next.projected.end;
                } else {
                    spans.push(next);
                }
            }
        }
        Self {
            text: Cow::Owned(text),
            spans: ProjectionSpans::Mapped(spans),
            authored_bidi_controls,
        }
    }
    // A break before a transparent marker belongs to the preceding content.
    fn upstream(&self, offset: usize) -> u32 {
        if matches!(self.spans, ProjectionSpans::Identity(_)) {
            return offset as u32;
        }
        let index = self
            .spans
            .partition_point(|s| s.projected.end < offset as u32);
        self.upstream_at(index, offset)
    }
    /// `upstream` for ascending offsets: `cursor` is the span index of the
    /// previous call (start at 0). Projected ends strictly ascend.
    fn upstream_from(&self, cursor: &mut usize, offset: usize) -> u32 {
        if matches!(self.spans, ProjectionSpans::Identity(_)) {
            return offset as u32;
        }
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
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Profile {
    strict: u8,
    word: u8,
    ja_zh: bool,
}
impl Profile {
    // In field order: two strictness bits, three word bits and one locale
    // bit. Ascending set bits preserve the derived ordering of profiles.
    fn bit(self) -> u64 {
        1u64 << (self.strict << 4 | self.word << 1 | u8::from(self.ja_zh))
    }

    fn active(mut bits: u64) -> impl Iterator<Item = Self> {
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let index = bits.trailing_zeros() as u8;
            bits &= bits - 1;
            Some(Self {
                strict: index >> 4,
                word: (index >> 1) & 7,
                ja_zh: index & 1 != 0,
            })
        })
    }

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

// BK and NL are a small fixed set. CR and LF are handled separately.
fn is_mandatory_break(c: char) -> bool {
    matches!(c, '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

// CJ occurs only in kana blocks with these UTF-8 lead bytes. The scalar
// conformance test checks this filter and BK/NL against the linked ICU data.
fn starts_with_conditional_starter(text: &str) -> bool {
    matches!(text.as_bytes().first(), Some(0xe3 | 0xef | 0xf0))
        && text.chars().next().is_some_and(|c| {
            CodePointMapData::<props::LineBreak>::new().get(c)
                == props::LineBreak::ConditionalJapaneseStarter
        })
}

pub(crate) fn icu_graphemes(text: &str) -> impl Iterator<Item = usize> + '_ {
    let boundaries = GraphemeClusterSegmenter::new().segment_str(text);
    #[cfg(test)]
    let boundaries = tests::observe_graphemes(boundaries);
    boundaries
}

fn direct_graphemes(text: &str) -> Vec<u32> {
    // CRLF is the only ASCII pair that forms one grapheme.
    if text.is_ascii() && !text.contains('\r') {
        return (0..=text.len() as u32).collect();
    }
    // Cap the initial reservation for long combining sequences.
    let mut cuts = Vec::with_capacity(text.chars().count().min(1024) + 1);
    let gcb = CodePointMapData::<props::GraphemeClusterBreak>::new();
    for (at, c) in text.char_indices() {
        if gcb.get(c) != props::GraphemeClusterBreak::Other {
            // Adjacent Other scalars always break. Restart at the last
            // confirmed boundary so ICU sees the base of a combining or
            // emoji sequence, even when it starts at the end of the prefix.
            let start = cuts.pop().unwrap_or(0);
            cuts.extend(icu_graphemes(&text[start as usize..]).map(|cut| start + cut as u32));
            return cuts;
        }
        cuts.push(at as u32);
    }
    cuts.push(text.len() as u32);
    cuts
}

// With only ASCII letters, digits and spaces, normal breaking allows
// interior breaks exactly after runs of spaces. Keep both endpoints:
// a leading projected cut can follow controls in the original text.
fn simple_line_cuts(text: &str, profile: Profile) -> Option<impl Iterator<Item = usize> + '_> {
    if profile.strict != 0
        || profile.word != 0
        || !text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
    {
        return None;
    }
    let interior = text
        .as_bytes()
        .windows(2)
        .enumerate()
        .filter_map(|(i, pair)| (pair[0] == b' ' && pair[1] != b' ').then_some(i + 1));
    Some(
        std::iter::once(0)
            .chain(interior)
            .chain((!text.is_empty()).then_some(text.len())),
    )
}

/// Normal, single-style text without projections. Only interior cuts
/// coinciding with grapheme boundaries are used by the caller.
pub(crate) fn simple_breaks(text: &str, style: &InlineStyle, mut accept: impl FnMut(u32)) {
    let profile = Profile::new(style);
    debug_assert_eq!((profile.strict, profile.word), (0, 0));
    if style.text_wrap_mode == TextWrapMode::NoWrap {
        return;
    }
    let mut visit = |at: usize| {
        if at > 0 && at < text.len() && !starts_with_conditional_starter(&text[at..]) {
            accept(at as u32);
        }
    };
    if let Some(cuts) = simple_line_cuts(text, profile) {
        cuts.for_each(visit);
    } else {
        let cuts = line_segmenter(profile, LineBreakWordOption::Normal).segment_str(text);
        for at in AsciiTailored::new(text, cuts, true) {
            visit(at);
        }
    }
}

impl BreakAnalysis {
    /// Recreate the three identical boundary views of untransformed text.
    pub(crate) fn simple(opportunities: Vec<BreakOpportunity>) -> Self {
        Self {
            graphemes: opportunities.iter().map(|o| o.offset).collect(),
            distinct_starts: None,
            distinct_carets: None,
            authored_bidi_controls: Vec::new(),
            opportunities,
        }
    }
}

pub(crate) fn analyze_breaks(
    input: &Processed,
    styles: &[InlineStyle],
    warnings: &mut WarningSink,
) -> BreakAnalysis {
    let projection = Projection::new(input);
    let (graphemes, distinct_starts) = if matches!(projection.text, Cow::Borrowed(_)) {
        (direct_graphemes(&input.text), None)
    } else {
        let boundaries = icu_graphemes(&projection.text);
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
        let distinct = (typographic_starts != graphemes).then_some(typographic_starts);
        (graphemes, distinct)
    };
    let mut distinct_carets = distinct_starts
        .as_ref()
        .map(|starts| crate::sorted::merge_sorted_unique(&graphemes, starts));
    if !input.indivisible.is_empty() {
        distinct_carets
            .get_or_insert_with(|| graphemes.clone())
            .retain(|cut| {
                let index = input.indivisible.partition_point(|r| r.end <= *cut);
                !input
                    .indivisible
                    .get(index)
                    .is_some_and(|r| r.start < *cut && *cut < r.end)
            });
    }
    let mut opportunities: Vec<_> = graphemes
        .iter()
        .map(|offset| BreakOpportunity {
            offset: *offset,
            class: BreakClass::Prohibited,
            min_content: false,
        })
        .collect();
    let mut inline = [Profile::default(); 16];
    let mut heap;
    let profiles = if let Some(slice) = inline.get_mut(..styles.len()) {
        slice
    } else {
        heap = vec![Profile::default(); styles.len()];
        &mut heap[..]
    };
    for (slot, s) in profiles.iter_mut().zip(styles) {
        *slot = Profile::new(s);
        if s.hyphens == Hyphens::Auto {
            warnings.push(
                WarningKind::Unsupported,
                "automatic hyphenation unavailable; using manual soft hyphens",
            );
        }
    }
    let bits = input
        .items
        .iter()
        .filter(|i| {
            !i.text.is_empty()
                && !matches!(i.kind, ItemKind::OutOfFlow { .. } | ItemKind::BidiControl)
        })
        .fold(0, |bits, i| bits | profiles[i.style as usize].bit());
    let lb = CodePointMapData::<props::LineBreak>::new();
    let gc = CodePointMapData::<props::GeneralCategory>::new();
    // CSS Text 4 word-break:manual resolves SA letters as AL. Substitute AL
    // scalars of the same UTF-8 width so ICU applies all UAX #14 rules while
    // its returned byte offsets still index the original projection.
    let manual_text = Profile::active(bits)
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
    for profile in Profile::active(bits) {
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
            if profile.strict == 0 && starts_with_conditional_starter(&projection.text[at..]) {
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
        if let Some(cuts) = simple_line_cuts(segment_text, profile) {
            for at in cuts {
                mark(at, BreakClass::Allowed, false, &mut cursor);
            }
            continue;
        }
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
        if matches!(item.kind, ItemKind::ForcedBreak) || last.is_some_and(is_mandatory_break) {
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
                }) || input.text[pos as usize..]
                    .chars()
                    .next()
                    .is_some_and(is_mandatory_break)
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
        distinct_starts,
        authored_bidi_controls: projection.authored_bidi_controls,
        distinct_carets,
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
mod tests;

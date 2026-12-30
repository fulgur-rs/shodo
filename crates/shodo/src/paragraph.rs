//! Paragraphs: immutable results of `ParagraphBuilder::build`.

mod binding;
use binding::BoundParagraph;
mod build;
pub use build::PreparedStyle;
pub(crate) use build::compact;
#[cfg(test)]
mod edge_percent_tests;
#[cfg(test)]
mod edge_side_tests;
#[cfg(test)]
mod shared_input_tests;
#[cfg(test)]
mod spare_capacity_tests;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::analysis::bidi::{BidiParagraph, analyze_bidi};
use crate::analysis::units::{InlineBoxInfo, Unit, UnitList, build_units};
use crate::analysis::{Item, ItemKind, transform_input};
use crate::builder::ParagraphBuilder;
use crate::font::{FontCollection, WeakFontLayer};
use crate::geometry::{BaselineKind, Direction, Saturation, WritingMode};
use crate::limits::{LimitExceeded, LimitKind, Limits, Warning, WarningSink};
use crate::mapping::OffsetMapping;
use crate::node::{NodeId, Sides};
use crate::output::Line;
use crate::sanitize;
#[cfg(test)]
use crate::shape::shape_items_env;
use crate::shape::{GlyphStore, ShapedRun};
use crate::style::{InlineStyle, ParagraphStyle};

static NEXT_PARAGRAPH_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_ATOMIC_REVISION: AtomicU64 = AtomicU64::new(1);

/// Position in a paragraph where a line starts. Opaque and cheap to copy;
/// valid only for the paragraph that produced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BreakToken {
    pub(crate) para: u64,
    pub(crate) unit: u32,
    pub(crate) flags: u8,
}

impl BreakToken {
    pub(crate) const FIRST_LINE: u8 = 1;
    pub(crate) const AFTER_FORCED: u8 = 2;
}

/// Marks how many floats of a paragraph have been handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FloatCursor(pub(crate) u32);

impl FloatCursor {
    /// The cursor just before this float (for withdrawing it), or `None`
    /// for the first float.
    pub fn before(self) -> Option<FloatCursor> {
        self.0.checked_sub(1).map(FloatCursor)
    }
}

pub(crate) struct FirstLineData {
    pub(crate) data: Arc<ParagraphData>,
    /// The alternate has identical non-paint styles and therefore intrinsic geometry.
    pub(crate) intrinsic_geometry_reused: bool,
    /// Whether its immutable unit data can use the one-walk intrinsic geometry path.
    pub(crate) intrinsic_single_pass_safe: bool,
    /// Exact alternate-unit cursors in the normal set; absent cuts are prohibited.
    pub(crate) normal_cursors: Vec<Option<u32>>,
    pub(crate) alternate_cursors: Vec<(u32, u32)>,
}

impl FirstLineData {
    pub(crate) fn alternate_cursor(&self, normal: u32) -> Option<usize> {
        let index = self.alternate_cursors.partition_point(|(u, _)| *u < normal);
        self.alternate_cursors
            .get(index)
            .filter(|(u, _)| *u == normal)
            .map(|(_, u)| *u as usize)
    }
}

pub(crate) struct ParagraphData {
    pub(crate) ruby: crate::ruby::prepare::RubyData,
    #[cfg(test)]
    pub(crate) spacing_setup_visits: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) baseline_queries: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) cluster_queries: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) cursor_queries: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) window_queries: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) edge_shape_calls: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) edge_shape_bytes: std::sync::atomic::AtomicUsize,
    pub(crate) first_line: Option<FirstLineData>,
    /// Unresolved input of a paragraph with percentage inline edges; absent
    /// for every other paragraph.
    pub(crate) edge_template: Option<Arc<ParagraphBuilder>>,
    /// Basis the percentage edges were resolved against (0 without them).
    pub(crate) edge_basis: f32,
    pub(crate) source_spans: Vec<crate::mapping::TransformSpan>,
    pub(crate) id: u64,
    /// Shared with the paragraphs built before and after it with the same
    /// context when they have the same style.
    pub(crate) style: Arc<ParagraphStyle>,
    /// Shared like [`Self::style`].
    pub(crate) limits: Arc<Limits>,
    pub(crate) text: String,
    pub(crate) items: Vec<Item>,
    pub(crate) styles: Arc<Vec<InlineStyle>>,
    pub(crate) combine_spans: Vec<crate::analysis::combine::CombineSpan>,
    pub(crate) combine_geometry: crate::analysis::combine::Geometry,
    pub(crate) style_metrics: Vec<crate::line::font_metrics::StyleMetrics>,
    /// Root line-over/under font edges without leading (public text metrics).
    pub(crate) root_font_extents: (f32, f32),
    /// Root strut edges including leading, resolved once per paragraph dataset.
    pub(crate) root_line_extents: (f32, f32),
    /// The struts that block-level boxes pushed with their own strut set
    /// for the lines after them, in text order. Only changes are recorded.
    pub(crate) block_struts: Vec<BlockStrut>,
    pub(crate) autospace_spaces: Vec<(f32, f32)>,
    pub(crate) unit_spacing: Vec<crate::line::spacing::UnitSpacing>,
    /// Immutable selected-width tables, prepared during finalization.
    pub(crate) width_index: Option<Arc<crate::line::range::Index>>,
    pub(crate) spacing_summaries: crate::line::spacing::Summaries,
    pub(crate) punctuation: Vec<crate::line::punctuation::Punctuation>,
    pub(crate) last_content_unit: Option<usize>,
    pub(crate) internal_autospace_gaps: Vec<crate::line::autospace::Gap>,
    /// Whether any unit boundary can carry letter or word spacing,
    /// punctuation spacing or autospace. When it cannot, every boundary
    /// term of a spacing summary join is zero and joins skip computing it
    /// (unless the paragraph has a first-line dataset, whose edges can reach
    /// a join with this data).
    /// It stays `true` while the summaries themselves are being built.
    pub(crate) needs_spacing: bool,
    pub(crate) spacing_tree: crate::line::autospace::Tree,
    pub(crate) glyphs: GlyphStore,
    /// First unit of each shaping cluster, only stored separately when a
    /// cluster spans multiple selectable units.
    separate_clusters: Vec<u32>,
    pub(crate) selectable_clusters: Vec<u32>,
    pub(crate) shaping_barriers: Vec<u32>,
    pub(crate) glyph_clusters: Vec<u32>,
    /// Unit index and node, in float ordinal order.
    pub(crate) floats: Vec<(u32, NodeId)>,
    pub(crate) runs: Vec<ShapedRun>,
    pub(crate) shape_items: Vec<crate::analysis::itemize::ShapeItem>,
    pub(crate) shape_features: crate::shape::FeatureSets,
    pub(crate) breaks: crate::analysis::breaks::BreakAnalysis,
    pub(crate) units: Vec<Unit>,
    pub(crate) boxes: Vec<InlineBoxInfo>,
    pub(crate) clone_widths: Vec<[crate::line::decoration::CloneWidth; 2]>,
    /// Coordinate direction of the block; independent of plaintext paragraphs.
    pub(crate) base_level: u8,
    pub(crate) bidi_paragraphs: Vec<BidiParagraph>,
    pub(crate) mapping: Option<OffsetMapping>,
    pub(crate) fonts: FontCollection,
    pub(crate) generations: (u64, Option<u64>),
    pub(crate) font_layer: WeakFontLayer,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) baselines: HashMap<NodeId, BaselineKind>,
}

/// The styles and limits of the paragraphs a context built last.
///
/// Paragraphs of one block of content, such as the cells of a table, are
/// mostly given the same style and limits, so each shares the previous
/// paragraph's instead of holding a copy. Styles are the same when no
/// property tells them apart, the sign of a zero and the payload of a NaN
/// included, which is how a builder interns its inline styles.
#[derive(Debug, Default)]
pub(crate) struct SharedInputs {
    /// The two styles used last, the latest first: a paragraph with a
    /// first-line style is built from two.
    styles: [Option<SharedStyle>; 2],
    limits: Option<Arc<Limits>>,
}

#[derive(Debug)]
struct SharedStyle {
    paragraph: Arc<ParagraphStyle>,
    // A style can own large family lists. Keep only a weak reference to
    // the single-entry table so the last paragraph releases those buffers.
    root: std::sync::Weak<Vec<InlineStyle>>,
}

impl SharedInputs {
    fn styles(
        &mut self,
        style: ParagraphStyle,
        mut styles: Vec<InlineStyle>,
    ) -> (Arc<ParagraphStyle>, Arc<Vec<InlineStyle>>) {
        if let Some(i) = self.styles.iter().position(|last| {
            last.as_ref()
                .is_some_and(|s| same_paragraph_style(&s.paragraph, &style))
        }) {
            self.styles.swap(0, i);
        } else {
            self.styles.swap(0, 1);
            self.styles[0] = Some(SharedStyle {
                paragraph: Arc::new(style),
                root: std::sync::Weak::new(),
            });
        }
        let entry = self.styles[0].as_mut().unwrap();
        // The normal and first-line roots are synchronized with their
        // sanitized first entries. Other entries can differ independently.
        if let [root] = styles.as_slice() {
            debug_assert!(crate::builder::same_inline(root, &entry.paragraph.root));
            if let Some(table) = entry.root.upgrade() {
                return (Arc::clone(&entry.paragraph), table);
            }
        }
        // Keep the Vec backing allocation. Converting a large table into
        // an Arc slice would copy every style during finalization.
        trim(&mut styles);
        let table = Arc::new(styles);
        if table.len() == 1 {
            entry.root = Arc::downgrade(&table);
        }
        (Arc::clone(&entry.paragraph), table)
    }

    pub(crate) fn limits(&mut self, limits: &Limits) -> Arc<Limits> {
        match &self.limits {
            Some(last) if **last == *limits => last.clone(),
            _ => self.limits.insert(Arc::new(limits.clone())).clone(),
        }
    }
}

fn same_paragraph_style(a: &ParagraphStyle, b: &ParagraphStyle) -> bool {
    use crate::builder::same_inline;
    let ParagraphStyle {
        writing_mode,
        direction,
        unicode_bidi_plaintext,
        root,
        first_line,
        line_height_quirk,
        force_root_strut,
    } = a;
    *writing_mode == b.writing_mode
        && *direction == b.direction
        && *unicode_bidi_plaintext == b.unicode_bidi_plaintext
        && *line_height_quirk == b.line_height_quirk
        && *force_root_strut == b.force_root_strut
        && same_inline(root, &b.root)
        && match (first_line, &b.first_line) {
            (None, None) => true,
            (Some(a), Some(b)) => same_inline(a, b),
            _ => false,
        }
}

/// The most bytes a vector may hold for [`trim`] to move it.
const TRIM_BYTES: usize = 1024;

/// Trim small vectors and large overestimates such as glyphs coalesced into units.
pub(crate) fn trim<T>(values: &mut Vec<T>) {
    if std::mem::size_of_val(values.as_slice()) <= TRIM_BYTES
        || values.capacity() > values.len().saturating_mul(2)
    {
        values.shrink_to_fit();
    }
}

/// The strut of the lines after a block-level box inside inline content.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlockStrut {
    /// Text offset of the block-level box.
    pub(crate) token: u32,
    /// Strut edges including leading, like `ParagraphData::root_line_extents`.
    pub(crate) line: (f32, f32),
    /// Font edges without leading, like `ParagraphData::root_font_extents`.
    pub(crate) font: (f32, f32),
}

impl ParagraphData {
    pub(crate) fn shaping_clusters(&self) -> &[u32] {
        if self.separate_clusters.is_empty() {
            &self.selectable_clusters
        } else {
            &self.separate_clusters
        }
    }

    /// The unit the paragraph's first formatted line starts at: after the
    /// start of a leading block whose lines are the paragraph's, or at the
    /// paragraph's start.
    pub(crate) fn first_line_start(&self) -> usize {
        usize::from(matches!(
            self.units.first().map(|u| &u.kind),
            Some(crate::analysis::units::UnitKind::BlockInInline {
                holds_lines: true,
                ..
            })
        ))
    }

    /// The strut edges of the root inline box for a line that starts at
    /// `unit`: those of the last block-level box before it that set its own
    /// strut, or the paragraph's root strut.
    pub(crate) fn root_line_extents_at(&self, unit: usize) -> (f32, f32) {
        self.block_strut_at(unit)
            .map_or(self.root_line_extents, |s| s.line)
    }

    /// Distances from the root baseline to the line-over and line-under
    /// edges that `text-box-edge` names, for a line that starts at `unit`.
    /// Each metric is taken as its offset from the ascent or descent of the
    /// root style's primary font, so in vertical text it keeps its place
    /// relative to the text edges around the central baseline; there the
    /// ideographic em box is centered on the baseline.
    pub(crate) fn root_text_box_edges(&self, unit: usize) -> (f32, f32) {
        use crate::style::TextEdge;
        let root = &self.style_metrics[0];
        let font = root.metrics;
        let (ascent, descent) = self.root_font_extents_at(unit);
        let central = self
            .style
            .writing_mode
            .is_upright(self.styles[0].text_orientation);
        let edge = self.styles[0].text_box_edge;
        let over = match edge.over {
            TextEdge::Ideographic if central => root.size / 2.0,
            TextEdge::Ideographic => ascent - (font.ascent - root.em_ascent),
            TextEdge::Cap => ascent - (font.ascent - font.cap_height),
            TextEdge::Ex => ascent - (font.ascent - font.x_height),
            TextEdge::Text | TextEdge::Alphabetic => ascent,
        };
        let under = match edge.under {
            TextEdge::Ideographic if central => root.size / 2.0,
            TextEdge::Ideographic => descent - (font.descent - (root.size - root.em_ascent)),
            TextEdge::Alphabetic => descent - font.descent,
            TextEdge::Text | TextEdge::Cap | TextEdge::Ex => descent,
        };
        (over, under)
    }

    /// Whether a unit from `unit` on puts content in a line: text, an
    /// atomic inline, a tab, a forced break, a block-level box, or an inline
    /// box edge with padding, border or margin, which keeps a line from
    /// being empty. The scan stops at the first one.
    pub(crate) fn has_content_from(&self, unit: usize) -> bool {
        use crate::analysis::units::UnitKind;
        self.units.get(unit..).is_some_and(|units| {
            units.iter().any(|unit| match unit.kind {
                UnitKind::Open { box_index } => {
                    let e = self.boxes[box_index as usize].edges;
                    e.inline_start_total() != 0.0 || self.has_block_edges(box_index)
                }
                UnitKind::Close { box_index } => {
                    let e = self.boxes[box_index as usize].edges;
                    e.inline_end_total() != 0.0 || self.has_block_edges(box_index)
                }
                UnitKind::Float { .. } | UnitKind::Absolute { .. } | UnitKind::BidiControl => false,
                _ => true,
            })
        })
    }

    /// Whether the inline box `box_index` has block-axis padding or border.
    fn has_block_edges(&self, box_index: u32) -> bool {
        let e = self.boxes[box_index as usize].edges;
        e.border.block_start != 0.0
            || e.border.block_end != 0.0
            || e.padding.block_start != 0.0
            || e.padding.block_end != 0.0
    }

    /// The root font edges without leading, like [`Self::root_font_extents`],
    /// for a line that starts at `unit`.
    pub(crate) fn root_font_extents_at(&self, unit: usize) -> (f32, f32) {
        self.block_strut_at(unit)
            .map_or(self.root_font_extents, |s| s.font)
    }

    fn block_strut_at(&self, unit: usize) -> Option<&BlockStrut> {
        if self.block_struts.is_empty() {
            return None;
        }
        // Text offsets, unlike unit indices, survive the slicing of shaped
        // clusters into several units after the paragraph is built.
        let offset = self
            .units
            .get(unit)
            .map_or(self.text.len() as u32, |u| u.text.start);
        let i = self.block_struts.partition_point(|s| s.token < offset);
        i.checked_sub(1).map(|i| &self.block_struts[i])
    }

    /// The limits, as a copy of its own once it is changed.
    #[cfg(test)]
    pub(crate) fn limits_mut(&mut self) -> &mut Limits {
        Arc::make_mut(&mut self.limits)
    }

    /// Give back the room its small vectors grew beyond their lengths. A
    /// paragraph is not extended once it is built, and a vector grows to
    /// four elements on its first push, so a paragraph of a few words would
    /// otherwise keep several times the room its data needs. Larger vectors
    /// keep spare capacity up to the size of their contents.
    pub(crate) fn release_spare_capacity(&mut self) {
        if self.text.len() <= TRIM_BYTES {
            self.text.shrink_to_fit();
        }
        trim(&mut self.source_spans);
        trim(&mut self.items);
        trim(&mut self.combine_spans);
        trim(&mut self.style_metrics);
        trim(&mut self.autospace_spaces);
        trim(&mut self.unit_spacing);
        trim(&mut self.punctuation);
        trim(&mut self.internal_autospace_gaps);
        trim(&mut self.separate_clusters);
        trim(&mut self.selectable_clusters);
        trim(&mut self.shaping_barriers);
        trim(&mut self.glyph_clusters);
        trim(&mut self.floats);
        trim(&mut self.runs);
        trim(&mut self.shape_items);
        trim(&mut self.units);
        trim(&mut self.boxes);
        trim(&mut self.clone_widths);
        trim(&mut self.bidi_paragraphs);
        trim(&mut self.warnings);
        let glyphs = &mut self.glyphs;
        trim(&mut glyphs.id);
        trim(&mut glyphs.advance);
        trim(&mut glyphs.pen);
        trim(&mut glyphs.offsets);
        trim(&mut glyphs.cluster);
        trim(&mut glyphs.flags);
        let breaks = &mut self.breaks;
        trim(&mut breaks.graphemes);
        breaks.trim_extra_cuts();
        trim(&mut breaks.authored_bidi_controls);
        trim(&mut breaks.opportunities);
    }

    /// Center a composition on its containing inline's text-over/under edges,
    /// before the inline's vertical-align displacement is applied.
    pub(crate) fn combine_center_shift(&self, style: u32) -> f32 {
        let metrics = self.style_metrics[style as usize];
        let (over, under) = metrics.ascent_descent(
            self.style
                .writing_mode
                .is_upright(self.styles[style as usize].text_orientation),
        );
        -(over - under) / 2.0
    }

    pub(crate) fn combine_at_text(
        &self,
        offset: u32,
    ) -> Option<&crate::analysis::combine::CombineSpan> {
        let index = self
            .combine_spans
            .partition_point(|span| span.text.end <= offset);
        self.combine_spans
            .get(index)
            .filter(|span| span.text.start <= offset)
    }

    pub(crate) fn bidi_paragraph_at_unit(&self, unit: usize) -> Option<&BidiParagraph> {
        let pos = self.units.get(unit)?.text.start;
        self.bidi_paragraph_at_text(pos)
    }

    pub(crate) fn bidi_paragraph_at_text(&self, pos: u32) -> Option<&BidiParagraph> {
        let index = self.bidi_paragraphs.partition_point(|p| p.text.end <= pos);
        self.bidi_paragraphs.get(index)
    }

    pub(crate) fn baseline_kind(&self, node: NodeId) -> Option<BaselineKind> {
        #[cfg(test)]
        self.baseline_queries.fetch_add(1, Ordering::Relaxed);
        self.baselines.get(&node).copied()
    }
}

/// The analyzed and shaped inline content of one block container.
/// Immutable; clones share data and keep the same id.
///
/// # Choosing a line layout API
///
/// | Requirement | API | Caller responsibility |
/// | --- | --- | --- |
/// | Collect all lines at a fixed width | [`Self::break_all`] | Supply atomic sizes; floats are zero-width anchors and blocks have no extent. |
/// | Vary constraints through an iterator | [`Self::lines`] | Return a new constraint after float/height events; retain external placement state. |
/// | Control retries, pagination or float placement directly | [`Self::next_line`] | Advance accepted tokens and block offsets; retry rejected tokens with changed constraints. |
/// | Use balanced or pretty fixed-width breaks | [`Self::plan_breaks`] then [`Self::next_line`] or [`Self::lines`] | Set [`LineConstraint::break_plan`] and keep the plan's inputs unchanged. |
///
/// Start at [`Self::start_token`]. Only accepting a line advances to
/// [`Line::break_token`]; retrying a height-limited line keeps the current token.
/// [`LineResult`] describes other outcomes. Always slice [`Line::text`] with
/// [`Line::text_range`], since first-line transformations can select a different
/// processed-text dataset from [`Self::text`].
#[derive(Clone)]
pub struct Paragraph {
    pub(crate) data: ParagraphRepr,
}

/// Shared by paragraphs and their accepted lines. Rebinding changes ownership
/// metadata without adding a second strong reference to every line.
#[derive(Clone)]
pub(crate) enum ParagraphRepr {
    Full(Arc<ParagraphData>),
    Compact(Arc<compact::CompactParagraph>),
    Bound(Arc<BoundParagraph>),
}

impl ParagraphRepr {
    pub(crate) fn compact(&self) -> Option<&compact::CompactParagraph> {
        // Only an original paragraph is eligible for rebinding.
        let base = self.binding().map_or(self, |b| &b.base);
        match base {
            Self::Compact(data) => Some(data),
            _ => None,
        }
    }

    pub(crate) fn binding(&self) -> Option<&BoundParagraph> {
        match self {
            Self::Bound(bound) => Some(bound),
            Self::Full(_) | Self::Compact(_) => None,
        }
    }

    pub(crate) fn mapping(&self) -> Option<&OffsetMapping> {
        match self {
            Self::Bound(bound) => bound.mapping.as_ref(),
            Self::Full(data) => data.mapping.as_ref(),
            Self::Compact(data) => data.mapping_enabled.then(|| data.mapping()),
        }
    }
}

impl std::ops::Deref for ParagraphRepr {
    type Target = Arc<ParagraphData>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Full(data) => data,
            Self::Compact(data) => data.full(),
            Self::Bound(bound) => &bound.base,
        }
    }
}

// Only test oracles mutate uniquely held data to force the reference path.
#[cfg(test)]
impl std::ops::DerefMut for ParagraphRepr {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let Self::Full(data) = self else {
            panic!("expected unbound paragraph")
        };
        data
    }
}

/// Context-free analysis of a paragraph, ready to be shaped with a
/// [`crate::LayoutContext`] and a [`FontCollection`].
///
/// Create one with [`ParagraphBuilder::analyze`], then call [`Self::shape`]
/// when a shaping context is available. The analysis owns its input and can be
/// moved between threads before shaping.
pub struct ParagraphAnalysis {
    pub(crate) state: build::BuildAnalysis,
    pub(crate) ledger: crate::limits::ledger::LimitsLedger,
}

impl fmt::Debug for Paragraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Paragraph")
            .field("id", &self.id())
            .field("text", &self.text())
            .finish()
    }
}

impl Paragraph {
    pub(crate) fn from_full(data: Arc<ParagraphData>) -> Self {
        Self {
            data: ParagraphRepr::Full(data),
        }
    }

    pub fn id(&self) -> u64 {
        match &self.data {
            ParagraphRepr::Full(data) => data.id,
            ParagraphRepr::Compact(data) => data.id,
            ParagraphRepr::Bound(bound) => bound.id,
        }
    }

    /// Start line layout at the beginning of this paragraph.
    /// The token is valid for this paragraph and its clones. To continue after
    /// an accepted line, use [`Line::break_token`]; to restart layout at a new
    /// width, use a fresh start token.
    pub fn start_token(&self) -> BreakToken {
        BreakToken {
            para: self.id(),
            unit: 0,
            flags: BreakToken::FIRST_LINE,
        }
    }

    /// (shared layer, document layer) font generations at build time. If
    /// the collection's current generations differ, rebuild the paragraph.
    pub fn font_generations(&self) -> (u64, Option<u64>) {
        self.data
            .compact()
            .map_or_else(|| self.data.generations, |data| data.root.generations)
    }

    /// The font layer this paragraph was built with. Compare its ID with a
    /// collection's [`FontCollection::layer_handle`] when checking whether a
    /// paragraph belongs to that collection.
    pub fn font_layer_handle(&self) -> WeakFontLayer {
        self.data.compact().map_or_else(
            || self.data.font_layer.clone(),
            |data| data.root.font_layer.clone(),
        )
    }

    /// Whether either font layer has changed since this paragraph was built.
    pub fn font_is_stale(&self) -> bool {
        let fonts = self
            .data
            .compact()
            .map_or_else(|| &self.data.fonts, |data| &data.root.fonts);
        fonts.generations() != self.font_generations()
    }

    pub fn warnings(&self) -> &[Warning] {
        if self.data.compact().is_some() {
            &[]
        } else {
            &self.data.warnings
        }
    }

    pub fn offset_mapping(&self) -> Option<&OffsetMapping> {
        self.data.mapping()
    }

    /// The processed text (after white-space collapsing).
    ///
    /// Each atomic inline and out-of-flow anchor is represented by U+FFFC
    /// OBJECT REPLACEMENT CHARACTER. Out-of-flow anchors are transparent to
    /// white-space collapsing; atomics stop a collapsing run.
    pub fn text(&self) -> &str {
        self.data
            .compact()
            .map_or_else(|| self.data.text.as_str(), |data| &*data.text)
    }

    /// Which baseline of atomic inline `node` the caller must supply in
    /// `AtomicSizes`: the dominant baseline of its parent inline box.
    pub fn required_baseline(&self, node: NodeId) -> Option<BaselineKind> {
        self.data.baseline_kind(node)
    }

    /// Whether some inline box has a nonzero percentage margin or padding,
    /// recorded with [`ParagraphBuilder::set_inline_edge_percents`], or an
    /// edge resolver recorded with
    /// [`ParagraphBuilder::set_inline_edge_resolver`]. Inline
    /// boxes inside ruby annotation content count too; their percentages
    /// resolve against the same basis.
    ///
    /// Such a paragraph lays out its percentages against
    /// [`Self::edge_basis`]; use [`Self::with_edge_basis`] to lay it out
    /// against the containing block's inline size.
    pub fn has_percent_edges(&self) -> bool {
        self.data.compact().is_none() && self.data.edge_template.is_some()
    }

    /// The basis that percentage inline edges were resolved against: `0` for
    /// a paragraph built by [`ParagraphBuilder::build`] or
    /// [`crate::ParagraphAnalysis::shape`], and for a paragraph without
    /// percentage edges.
    pub fn edge_basis(&self) -> f32 {
        if self.data.compact().is_some() {
            return 0.0;
        }
        self.data.edge_basis
    }

    /// The paragraph with its percentage margins and padding resolved against
    /// `basis`, normally the containing block's inline size in px.
    ///
    /// Without percentage edges this returns a clone with the same
    /// [`Self::id`]. Otherwise the recorded input is analyzed and shaped again
    /// with each side's length set to its px part plus `percent * basis`,
    /// plus the lengths an edge resolver returns for `basis` (padding below
    /// zero becomes zero), including the first-line dataset.
    /// The result has a new id, so break tokens and plans of this paragraph
    /// are not valid for it. It still reports [`Self::has_percent_edges`] and
    /// keeps the original input: calling this again on the result resolves
    /// against the new basis, not on top of the previous one. Shaping is the
    /// same for every basis. Keep using the paragraph built with basis `0`
    /// for [`Self::intrinsic_sizes`], where percentages contribute nothing
    /// and resolvers contribute their lengths at basis `0`.
    ///
    /// A non-finite or negative `basis` is treated as `0` and a basis above
    /// `1e7` px is clamped; both are reported in the result's warnings.
    ///
    /// # Errors
    ///
    /// Returns [`LimitExceeded`] if the rebuild exceeds the configured limits.
    pub fn with_edge_basis(
        &self,
        basis: f32,
        cx: &mut crate::LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        if self.data.compact().is_some() {
            return Ok(self.clone());
        }
        let Some(template) = &self.data.edge_template else {
            return Ok(self.clone());
        };
        let mut builder = ParagraphBuilder::clone(template);
        builder.edge_basis = sanitize::edge_basis(basis, &mut builder.warnings);
        builder.edge_template = Some(Arc::clone(template));
        builder.build(cx, fonts)
    }
}

macro_rules! first_line_properties {
    ($copy:ident) => {
        $copy!(
            font_families,
            font_size,
            font_weight,
            font_width,
            font_style,
            font_variations,
            font_features,
            font_kerning,
            font_variant_ligatures,
            font_variant_caps,
            font_variant_numeric,
            font_variant_east_asian,
            font_variant_position,
            font_variant_alternates,
            font_optical_sizing,
            font_synthesis,
            font_size_adjust,
            lang,
            line_height,
            letter_spacing,
            word_spacing,
            word_spacing_percent,
            text_transform,
            word_space_transform,
            text_emphasis
        );
    };
}

pub(crate) fn first_line_style(
    original: &InlineStyle,
    root: &InlineStyle,
    first: &InlineStyle,
) -> InlineStyle {
    let mut result = original.clone();
    macro_rules! inherit {
        ($($field:ident),* $(,)?) => { $(if original.$field == root.$field { result.$field = first.$field.clone(); })* };
    }
    first_line_properties!(inherit);
    macro_rules! inherit_paint {
        ($($field:ident),*) => { $(if original.paint.$field == root.paint.$field {
            result.paint.$field = first.paint.$field;
        })* };
    }
    inherit_paint!(color, underline, strikethrough);
    result
}

fn resolved_first_line_style(original: &InlineStyle, resolved: &InlineStyle) -> InlineStyle {
    let mut result = original.clone();
    macro_rules! copy {
        ($($field:ident),* $(,)?) => { $(result.$field = resolved.$field.clone();)* };
    }
    first_line_properties!(copy);
    result.paint = resolved.paint;
    result
}

/// Size of an atomic inline (image, inline-block), supplied by the caller
/// before line layout. `baseline` is measured from the margin box's line-over
/// edge and must be of the kind reported by [`Paragraph::required_baseline`].
/// Line-over is the top edge in horizontal text, the physical right edge in
/// vertical-rl and vertical-lr, and the left edge in sideways-lr, so in
/// vertical-lr it lies toward block-end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtomicSize {
    pub inline_size: f32,
    pub block_size: f32,
    pub baseline: Option<f32>,
    pub margins: Sides,
}

/// Sizes of atomic inlines by node. The generation changes on every insert.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AtomicSizes {
    map: BTreeMap<NodeId, AtomicSize>,
    generation: u64,
    pub(crate) revision: u64,
}

impl AtomicSizes {
    pub const EMPTY: AtomicSizes = AtomicSizes {
        map: BTreeMap::new(),
        generation: 0,
        revision: 0,
    };

    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, node: NodeId, size: AtomicSize) {
        self.map.insert(node, size);
        self.generation = self.generation.wrapping_add(1);
        self.revision = NEXT_ATOMIC_REVISION.fetch_add(1, Ordering::Relaxed);
    }

    pub fn get(&self, node: NodeId) -> Option<&AtomicSize> {
        self.map.get(&node)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Minimum and maximum intrinsic inline sizes in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IntrinsicSizes {
    /// Inline size with all eligible soft wrapping opportunities taken.
    pub min_content: f32,
    /// Inline size without soft wrapping. For plain text with forced breaks,
    /// this is the width of the widest resulting line.
    pub max_content: f32,
}

/// Intrinsic margin-box widths supplied by the caller; do not add margins again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtomicIntrinsic {
    pub min_content: f32,
    pub max_content: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FloatSide {
    Left,
    Right,
    #[default]
    InlineStart,
    InlineEnd,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FloatClear {
    #[default]
    None,
    Left,
    Right,
    Both,
    InlineStart,
    InlineEnd,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FloatIntrinsic {
    pub min_content: f32,
    pub max_content: f32,
    pub side: FloatSide,
    pub clear: FloatClear,
}

/// Intrinsic margin-box widths of atomic inlines and floats by node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AtomicIntrinsics {
    pub(crate) atomics: BTreeMap<NodeId, AtomicIntrinsic>,
    pub(crate) floats: BTreeMap<NodeId, FloatIntrinsic>,
}
impl AtomicIntrinsics {
    pub const EMPTY: Self = Self {
        atomics: BTreeMap::new(),
        floats: BTreeMap::new(),
    };
    pub fn new() -> Self {
        Self::default()
    }
    pub fn insert_atomic(&mut self, node: NodeId, value: AtomicIntrinsic) {
        self.atomics.insert(node, value);
    }
    pub fn insert_float(&mut self, node: NodeId, value: FloatIntrinsic) {
        self.floats.insert(node, value);
    }
}

/// A precomputed set of break positions for `text-wrap: balance | pretty`.
/// Produced by [`Paragraph::plan_breaks`]; mismatching inputs safely fall
/// back to greedy layout.
#[derive(Clone, Debug, PartialEq)]
pub struct BreakPlan {
    pub(crate) para: u64,
    pub(crate) width: f32,
    pub(crate) atomics_generation: u64,
    pub(crate) atomics_revision: u64,
    pub(crate) options: crate::style::LineOptions,
    pub(crate) ends: Vec<u32>,
}

/// Occupied extents of a caller-managed element outside the inline stream.
///
/// Both distances are measured in px from the root dominant baseline returned
/// by [`Line::metrics`], toward line-over and line-under respectively. Over is
/// block-end in vertical-lr and block-start in the other writing modes. Resolve
/// any element-specific baseline alignment before supplying these distances.
/// Values are nonnegative, rounded to 1/64 px, and clamped to `1e7` px;
/// non-finite or negative values become zero, with diagnostic warnings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExternalLineMetrics {
    /// Occupied distance from the root baseline toward line-over.
    pub line_over: f32,
    /// Occupied distance from the root baseline toward line-under.
    pub line_under: f32,
}

/// Space available to one line.
#[derive(Clone, Copy, Debug)]
pub struct LineConstraint<'a> {
    /// Available logical inline size in px, after subtracting float insets.
    pub available_inline_size: f32,
    /// Inline-start inset from floats, relative to the content box. It may be
    /// negative to start the line before the content box, for example in a
    /// block-level box pulled out by a negative inline-start margin.
    pub inline_start_offset: f32,
    /// Block position of the line within the container; copied to the line.
    pub block_offset: f32,
    /// Maximum advance of this candidate line in px, not the total page size.
    /// For pagination, supply the remaining page height (or logical block
    /// extent in vertical writing). `None` permits an overflowing line.
    pub max_block_size: Option<f32>,
    /// Additional logical block-start space before a nonempty line's content.
    /// It is applied after internal vertical alignment and annotation layout:
    /// content and baselines move by this amount, and the line advance grows
    /// by the same amount without changing its block offset, text or breaks.
    /// Empty lines remain empty; forced breaks count as nonempty. The caller
    /// selects the target line and retains this input on retries. Managed
    /// floats remain caller-positioned; include the accepted line's
    /// [`Line::block_start_leading`] when placing its associated content.
    /// Out-of-flow anchors retain the line's unchanged flow block offset.
    /// Negative or non-finite values become zero, and positive values are
    /// rounded to 1/64 px and clamped to `1e7` px with diagnostic warnings.
    pub block_start_leading: f32,
    /// External occupied extents, for example an outside list marker.
    /// They enlarge existing nonempty lines without changing inline content,
    /// widths or breaks, and participate in height acceptance and annotation
    /// leading reservations. Empty lines remain empty; no line is synthesized.
    /// A forced break counts as nonempty. The caller selects the target line
    /// and supplies the same input on retries until that line is accepted.
    /// `None` disables the contribution. `Some` with zero extents still
    /// includes the baseline point and can affect negative half-leading.
    pub external_metrics: Option<ExternalLineMetrics>,
    /// Processed Unicode grapheme clusters per line. When set, normal line
    /// break opportunities, forced breaks, and available width do not end
    /// the line. Atomic inlines, preserved tabs, and newlines count as one
    /// each. Zero still accepts one indivisible unit so layout progresses.
    /// A shaping or transform group may exceed the limit.
    pub max_graphemes: Option<usize>,
    /// Last handled float in this paragraph. Retain the cursor returned by
    /// [`LineResult::FloatEncountered`] so a retry does not report it again.
    /// Update this together with external float placements when rolling back.
    pub floats_placed_through: Option<FloatCursor>,
    /// Optional fixed-width break plan from [`Paragraph::plan_breaks`].
    /// Mismatching paragraph, width, options, atomic sizes or float constraints
    /// cause a warning and greedy fallback.
    pub break_plan: Option<&'a BreakPlan>,
}

impl LineConstraint<'_> {
    /// Create a constraint with this available inline size and no height,
    /// grapheme or break-plan limit. Offsets start at zero and no float has
    /// been marked as placed.
    pub fn new(available_inline_size: f32) -> Self {
        Self {
            available_inline_size,
            inline_start_offset: 0.0,
            block_offset: 0.0,
            max_block_size: None,
            external_metrics: None,
            block_start_leading: 0.0,
            max_graphemes: None,
            floats_placed_through: None,
            break_plan: None,
        }
    }

    /// Build a line's available inline strip from physical float insets.
    ///
    /// `container_inline_size` is the container width in horizontal writing,
    /// or height in vertical/sideways writing. The two insets are left/right
    /// for horizontal writing and top/bottom otherwise. Both are subtracted
    /// from the available size; the inset on the logical inline-start side
    /// becomes [`Self::inline_start_offset`]. This also handles the reversed
    /// inline progression of `sideways-lr`.
    ///
    /// Supply the effective inline direction used for physical conversion
    /// (the direction reported by [`Line::used_direction`]); upright vertical
    /// text uses LTR. Negative or NaN insets are treated as zero, and the
    /// available size is clamped to zero when the insets overlap.
    /// Other fields have the same defaults as [`Self::new`].
    pub fn from_physical_insets(
        container_inline_size: f32,
        left_or_top: f32,
        right_or_bottom: f32,
        writing_mode: WritingMode,
        direction: Direction,
    ) -> Self {
        let left_or_top = left_or_top.max(0.0);
        let right_or_bottom = right_or_bottom.max(0.0);
        let (x, y) = crate::geometry::PhysicalConverter::new(
            writing_mode,
            direction,
            crate::geometry::PhysicalSize::default(),
        )
        .vector(1.0, 0.0);
        Self {
            inline_start_offset: if x < 0.0 || y < 0.0 {
                right_or_bottom
            } else {
                left_or_top
            },
            ..Self::new((container_inline_size - left_or_top - right_or_bottom).max(0.0))
        }
    }
}

/// Outcome of [`Paragraph::next_line`].
///
/// Accept [`Self::Line`] before advancing to its next token. Height and float
/// outcomes require changed constraints and a retry; repeating the same inputs
/// repeats the same outcome. See [`Paragraph::next_line`] for a pagination
/// example and [`Paragraph::lines`] for the iterator's event handling.
// Keep the public by-value line result without a heap allocation on every line.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
#[non_exhaustive]
pub enum LineResult {
    /// A candidate line. Accept it, advance to [`Line::break_token`] and add
    /// [`Line::block_size`] to the block offset. With floats, first inspect
    /// [`Line::displaced_floats`] and withdraw/retry displaced placements.
    Line(Line),
    /// No content is left.
    Done,
    /// The line would be taller than `max_block_size`.
    /// Retry the same token on a new page. If it still cannot fit at the page's
    /// start, retry with [`LineConstraint::max_block_size`] set to `None`.
    BlockSizeExceeded {
        /// Required advance of this line in logical px.
        needed_block_size: f32,
    },
    /// A float was reached; place it and call again from `line_start`.
    /// Carry `float_cursor` in [`LineConstraint::floats_placed_through`] and
    /// update the available inline strip from the caller's placements.
    FloatEncountered {
        node: NodeId,
        line_start: BreakToken,
        inline_position: f32,
        float_cursor: FloatCursor,
    },
    /// A block-level box inside inline content was reached; lay it out and
    /// continue from `token_after`.
    BlockInInline {
        node: NodeId,
        token_after: BreakToken,
    },
    /// The token belongs to another paragraph or is out of range.
    InvalidToken,
}

mod direct_cells;
pub use direct_cells::{CellGlyph, ShapedCell};

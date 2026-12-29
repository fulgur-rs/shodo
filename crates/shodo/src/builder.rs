//! Paragraph builders: record the inline content of one block container.

use crate::hashing::FastMap;
use std::ops::Range;
use std::sync::Arc;

use crate::context::LayoutContext;
use crate::font::FontCollection;
use crate::limits::{LimitExceeded, LimitKind, Limits, WarningKind, WarningSink};
use crate::node::{
    BasisEdges, InlineEdgePercents, InlineEdgeResolver, InlineEdges, NodeId, OutOfFlowKind,
    TextSource,
};
use crate::paragraph::Paragraph;
use crate::style::{InlineStyle, ParagraphStyle};

mod style_key;
pub(crate) use style_key::same_inline;

/// Input as recorded, before white-space processing.
#[derive(Clone, Debug)]
pub(crate) enum RawItem {
    RubyBoundary {
        ruby: u32,
        boundary: crate::ruby::builder::Boundary,
        node: Option<NodeId>,
        style: u32,
    },
    Text {
        source: TextSource,
        range: Range<u32>,
        style: u32,
    },
    Open {
        node: NodeId,
        style: u32,
        edges: InlineEdges,
        /// Percentage margin and padding; boxed and absent when all are zero,
        /// so ordinary items keep their size.
        percents: Option<Box<BasisEdges>>,
    },
    Close,
    Atomic {
        node: NodeId,
        style: u32,
        parent_style: u32,
        edges: InlineEdges,
    },
    OutOfFlow {
        node: NodeId,
        kind: OutOfFlowKind,
        style: u32,
    },
    BlockInInline {
        node: NodeId,
        style: u32,
        strut: Option<u32>,
        /// The box's own lines follow as lines of the paragraph.
        holds_lines: bool,
    },
    ForcedBreak {
        node: NodeId,
        style: u32,
        own_style: bool,
    },
}

/// Builds a [`crate::Paragraph`] from the inline content of a block
/// container.
///
/// Limits are checked on every call. After the first violation the builder
/// ignores further input without allocating, and `build` returns the error.
///
/// Use [`RichText`] when your input is a flat sequence of styled spans. This
/// builder accepts caller-defined [`NodeId`] and [`TextSource`] identities,
/// nested inline boxes, atomic inlines and out-of-flow anchors. It owns copies
/// of the recorded text and styles; the input borrows need not outlive it.
/// Text uses the innermost open inline's resolved style, or
/// [`ParagraphStyle::root`] when no inline is open. Resolve CSS inheritance and
/// relative lengths before supplying a style.
///
/// # Examples
///
/// Record nested inline boxes while preserving byte offsets in one source
/// string, `"Hello world!"`. Box identities and text-source identities are
/// supplied separately:
///
/// ```
/// use shodo::font::{FontCollection, FontOptions};
/// use shodo::limits::Limits;
/// use shodo::node::{InlineEdges, NodeId, TextSource};
/// use shodo::style::{FontStyle, ParagraphStyle};
/// use shodo::{LayoutContext, ParagraphBuilder};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let limits = Limits::default();
/// let fonts = FontCollection::with_options(&limits, FontOptions {
///     system_fonts: false,
///     ..FontOptions::default()
/// });
/// let style = ParagraphStyle::default();
/// let bold = shodo::style::InlineStyle {
///     font_weight: 700.0,
///     ..style.root.clone()
/// };
/// let bold_italic = shodo::style::InlineStyle {
///     font_style: FontStyle::Italic,
///     ..bold.clone()
/// };
/// let source_node = NodeId(1);
/// let mut builder = ParagraphBuilder::new(&style, &limits);
/// builder
///     .push_text(TextSource::Dom { node: source_node, offset: 0 }, "Hello ")
///     .open_inline(NodeId(10), &bold, InlineEdges::default())
///     .push_text(TextSource::Dom { node: source_node, offset: 6 }, "world")
///     .open_inline(NodeId(11), &bold_italic, InlineEdges::default())
///     .push_text(TextSource::Dom { node: source_node, offset: 11 }, "!")
///     .close_inline()
///     .close_inline();
/// let mut cx = LayoutContext::new();
/// let paragraph = builder.build(&mut cx, &fonts)?;
/// assert_eq!(paragraph.text(), "Hello world!");
/// # Ok(())
/// # }
/// ```
///
/// No font data is registered in this example: it exercises input construction
/// with missing-glyph fallback. Register a real face before rendering glyphs.
#[derive(Clone)]
pub struct ParagraphBuilder {
    pub(crate) style: ParagraphStyle,
    pub(crate) limits: Limits,
    pub(crate) text: String,
    pub(crate) items: Vec<RawItem>,
    /// Interned styles; index 0 is the paragraph's root style.
    pub(crate) styles: Vec<InlineStyle>,
    /// Explicit alternatives, keyed by the normal/alternate pair's index.
    /// Sparse storage adds no alternate style allocations to legacy inputs.
    pub(crate) first_line_styles: FastMap<u32, InlineStyle>,
    /// First-line px edges of inline boxes, keyed by the index of their open
    /// item in `items`. Sparse: boxes absent here keep their edges there.
    pub(crate) first_line_edges: FastMap<u32, InlineEdges>,
    style_index: crate::hashing::FastMap<u64, Vec<u32>>,
    /// Data and keys already retained by this builder, excluding ruby inputs.
    pub(crate) style_bytes: u64,
    /// Index of the most recently interned or reused style.
    last_interned: u32,
    /// Cumulative key work, including reuse that retains no new style bytes.
    style_work: style_key::Work,
    /// Style indices of the currently open inline boxes.
    pub(crate) stack: Vec<u32>,
    pub(crate) error: Option<LimitExceeded>,
    pub(crate) warnings: WarningSink,
    pub(crate) offset_mapping: bool,
    pub(crate) line_break_override: Option<Arc<crate::analysis::breaks::OverrideCallback>>,
    pub(crate) rubies: Vec<crate::ruby::builder::RubyInput>,
    pub(crate) ruby_cost: crate::ruby::builder::InputCost,
    pub(crate) ruby_annotation: bool,
    /// Basis that percentage edges of `items` resolve against during analysis.
    pub(crate) edge_basis: f32,
    /// Unresolved input retained by a paragraph with percentage edges, set
    /// when this builder re-resolves that input for another basis.
    pub(crate) edge_template: Option<Arc<ParagraphBuilder>>,
}

impl ParagraphBuilder {
    /// Start a paragraph with a resolved block/root style and resource limits.
    /// Both are copied. Text outside an open inline uses `style.root`.
    /// Construction can record a limit error; inspect [`Self::error`] or the
    /// result of [`Self::build`].
    pub fn new(style: &ParagraphStyle, limits: &Limits) -> Self {
        Self::with_root(&style.root, Some(style), limits)
    }

    pub(crate) fn from_inline_style(style: &InlineStyle, limits: &Limits) -> Self {
        Self::with_root(style, None, limits)
    }

    fn with_root(root: &InlineStyle, style: Option<&ParagraphStyle>, limits: &Limits) -> Self {
        let mut style_work = style_key::Work::default();
        let admission = Self::root_style_bytes(root, style, limits, &mut style_work);
        let mut styles = Vec::new();
        let paragraph = if admission.is_ok() {
            // Start with the admitted root. A single-style paragraph can
            // share its table without growing or trimming a four-slot buffer.
            styles = vec![root.clone()];
            style.cloned().unwrap_or_else(|| ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            })
        } else {
            ParagraphStyle::default()
        };
        Self {
            style: paragraph,
            limits: limits.clone(),
            text: String::new(),
            items: Vec::new(),
            styles,
            first_line_styles: FastMap::default(),
            first_line_edges: FastMap::default(),
            style_index: crate::hashing::FastMap::default(),
            style_bytes: admission.unwrap_or(0),
            last_interned: 0,
            style_work,
            stack: Vec::new(),
            error: admission.err(),
            warnings: WarningSink::new(limits.max_warnings),
            offset_mapping: true,
            line_break_override: None,
            rubies: Vec::new(),
            ruby_cost: Default::default(),
            ruby_annotation: false,
            edge_basis: 0.0,
            edge_template: None,
        }
    }

    fn root_style_bytes(
        root: &InlineStyle,
        style: Option<&ParagraphStyle>,
        limits: &Limits,
        work: &mut style_key::Work,
    ) -> Result<u64, LimitExceeded> {
        // Also bounds the family-descriptor walk used to size owned copies.
        work.reserve(
            (root, style.and_then(|s| s.first_line.as_ref())),
            limits.max_style_work,
        )?;
        let data = style
            .map_or_else(
                || crate::style::memory::inline(root),
                crate::style::memory::paragraph,
            )
            .saturating_add(crate::style::memory::inline(root));
        Limits::check(limits.max_style_bytes, LimitKind::StyleBytes, data)?;
        let total = data.saturating_add(style_key::BYTES);
        Limits::check(limits.max_style_bytes, LimitKind::StyleBytes, total)?;
        Ok(total)
    }

    /// The first limit violation, if any.
    pub fn error(&self) -> Option<LimitExceeded> {
        self.error
    }

    /// Whether to build an [`crate::mapping::OffsetMapping`] (default true).
    /// Disable it when offsets are never mapped back, for example for PDF.
    pub fn with_offset_mapping(&mut self, enabled: bool) -> &mut Self {
        self.offset_mapping = enabled;
        self
    }

    /// Override eligible soft line-break opportunities while building this
    /// paragraph. The callback receives the processed text and a UTF-8 byte
    /// boundary in it; it should return the same decision for the same input.
    /// Mandatory breaks, `nowrap`, and indivisible text are kept intact.
    /// First-line alternate styles may cause another callback pass.
    pub fn with_line_break_override<F>(&mut self, callback: F) -> &mut Self
    where
        F: for<'a> Fn(crate::LineBreakContext<'a>) -> crate::LineBreakOverride
            + Send
            + Sync
            + 'static,
    {
        self.line_break_override = Some(Arc::new(callback));
        self
    }

    /// Open a nested inline box and make `style` the current text style.
    /// `node` identifies the box in output fragments; text sources are supplied
    /// separately to [`Self::push_text`]. `edges` contains resolved logical
    /// margin, border and padding lengths. Close this box with
    /// [`Self::close_inline`] after recording its content.
    ///
    /// This method does not resolve inheritance. When
    /// [`ParagraphStyle::first_line`] is set, descendant values equal to the
    /// normal root use the value-based first-line fallback described there.
    /// Use [`Self::open_inline_with_first_line`] for exact caller-resolved
    /// normal and first-line styles.
    pub fn open_inline(
        &mut self,
        node: NodeId,
        style: &InlineStyle,
        edges: InlineEdges,
    ) -> &mut Self {
        self.open_inline_styles(node, style, None, edges)
    }

    /// Open an inline with caller-resolved normal and first-line styles.
    /// The supported first-line font/language/line-height/spacing/transform/
    /// emphasis properties and resolved paint (text color, underline and
    /// strike-through) use the supplied values exactly, including values equal
    /// to the normal root. Other formatting stays in `normal`.
    /// Resolve inheritance and relative values in the caller's cascade.
    /// An explicit alternative activates first-line layout even without a
    /// `ParagraphStyle::first_line` root override. Legacy `open_inline` keeps
    /// its documented value-based fallback; resolve every inline to avoid it.
    pub fn open_inline_with_first_line(
        &mut self,
        node: NodeId,
        normal: &InlineStyle,
        first_line: &InlineStyle,
        edges: InlineEdges,
    ) -> &mut Self {
        self.open_inline_styles(node, normal, Some(first_line), edges)
    }

    fn open_inline_styles(
        &mut self,
        node: NodeId,
        style: &InlineStyle,
        first_line: Option<&InlineStyle>,
        edges: InlineEdges,
    ) -> &mut Self {
        let depth = self.stack.len() as u64 + 1;
        if self.check(
            self.limits.max_nesting_depth,
            LimitKind::NestingDepth,
            depth,
        ) && self.reserve_item()
            && let Some(style) = self.intern_styles(style, first_line)
        {
            self.items.push(RawItem::Open {
                node,
                style,
                edges,
                percents: None,
            });
            self.stack.push(style);
        }
        self
    }

    /// Give the inline box opened by the immediately preceding
    /// [`Self::open_inline`] or [`Self::open_inline_with_first_line`] call
    /// percentage margins and padding, as fractions of the percentage basis
    /// (the containing block's inline size).
    ///
    /// Each side's used length is its px part from the box's [`InlineEdges`]
    /// plus `percent * basis`; resolved padding below zero becomes zero, while
    /// margins may stay negative. The built paragraph uses a basis of `0`, so
    /// percentages contribute nothing to it or to
    /// [`Paragraph::intrinsic_sizes`]. Call [`Paragraph::with_edge_basis`]
    /// with the definite basis before line layout. An inline side with a
    /// nonzero percentage separates shaping at that box boundary for every
    /// basis, so all resolved paragraphs share the same glyphs.
    ///
    /// Non-finite percentages become zero with a warning at build, and
    /// magnitudes above `1e5` (10,000,000%) are clamped. A call that does not
    /// directly follow an inline open is ignored with an
    /// [`WarningKind::UnbalancedInline`] warning. Percentages on atomic inlines
    /// are not recorded here; resolve them into the atomic's caller-supplied
    /// size instead.
    ///
    /// # Examples
    ///
    /// ```
    /// use shodo::limits::Limits;
    /// use shodo::node::{InlineEdgePercents, InlineEdges, NodeId, Sides, TextSource};
    /// use shodo::style::ParagraphStyle;
    /// use shodo::ParagraphBuilder;
    ///
    /// let style = ParagraphStyle::default();
    /// let mut builder = ParagraphBuilder::new(&style, &Limits::default());
    /// // padding-inline-start: calc(10% + 4px)
    /// let mut edges = InlineEdges::default();
    /// edges.padding.inline_start = 4.0;
    /// builder
    ///     .open_inline(NodeId(1), &style.root, edges)
    ///     .set_inline_edge_percents(InlineEdgePercents {
    ///         padding: Sides { inline_start: 0.1, ..Sides::default() },
    ///         ..InlineEdgePercents::default()
    ///     })
    ///     .push_text(TextSource::Generated { node: NodeId(1) }, "text")
    ///     .close_inline();
    /// ```
    pub fn set_inline_edge_percents(&mut self, percents: InlineEdgePercents) -> &mut Self {
        self.update_basis_edges("set_inline_edge_percents", |edges| {
            edges.percents = percents;
        })
    }

    /// Give the inline box opened by the immediately preceding
    /// [`Self::open_inline`] or [`Self::open_inline_with_first_line`] call
    /// margins and padding that depend nonlinearly on the percentage basis,
    /// such as `margin-inline-start: max(3px, 5%)`.
    ///
    /// The resolver's lengths add to the px parts from the box's
    /// [`InlineEdges`] and to the [`Self::set_inline_edge_percents`] parts,
    /// and resolve like them: at a basis of `0` in the built paragraph and in
    /// [`Paragraph::intrinsic_sizes`], and at the basis given to
    /// [`Paragraph::with_edge_basis`]. Non-finite lengths become zero with a
    /// warning. Either inline side of the box may change with the basis, so
    /// both separate shaping at the box boundary as a percentage would.
    ///
    /// A call that does not directly follow an inline open is ignored with an
    /// [`WarningKind::UnbalancedInline`] warning.
    ///
    /// # Examples
    ///
    /// ```
    /// use shodo::limits::Limits;
    /// use shodo::node::{InlineEdgeLengths, InlineEdgeResolver, InlineEdges, NodeId, Sides, TextSource};
    /// use shodo::style::ParagraphStyle;
    /// use shodo::ParagraphBuilder;
    ///
    /// let style = ParagraphStyle::default();
    /// let mut builder = ParagraphBuilder::new(&style, &Limits::default());
    /// // margin-inline-start: max(3px, 5%)
    /// builder
    ///     .open_inline(NodeId(1), &style.root, InlineEdges::default())
    ///     .set_inline_edge_resolver(InlineEdgeResolver::new(|basis| InlineEdgeLengths {
    ///         margin: Sides { inline_start: f32::max(3.0, 0.05 * basis), ..Sides::default() },
    ///         ..InlineEdgeLengths::default()
    ///     }))
    ///     .push_text(TextSource::Generated { node: NodeId(1) }, "text")
    ///     .close_inline();
    /// ```
    pub fn set_inline_edge_resolver(&mut self, resolver: InlineEdgeResolver) -> &mut Self {
        self.update_basis_edges("set_inline_edge_resolver", |edges| {
            edges.resolver = Some(resolver);
        })
    }

    /// Give the inline box opened by the immediately preceding
    /// [`Self::open_inline`] or [`Self::open_inline_with_first_line`] call
    /// other px margins, borders and padding on the paragraph's first line:
    /// `edges` there, and the [`InlineEdges`] of the open call on every other
    /// line.
    ///
    /// A box's first-line style can resolve its lengths differently, such as
    /// an `em` padding under a `::first-line` that changes the font size
    /// (CSS Pseudo-Elements 4 §2.1.2). Percentages and resolvers set with
    /// [`Self::set_inline_edge_percents`] and
    /// [`Self::set_inline_edge_resolver`] add to `edges` on the first line as
    /// they add to the open call's edges on the other lines.
    ///
    /// The first line is the first formatted line of the paragraph, laid out
    /// with its first-line styles: the box's fragments on that line, and the
    /// first-line part of [`Paragraph::intrinsic_sizes`], take these edges.
    /// Setting them activates first-line layout like an explicit first-line
    /// style. The edges count as one item against [`Limits::max_items`].
    /// A call that does not directly follow an inline open is ignored
    /// with an [`WarningKind::UnbalancedInline`] warning. Boxes inside ruby
    /// bases and annotations keep their open call's edges on every line.
    ///
    /// # Examples
    ///
    /// ```
    /// use shodo::limits::Limits;
    /// use shodo::node::{InlineEdges, NodeId, TextSource};
    /// use shodo::style::{InlineStyle, ParagraphStyle};
    /// use shodo::ParagraphBuilder;
    ///
    /// let style = ParagraphStyle::default();
    /// let first = InlineStyle { font_size: 32.0, ..style.root.clone() };
    /// let mut builder = ParagraphBuilder::new(&style, &Limits::default());
    /// // padding-inline-start: 1em, with a 16px font and 32px on the first line
    /// let mut edges = InlineEdges::default();
    /// edges.padding.inline_start = 16.0;
    /// let mut first_edges = edges;
    /// first_edges.padding.inline_start = 32.0;
    /// builder
    ///     .open_inline_with_first_line(NodeId(1), &style.root, &first, edges)
    ///     .set_first_line_edges(first_edges)
    ///     .push_text(TextSource::Generated { node: NodeId(1) }, "text")
    ///     .close_inline();
    /// ```
    ///
    /// [`Paragraph::intrinsic_sizes`]: crate::Paragraph::intrinsic_sizes
    pub fn set_first_line_edges(&mut self, edges: InlineEdges) -> &mut Self {
        if self.error.is_some() {
            return self;
        }
        match self.items.last() {
            Some(RawItem::Open { .. }) => {
                let index = (self.items.len() - 1) as u32;
                if let Some(stored) = self.first_line_edges.get_mut(&index) {
                    *stored = edges;
                } else if self.reserve_items(1) {
                    self.first_line_edges.insert(index, edges);
                }
            }
            _ => self.warnings.push(
                WarningKind::UnbalancedInline,
                "set_first_line_edges without a preceding open_inline ignored",
            ),
        }
        self
    }

    fn update_basis_edges(
        &mut self,
        what: &'static str,
        update: impl FnOnce(&mut BasisEdges),
    ) -> &mut Self {
        if self.error.is_some() {
            return self;
        }
        match self.items.last_mut() {
            Some(RawItem::Open { percents: slot, .. }) => {
                let mut edges = slot.take().map(|edges| *edges).unwrap_or_default();
                update(&mut edges);
                *slot = (!edges.is_empty()).then(|| Box::new(edges));
            }
            _ => self.warnings.push_lazy(WarningKind::UnbalancedInline, || {
                format!("{what} without a preceding open_inline ignored")
            }),
        }
        self
    }

    /// Close the innermost inline and restore its parent's text style.
    /// A close with no open inline is ignored with an
    /// [`WarningKind::UnbalancedInline`] warning. Boxes still open at
    /// [`Self::build`] or [`Self::analyze`] are closed with the same warning.
    pub fn close_inline(&mut self) -> &mut Self {
        if self.error.is_some() {
            return self;
        }
        if self.stack.is_empty() {
            self.warnings.push(
                WarningKind::UnbalancedInline,
                "close_inline without open_inline ignored",
            );
            return self;
        }
        if self.reserve_item() {
            self.items.push(RawItem::Close);
            self.stack.pop();
        }
        self
    }

    /// Copy text using the innermost open inline's style, or the root style.
    /// Empty text is ignored. Whitespace processing and text transformation
    /// happen during analysis, rather than during this call.
    ///
    /// [`TextSource::Dom`] uses a caller node and a UTF-8 byte offset within
    /// that node's original text, not within the paragraph. For multiple slices
    /// of one node, advance the source offset by their original byte lengths.
    /// [`TextSource::Generated`] records an owner without a DOM byte offset.
    /// Source positions are retained in [`Paragraph::offset_mapping`] unless
    /// disabled with [`Self::with_offset_mapping`].
    pub fn push_text(&mut self, source: TextSource, text: &str) -> &mut Self {
        if self.error.is_some() || text.is_empty() {
            return self;
        }
        let total = (self.text.len() as u64)
            .saturating_add(text.len() as u64)
            .saturating_add(self.ruby_cost.text);
        // Offsets are stored as u32, so that is a hard ceiling as well.
        let limit = self
            .limits
            .max_text_bytes
            .map_or(u64::from(u32::MAX), |l| l.min(u64::from(u32::MAX)));
        if self.check(Some(limit), LimitKind::TextBytes, total) && self.reserve_item() {
            let start = self.text.len() as u32;
            self.text.push_str(text);
            let style = self.current_style();
            self.items.push(RawItem::Text {
                source,
                range: start..self.text.len() as u32,
                style,
            });
        }
        self
    }

    /// Append an atomic inline, such as an image or inline-block.
    /// This records its identity, resolved style and box edges. Supply its
    /// margin-box size and required baseline separately through
    /// [`crate::AtomicSizes`] before line layout; see
    /// [`Paragraph::required_baseline`].
    pub fn push_atomic(
        &mut self,
        node: NodeId,
        style: &InlineStyle,
        edges: InlineEdges,
    ) -> &mut Self {
        if self.reserve_item()
            && let Some(style) = self.intern(style)
        {
            let parent_style = self.current_style();
            self.items.push(RawItem::Atomic {
                node,
                style,
                parent_style,
                edges,
            });
        }
        self
    }

    /// Append an out-of-flow anchor using the current inline style.
    /// Absolute positioning belongs to the caller. For a float, use
    /// [`Paragraph::next_line`] to receive the placement request and update
    /// the available line space before retrying.
    pub fn push_out_of_flow(&mut self, node: NodeId, kind: OutOfFlowKind) -> &mut Self {
        if self.reserve_item() {
            let style = self.current_style();
            self.items.push(RawItem::OutOfFlow { node, kind, style });
        }
        self
    }

    /// A block-level box inside inline content (CSS 2.1 §9.2.1.1).
    /// The lines after it, up to the next block-level box, have the root
    /// inline box's strut.
    pub fn push_block_in_inline(&mut self, node: NodeId) -> &mut Self {
        if self.reserve_item() {
            let style = self.current_style();
            self.items.push(RawItem::BlockInInline {
                node,
                style,
                strut: None,
                holds_lines: false,
            });
        }
        self
    }

    /// A block-level box inside inline content, like
    /// [`Self::push_block_in_inline`], after which the lines up to the next
    /// block-level box take their strut from `strut` instead of the root
    /// inline box. A caller that lays out the lines of a block container as
    /// lines of this paragraph uses it for that container's own strut
    /// (CSS 2.1 §10.8.1), which can be smaller than the paragraph's.
    pub fn push_block_in_inline_with_strut(
        &mut self,
        node: NodeId,
        strut: &InlineStyle,
    ) -> &mut Self {
        self.push_block_with_strut(node, strut, None, false)
    }

    /// The start of a block-level box inside inline content whose own lines
    /// follow as lines of this paragraph, up to the next block-level box,
    /// which ends it. The lines take their strut from `strut`, as with
    /// [`Self::push_block_in_inline_with_strut`].
    ///
    /// When the box is the first thing pushed to the paragraph, the first
    /// formatted line of the paragraph is the box's first line (CSS
    /// Pseudo-Elements 4 §2.1.1): the line after the box's start keeps
    /// first-line layout, with the paragraph's first-line styles and edges,
    /// its `text-indent` and its hanging punctuation, in line layout and in
    /// [`Paragraph::intrinsic_sizes`]. `first_line` is then the strut's style
    /// on that line; `None` takes the value-based fallback of
    /// [`Self::open_inline`]. Elsewhere the box ends a line like any
    /// block-in-inline.
    ///
    /// [`Paragraph::intrinsic_sizes`]: crate::Paragraph::intrinsic_sizes
    pub fn push_block_with_lines(
        &mut self,
        node: NodeId,
        strut: &InlineStyle,
        first_line: Option<&InlineStyle>,
    ) -> &mut Self {
        self.push_block_with_strut(node, strut, first_line, true)
    }

    fn push_block_with_strut(
        &mut self,
        node: NodeId,
        strut: &InlineStyle,
        first_line: Option<&InlineStyle>,
        holds_lines: bool,
    ) -> &mut Self {
        if self.reserve_item()
            && let Some(strut) = self.intern_styles(strut, first_line)
        {
            let style = self.current_style();
            self.items.push(RawItem::BlockInInline {
                node,
                style,
                strut: Some(strut),
                holds_lines,
            });
        }
        self
    }

    /// A forced line break such as `<br>`, using the current inline style.
    /// Under [`ParagraphStyle::line_height_quirk`], the containing inline
    /// box supplies the break's strut when no earlier content credits its
    /// metrics on this line. Use
    /// [`Self::push_forced_break_with_style`] for a break with its own style.
    pub fn push_forced_break(&mut self, node: NodeId) -> &mut Self {
        if self.reserve_item() {
            let style = self.current_style();
            self.items.push(RawItem::ForcedBreak {
                node,
                style,
                own_style: false,
            });
        }
        self
    }

    /// Append a forced line break with its own resolved inline style.
    ///
    /// Its font and line-height supply an independent strut. Under
    /// [`ParagraphStyle::line_height_quirk`], this strut contributes only when
    /// the break's parent has no other metrics on the line. Non-trimmed text,
    /// baseline atomics and inline edges credit the parent; top/bottom-aligned
    /// descendants may not. Content outside that parent does not credit it.
    /// Trimmed trailing spaces do not count as text. Text-free ancestor inline boxes
    /// do not gain a strut from this break. A break directly inside the root
    /// retains the root's ordinary forced-break strut rule. Without the quirk,
    /// root and ancestor struts continue to contribute normally.
    ///
    /// This does not open an inline box or change the style of following text.
    /// Styles are copied, interned and charged against the builder's limits.
    /// First-line inherited overrides apply as for other explicit inline
    /// styles. Read the ending break's identity and effective style through
    /// [`crate::Line::forced_break`]; clear and fragmentation remain caller work.
    ///
    /// # Examples
    ///
    /// ```
    /// use shodo::limits::Limits;
    /// use shodo::node::NodeId;
    /// use shodo::style::{InlineStyle, LineHeight, ParagraphStyle};
    /// use shodo::ParagraphBuilder;
    ///
    /// let mut builder = ParagraphBuilder::new(
    ///     &ParagraphStyle { line_height_quirk: true, ..Default::default() },
    ///     &Limits::default(),
    /// );
    /// let br_style = InlineStyle { line_height: LineHeight::Px(24.0), ..Default::default() };
    /// builder.push_forced_break_with_style(NodeId(7), &br_style);
    /// ```
    pub fn push_forced_break_with_style(&mut self, node: NodeId, style: &InlineStyle) -> &mut Self {
        if self.reserve_item()
            && let Some(style) = self.intern(style)
        {
            self.items.push(RawItem::ForcedBreak {
                node,
                style,
                own_style: true,
            });
        }
        self
    }

    pub(crate) fn current_style(&self) -> u32 {
        self.stack.last().copied().unwrap_or(0)
    }

    /// Restore the search hint after reusing an already imported style map.
    pub(crate) fn reuse_interned_style(&mut self, index: u32) {
        debug_assert!((index as usize) < self.styles.len());
        self.last_interned = index;
    }

    pub(crate) fn check(&mut self, limit: Option<u64>, kind: LimitKind, actual: u64) -> bool {
        if self.error.is_some() {
            return false;
        }
        match Limits::check(limit, kind, actual) {
            Ok(()) => true,
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }

    pub(crate) fn reserve_item(&mut self) -> bool {
        self.reserve_items(1)
    }

    /// Check that `more` items fit beside the recorded ones. A box's
    /// first-line edges count as one item.
    fn reserve_items(&mut self, more: u64) -> bool {
        let count = (self.items.len() as u64)
            .saturating_add(self.first_line_edges.len() as u64)
            .saturating_add(more)
            .saturating_add(self.ruby_cost.items);
        self.check(self.limits.max_items, LimitKind::Items, count)
    }

    fn intern(&mut self, style: &InlineStyle) -> Option<u32> {
        self.intern_styles(style, None)
    }

    pub(crate) fn reserve_style_work(
        &mut self,
        pair: (&InlineStyle, Option<&InlineStyle>),
    ) -> bool {
        if self.error.is_some() {
            return false;
        }
        match self.style_work.reserve(pair, self.limits.max_style_work) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    // The root and first distinct pair were already charged for their keys.
    // Build the buckets in insertion order only when the two hints can miss
    // an existing style. This also preserves the order of collision checks.
    fn index_initial_styles(&mut self) {
        debug_assert!(self.styles.len() <= 2);
        let root = style_key::fingerprint((&self.styles[0], None), self.style_index.hasher());
        self.style_index.insert(root, vec![0]);
        if let Some(style) = self.styles.get(1) {
            let pair = (style, self.first_line_styles.get(&1));
            let hash = style_key::fingerprint(pair, self.style_index.hasher());
            self.style_index.entry(hash).or_default().push(1);
        }
    }

    pub(crate) fn intern_styles(
        &mut self,
        style: &InlineStyle,
        first_line: Option<&InlineStyle>,
    ) -> Option<u32> {
        if self.error.is_some() {
            return None;
        }
        // Consecutive and nested elements usually share a style; compare
        // with the enclosing box's style and the last interned one before
        // building the map key, whose cost grows with the style's size.
        let pair = (style, first_line);
        let mut reserve = style_key::Work::repeated(pair, self.limits.max_style_work);
        for index in [self.current_style(), self.last_interned] {
            if let Err(error) = reserve(&mut self.style_work) {
                self.error = Some(error);
                return None;
            }
            if self.styles.get(index as usize).is_some_and(|stored| {
                style_key::Key((stored, self.first_line_styles.get(&index))) == style_key::Key(pair)
            }) {
                self.last_interned = index;
                return Some(index);
            }
        }
        let data = crate::style::memory::inline(style)
            .saturating_add(first_line.map_or(0, crate::style::memory::inline));
        if !self.check(self.limits.max_style_bytes, LimitKind::StyleBytes, data) {
            return None;
        }
        if let Err(error) = reserve(&mut self.style_work) {
            self.error = Some(error);
            return None;
        }
        // With just the root, the enclosing-style comparison already
        // established that this is a new pair. Keep the work charge above.
        if self.style_index.is_empty() && self.styles.len() > 1 {
            self.index_initial_styles();
        }
        let hash = (!self.style_index.is_empty())
            .then(|| style_key::fingerprint(pair, self.style_index.hasher()));
        let key_bytes = style_key::BYTES;
        if let Some(bucket) = hash.and_then(|key| self.style_index.get(&key)) {
            for index in bucket {
                if let Err(error) = reserve(&mut self.style_work) {
                    self.error = Some(error);
                    return None;
                }
                let stored = (
                    &self.styles[*index as usize],
                    self.first_line_styles.get(index),
                );
                if style_key::Key(pair) == style_key::Key(stored) {
                    self.last_interned = *index;
                    return Some(*index);
                }
            }
        }
        let bytes = self
            .style_bytes
            .saturating_add(self.ruby_cost.style_bytes)
            .saturating_add(data)
            .saturating_add(key_bytes);
        if !self.check(self.limits.max_style_bytes, LimitKind::StyleBytes, bytes) {
            return None;
        }
        let count = self.styles.len() as u64
            + self.first_line_styles.len() as u64
            + 1
            + u64::from(first_line.is_some())
            + self.ruby_cost.styles;
        if !self.check(self.limits.max_styles, LimitKind::Styles, count) {
            return None;
        }
        let index = self.styles.len() as u32;
        self.styles.push(style.clone());
        if let Some(first_line) = first_line {
            self.first_line_styles.insert(index, first_line.clone());
        }
        if let Some(hash) = hash {
            self.style_index.entry(hash).or_default().push(index);
        }
        self.style_bytes = self
            .style_bytes
            .saturating_add(data)
            .saturating_add(key_bytes);
        self.last_interned = index;
        Some(index)
    }
}

impl ParagraphBuilder {
    /// Append a paired ruby container, preserving the original base sources.
    pub fn push_ruby(&mut self, node: NodeId, style: &InlineStyle, ruby: crate::Ruby) -> &mut Self {
        crate::ruby::builder::append(self, node, style, None, ruby);
        self
    }

    /// Append ruby with a caller-resolved first-line container style.
    pub fn push_ruby_with_first_line(
        &mut self,
        node: NodeId,
        normal: &InlineStyle,
        first_line: &InlineStyle,
        ruby: crate::Ruby,
    ) -> &mut Self {
        crate::ruby::builder::append(self, node, normal, Some(first_line), ruby);
        self
    }

    pub(crate) fn into_ruby_content(mut self) -> crate::ruby::input::ContentInput {
        self.close_unbalanced();
        let has_first_line = self.style.first_line.is_some()
            || !self.first_line_styles.is_empty()
            || self.has_ruby_first_line();
        let mut input = crate::ruby::input::ContentInput {
            style: self.style,
            limits: self.limits,
            text: self.text,
            items: self.items,
            styles: self.styles,
            first_line_styles: self.first_line_styles,
            error: self.error,
            warnings: self.warnings.take(),
            offset_mapping: self.offset_mapping,
            rubies: self.rubies,
            ruby_cost: self.ruby_cost,
            has_first_line,
            cost: Default::default(),
            holds_object: false,
        };
        let (cost, holds_object) = crate::ruby::builder::InputCost::measure(&input);
        input.cost = cost;
        input.holds_object = holds_object;
        input
    }

    pub(crate) fn has_first_line_overrides(&self) -> bool {
        self.style.first_line.is_some()
            || !self.first_line_styles.is_empty()
            || !self.first_line_edges.is_empty()
    }

    pub(crate) fn new_ledger(&self) -> crate::limits::ledger::LimitsLedger {
        crate::limits::ledger::LimitsLedger::with_bases(
            &self.limits,
            &self.rubies,
            self.has_first_line_overrides(),
        )
    }

    pub(crate) fn has_ruby_first_line(&self) -> bool {
        crate::ruby::prepare::has_first_line(&self.rubies)
    }

    pub(crate) fn from_ruby_content(
        input: &crate::ruby::input::ContentInput,
        node: NodeId,
    ) -> Result<Self, LimitExceeded> {
        if let Some(error) = input.error {
            return Err(error);
        }
        // Restored items are balanced, so they are absent from builder.stack.
        // Validate the generated isolation wrapper around their real depth
        // before cloning the snapshot, including any nested ruby descendants.
        let cost = crate::ruby::builder::InputCost::content(input);
        Limits::check(
            input.limits.max_nesting_depth,
            LimitKind::NestingDepth,
            cost.depth.saturating_add(1),
        )?;
        Limits::check(
            input.limits.max_style_bytes,
            LimitKind::StyleBytes,
            cost.style_bytes,
        )?;
        let mut builder = Self::new(&input.style, &input.limits);
        if let Some(error) = builder.error {
            return Err(error);
        }
        let array_bytes = crate::style::memory::styles(&input.styles).saturating_add(
            crate::style::memory::styles(input.first_line_styles.values()),
        );
        builder.style_bytes = builder
            .style_bytes
            .saturating_sub(crate::style::memory::inline(&input.style.root))
            .saturating_add(array_bytes);
        Limits::check(
            input.limits.max_style_bytes,
            LimitKind::StyleBytes,
            builder
                .style_bytes
                .saturating_add(input.ruby_cost.style_bytes),
        )?;
        builder.text = input.text.clone();
        builder.items = input.items.clone();
        // Imported styles have their own indices and no key-work charge
        // here. Only the original root belongs in this builder's index.
        builder.index_initial_styles();
        builder.styles = input.styles.clone();
        builder.first_line_styles = input.first_line_styles.clone();
        builder.offset_mapping = input.offset_mapping;
        builder.rubies = input.rubies.clone();
        builder.ruby_cost = input.ruby_cost;
        builder.ruby_annotation = true;
        builder.warnings.extend_from_slice(&input.warnings);
        crate::ruby::prepare::annotation_breaks(&mut builder)?;
        let normal = crate::ruby::builder::isolated(&builder.style.root);
        let first = builder
            .style
            .first_line
            .as_ref()
            .map(crate::ruby::builder::isolated);
        match first.as_ref() {
            Some(first) => {
                builder.open_inline_with_first_line(node, &normal, first, InlineEdges::default());
            }
            None => {
                builder.open_inline(node, &normal, InlineEdges::default());
            }
        }
        if let Some(error) = builder.error {
            return Err(error);
        }
        let open = builder
            .items
            .pop()
            .expect("successful open_inline records a marker");
        builder.items.insert(0, open);
        builder.close_inline();
        if let Some(error) = builder.error {
            return Err(error);
        }
        Ok(builder)
    }

    fn close_unbalanced(&mut self) {
        while !self.stack.is_empty() && self.error.is_none() {
            self.warnings.push(
                WarningKind::UnbalancedInline,
                "unclosed inline box closed at build",
            );
            self.close_inline();
        }
    }

    fn finish_input(&mut self) -> Result<(), LimitExceeded> {
        self.close_unbalanced();
        self.error.map_or(Ok(()), Err)
    }

    /// Analyze and retain the paragraph's context-free layout data.
    ///
    /// This stage does not use a [`crate::LayoutContext`], so callers can prepare
    /// multiple paragraphs before scheduling their shaping work.
    ///
    /// # Errors
    ///
    /// Returns [`LimitExceeded`] if input or analysis exceeds the configured
    /// limits, including a violation recorded by an earlier builder call.
    pub fn analyze(mut self) -> Result<crate::ParagraphAnalysis, LimitExceeded> {
        self.finish_input()?;
        crate::ParagraphAnalysis::from_builder(self)
    }

    /// Analyzes and shapes the content. Fails only when a resource limit was
    /// exceeded; inline boxes left open are closed with a warning.
    ///
    /// Consumes the recorded input. The result owns its text, styles and font
    /// dependencies, and can be reused at different line widths. Read
    /// non-fatal diagnostics through [`Paragraph::warnings`].
    ///
    /// # Errors
    ///
    /// Returns [`LimitExceeded`] if input, analysis or shaping exceeds the
    /// configured limits, including a violation recorded by an earlier call.
    /// Missing fonts produce warnings and fallback glyphs rather than an error.
    pub fn build(
        mut self,
        cx: &mut LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        // Building can replace shaping/edge caches used by a retained trial.
        cx.completed = None;
        self.finish_input()?;
        let mut ledger = self.new_ledger();
        Paragraph::analyze_and_shape(self, cx, fonts, &mut ledger)
    }
}

/// Convenience builder for plain rich text (no DOM). The n-th pushed span
/// gets `NodeId(n)`, starting at 0, and offsets within the pushed string map
/// through [`crate::mapping::OffsetMapping`].
///
/// Use [`ParagraphBuilder`] for nested inline boxes, atomic inlines or explicit
/// source identities. `RichText` owns copies of text and styles and takes
/// `self` on each append, so calls can be chained.
///
/// # Examples
///
/// ```
/// use shodo::font::{FontCollection, FontOptions};
/// use shodo::limits::Limits;
/// use shodo::style::{InlineStyle, ParagraphStyle};
/// use shodo::{LayoutContext, RichText};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let limits = Limits::default();
/// let fonts = FontCollection::with_options(&limits, FontOptions {
///     system_fonts: false,
///     ..FontOptions::default()
/// });
/// let normal = InlineStyle::default();
/// let bold = InlineStyle { font_weight: 700.0, ..normal.clone() };
/// let paragraph_style = ParagraphStyle { root: normal.clone(), ..Default::default() };
/// let mut cx = LayoutContext::new();
/// let paragraph = RichText::with_limits(&paragraph_style, &limits)
///     .push("Hello ", &normal)
///     .push("world", &bold)
///     .build(&mut cx, &fonts)?;
/// assert_eq!(paragraph.text(), "Hello world");
/// # Ok(())
/// # }
/// ```
///
/// Register real font data when using the result for glyph rendering; this
/// example only exercises text input with missing-glyph fallback.
pub struct RichText {
    builder: ParagraphBuilder,
    next_node: u64,
}

impl RichText {
    /// Apply the same soft line-break override as
    /// [`ParagraphBuilder::with_line_break_override`].
    pub fn with_line_break_override<F>(mut self, callback: F) -> Self
    where
        F: for<'a> Fn(crate::LineBreakContext<'a>) -> crate::LineBreakOverride
            + Send
            + Sync
            + 'static,
    {
        self.builder.with_line_break_override(callback);
        self
    }

    /// Append ruby, assigning its container through this builder's node counter.
    pub fn push_ruby(mut self, ruby: crate::Ruby, style: &InlineStyle) -> Self {
        let node = NodeId(self.next_node);
        self.next_node += 1;
        self.builder.push_ruby(node, style, ruby);
        self
    }
    /// Start styled text with a copy of `style` and [`Limits::default`].
    /// Use [`Self::with_limits`] to choose explicit resource budgets.
    pub fn new(style: &ParagraphStyle) -> Self {
        Self::with_limits(style, &Limits::default())
    }

    /// Start styled text with copies of the resolved paragraph style and limits.
    /// Limit violations recorded while appending are returned by [`Self::build`].
    pub fn with_limits(style: &ParagraphStyle, limits: &Limits) -> Self {
        Self {
            builder: ParagraphBuilder::new(style, limits),
            next_node: 0,
        }
    }

    /// Append a span with a copy of its text and resolved style.
    /// Each call assigns the next [`NodeId`], with source byte offsets starting
    /// at zero within this string. Returns the builder for chaining.
    /// Whitespace processing can collapse spaces across adjacent spans.
    /// For exact first-line styles, use [`Self::push_with_first_line`].
    pub fn push(mut self, text: &str, style: &InlineStyle) -> Self {
        let node = NodeId(self.next_node);
        self.next_node += 1;
        self.builder
            .open_inline(node, style, InlineEdges::default())
            .push_text(TextSource::Dom { node, offset: 0 }, text)
            .close_inline();
        self
    }

    /// Append one span with caller-resolved normal and first-line styles.
    /// Uses the same property subset and fallback contract as
    /// [`ParagraphBuilder::open_inline_with_first_line`].
    pub fn push_with_first_line(
        mut self,
        text: &str,
        normal: &InlineStyle,
        first_line: &InlineStyle,
    ) -> Self {
        let node = NodeId(self.next_node);
        self.next_node += 1;
        self.builder
            .open_inline_with_first_line(node, normal, first_line, InlineEdges::default())
            .push_text(TextSource::Dom { node, offset: 0 }, text)
            .close_inline();
        self
    }

    /// Consume the spans and analyze/shape an immutable [`Paragraph`].
    /// The result retains its font dependencies; input strings and styles may
    /// be dropped. Read non-fatal diagnostics with [`Paragraph::warnings`].
    ///
    /// # Errors
    ///
    /// Returns [`LimitExceeded`] if input, analysis or shaping exceeds the
    /// configured limits. Missing fonts produce warnings and fallback glyphs.
    pub fn build(
        self,
        cx: &mut LayoutContext,
        fonts: &FontCollection,
    ) -> Result<Paragraph, LimitExceeded> {
        self.builder.build(cx, fonts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{LimitKind, Limits, WarningKind};
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{InlineStyle, ParagraphStyle};

    #[test]
    fn shared_ruby_preparation_restores_the_last_imported_style_hint() {
        use crate::ruby::{Ruby, RubyBase, RubyContent};
        let make = |size| {
            let mut builder = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
            builder
                .open_inline(
                    NodeId(1),
                    &InlineStyle {
                        font_size: size,
                        ..Default::default()
                    },
                    InlineEdges::default(),
                )
                .close_inline();
            RubyContent::from_builder(builder)
        };
        let first = make(22.0);
        let second = make(32.0);
        let mut parent = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
        for _ in 0..2 {
            let ruby = Ruby::new(
                [first.clone(), second.clone(), first.clone()]
                    .into_iter()
                    .enumerate()
                    .map(|(i, content)| RubyBase {
                        node: NodeId(i as u64 + 2),
                        content,
                        align: Default::default(),
                    })
                    .collect(),
                vec![],
            )
            .unwrap();
            parent.push_ruby(NodeId(6), &InlineStyle::default(), ruby);
            assert_eq!(parent.error(), None);
            assert_eq!(parent.styles[parent.last_interned as usize].font_size, 22.0);
        }
    }

    fn dom(node: u64) -> TextSource {
        TextSource::Dom {
            node: NodeId(node),
            offset: 0,
        }
    }

    fn bold() -> InlineStyle {
        InlineStyle {
            font_weight: 700.0,
            ..InlineStyle::default()
        }
    }

    #[test]
    fn records_items_and_shares_equal_styles() {
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
        b.push_text(dom(1), "ab")
            .open_inline(NodeId(2), &bold(), InlineEdges::default())
            .push_text(dom(3), "cd")
            .close_inline()
            .open_inline(NodeId(4), &bold(), InlineEdges::default())
            .close_inline();
        assert_eq!(b.text, "abcd");
        assert_eq!(b.items.len(), 6);
        assert_eq!(b.styles.len(), 2, "root + one shared bold style");
        assert!(b.stack.is_empty());
        assert_eq!(b.error(), None);
    }

    #[test]
    fn repeated_and_nested_equal_styles_share_one_index() {
        let big = InlineStyle {
            font_families: vec![crate::style::FontFamily::Named("x".repeat(100 * 1024))],
            ..InlineStyle::default()
        };
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::unlimited());
        for n in 0..20_000 {
            b.open_inline(NodeId(n), &big, InlineEdges::default())
                .close_inline();
        }
        // Nested inside a box of the same style, and alternating with another.
        b.open_inline(NodeId(1), &big, InlineEdges::default())
            .open_inline(NodeId(2), &big, InlineEdges::default())
            .push_atomic(NodeId(3), &big, InlineEdges::default())
            .open_inline(NodeId(4), &bold(), InlineEdges::default())
            .close_inline()
            .open_inline(NodeId(5), &big, InlineEdges::default())
            .close_inline()
            .open_inline(NodeId(6), &bold(), InlineEdges::default());
        assert_eq!(b.styles.len(), 3, "root, big and bold");
        assert_eq!(b.stack, [1, 1, 2]);
        assert_eq!(b.error(), None);
    }

    #[test]
    fn root_style_checks_preserve_the_first_exceeded_budget() {
        let style = ParagraphStyle {
            first_line: Some(bold()),
            ..Default::default()
        };
        let data =
            crate::style::memory::paragraph(&style) + crate::style::memory::inline(&style.root);
        let total = data + style_key::BYTES;
        for (limit, actual) in [(data - 1, data), (total - 1, total)] {
            let limits = Limits {
                max_style_bytes: Some(limit),
                ..Limits::default()
            };
            let builder = ParagraphBuilder::new(&style, &limits);
            assert_eq!(
                builder.error(),
                Some(LimitExceeded {
                    kind: LimitKind::StyleBytes,
                    limit,
                    actual
                })
            );
            assert!(builder.styles.is_empty());
            assert_eq!(builder.style_bytes, 0);
        }
        let limits = Limits {
            max_style_bytes: Some(total),
            ..Limits::default()
        };
        let builder = ParagraphBuilder::new(&style, &limits);
        assert_eq!(builder.error(), None);
        assert_eq!(builder.style, style);
        assert_eq!(builder.styles, [style.root]);
        assert_eq!(builder.style_bytes, total);
    }

    #[test]
    fn empty_text_is_not_recorded() {
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
        b.push_text(dom(1), "");
        assert!(b.items.is_empty());
    }

    #[test]
    fn text_limit_stops_further_allocation() {
        let limits = Limits {
            max_text_bytes: Some(5),
            ..Limits::default()
        };
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        b.push_text(dom(1), "abc")
            .push_text(dom(1), "def")
            .push_text(dom(1), "x");
        assert_eq!(b.error().map(|e| e.kind), Some(LimitKind::TextBytes));
        assert_eq!(b.text, "abc");
        assert_eq!(b.items.len(), 1);
    }

    #[test]
    fn nesting_items_and_style_limits() {
        let limits = Limits {
            max_nesting_depth: Some(1),
            ..Limits::default()
        };
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        b.open_inline(NodeId(1), &InlineStyle::default(), InlineEdges::default())
            .open_inline(NodeId(2), &InlineStyle::default(), InlineEdges::default());
        assert_eq!(b.error().map(|e| e.kind), Some(LimitKind::NestingDepth));
        assert_eq!(b.stack.len(), 1);

        let limits = Limits {
            max_items: Some(2),
            ..Limits::default()
        };
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        b.push_text(dom(1), "a")
            .push_text(dom(1), "b")
            .push_text(dom(1), "c");
        assert_eq!(b.error().map(|e| e.kind), Some(LimitKind::Items));
        assert_eq!(b.items.len(), 2);

        let limits = Limits {
            max_styles: Some(1),
            ..Limits::default()
        };
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        b.open_inline(NodeId(1), &bold(), InlineEdges::default());
        assert_eq!(b.error().map(|e| e.kind), Some(LimitKind::Styles));
        assert_eq!(b.styles.len(), 1);
    }

    #[test]
    fn unbalanced_close_is_ignored_with_a_warning() {
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
        b.close_inline();
        assert!(b.items.is_empty());
        assert_eq!(b.warnings.as_slice()[0].kind, WarningKind::UnbalancedInline);
    }

    #[test]
    fn atomics_remember_their_parent_style() {
        let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::default());
        b.open_inline(NodeId(1), &bold(), InlineEdges::default())
            .push_atomic(NodeId(2), &InlineStyle::default(), InlineEdges::default());
        match &b.items[1] {
            RawItem::Atomic {
                parent_style,
                style,
                ..
            } => {
                assert_eq!(*parent_style, 1);
                assert_eq!(*style, 0, "default style is shared with the root");
            }
            _ => panic!("expected an atomic"),
        }
    }

    #[test]
    fn ruby_content_restore_checks_depth_before_style_bytes() {
        let mut source = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::unlimited());
        source
            .open_inline(NodeId(1), &bold(), InlineEdges::default())
            .push_text(dom(2), "nested")
            .close_inline();
        let mut input = source.into_ruby_content();
        let cost = crate::ruby::builder::InputCost::content(&input);
        input.limits.max_nesting_depth = Some(cost.depth);
        input.limits.max_style_bytes = Some(0);

        let error = match ParagraphBuilder::from_ruby_content(&input, NodeId(3)) {
            Ok(_) => panic!("restoration wrapper exceeds the depth limit"),
            Err(error) => error,
        };
        assert_eq!(
            error,
            LimitExceeded {
                kind: LimitKind::NestingDepth,
                limit: cost.depth,
                actual: cost.depth.saturating_add(1),
            }
        );
    }

    #[test]
    fn ruby_content_restore_reports_exact_style_byte_limit() {
        let mut source = ParagraphBuilder::new(&ParagraphStyle::default(), &Limits::unlimited());
        source
            .open_inline(NodeId(1), &bold(), InlineEdges::default())
            .push_text(dom(2), "styled")
            .close_inline();
        let mut input = source.into_ruby_content();
        let cost = crate::ruby::builder::InputCost::content(&input);
        let limit = cost.style_bytes.saturating_sub(1);
        input.limits.max_nesting_depth = Some(cost.depth.saturating_add(1));
        input.limits.max_style_bytes = Some(limit);

        let error = match ParagraphBuilder::from_ruby_content(&input, NodeId(3)) {
            Ok(_) => panic!("style bytes exceed the configured limit"),
            Err(error) => error,
        };
        assert_eq!(
            error,
            LimitExceeded {
                kind: LimitKind::StyleBytes,
                limit,
                actual: cost.style_bytes,
            }
        );
    }

    #[test]
    fn ruby_content_restore_preserves_input_and_wrapper_output() {
        let normal = bold();
        let first = InlineStyle {
            font_size: 19.0,
            ..normal.clone()
        };
        let style = ParagraphStyle {
            first_line: Some(first.clone()),
            ..ParagraphStyle::default()
        };
        let mut source = ParagraphBuilder::new(&style, &Limits::unlimited());
        source.close_inline();
        source.with_offset_mapping(false);
        source
            .open_inline_with_first_line(NodeId(4), &normal, &first, InlineEdges::default())
            .push_text(dom(5), "restored output")
            .close_inline();
        let mut input = source.into_ruby_content();
        let cost = crate::ruby::builder::InputCost::content(&input);
        input.limits.max_nesting_depth = Some(cost.depth.saturating_add(1));

        let restored = ParagraphBuilder::from_ruby_content(&input, NodeId(6)).unwrap();
        assert_eq!(restored.text, input.text);
        assert_eq!(restored.offset_mapping, input.offset_mapping);
        assert_eq!(restored.style, input.style);
        assert_eq!(restored.styles[..input.styles.len()], input.styles);
        for (index, first_line) in &input.first_line_styles {
            assert_eq!(restored.first_line_styles.get(index), Some(first_line));
        }
        assert_eq!(restored.ruby_cost.depth, input.ruby_cost.depth);
        assert_eq!(restored.warnings.as_slice(), input.warnings);
        assert!(matches!(
            restored.items.first(),
            Some(RawItem::Open {
                node: NodeId(6),
                ..
            })
        ));
        assert!(matches!(restored.items.last(), Some(RawItem::Close)));
        assert_eq!(
            format!("{:?}", &restored.items[1..restored.items.len() - 1]),
            format!("{:?}", input.items),
            "restoration should keep all original items between the isolate markers"
        );
    }
}

#[cfg(test)]
#[path = "builder/style_memory_tests.rs"]
mod style_memory_tests;

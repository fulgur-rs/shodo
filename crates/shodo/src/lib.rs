//! shodo — inline formatting context engine.
//!
//! shodo lays out the inline content of one block container (a paragraph):
//! white-space processing, bidi, line breaking, alignment, inline boxes and
//! atomic inlines. Coordinates are logical (inline / block axes) and are
//! converted to physical coordinates with [`geometry::PhysicalConverter`].
//!
//! The caller supplies computed styles, sizes and baselines for atomic inlines,
//! places floats, and renders the resulting fragments. CSS resolution, page
//! layout and glyph rasterization belong to the application.
//!
//! # Getting started
//!
//! Add `shodo` to your project's dependencies with `cargo add shodo`.
//! shodo requires Rust 1.89 or later. On Linux, the default system-font backend
//! needs Fontconfig development files and pkg-config.
//!
//! The basic flow is:
//!
//! 1. Keep a [`font::FontCollection`] for font registration and matching.
//! 2. Reuse one [`LayoutContext`] per thread for layout scratch space.
//! 3. Use [`RichText`] for styled spans, or [`ParagraphBuilder`] for nested
//!    inline boxes and caller-defined source identities.
//! 4. Build an immutable [`Paragraph`], then lay it out into [`Line`] values.
//!    Reuse the paragraph when only the available width changes; rebuild when
//!    its text, styles or font dependencies change.
//! 5. Read line text or render [`Line::fragments`].
//!
//! This complete example lays out styled text at a fixed width:
//!
//! ```
//! use shodo::font::FontCollection;
//! use shodo::limits::Limits;
//! use shodo::style::{InlineStyle, LineOptions, ParagraphStyle};
//! use shodo::{AtomicSizes, LayoutContext, RichText};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let limits = Limits::default();
//!     let fonts = FontCollection::new(&limits);
//!     let mut cx = LayoutContext::new();
//!     let style = InlineStyle {
//!         font_size: 16.0,
//!         ..InlineStyle::default()
//!     };
//!     let paragraph_style = ParagraphStyle {
//!         root: style.clone(),
//!         ..ParagraphStyle::default()
//!     };
//!     let paragraph = RichText::with_limits(&paragraph_style, &limits)
//!         .push("Hello world from shodo", &style)
//!         .build(&mut cx, &fonts)?;
//!
//!     let lines = paragraph.break_all(
//!         &mut cx,
//!         &LineOptions::default(),
//!         160.0,
//!         &AtomicSizes::EMPTY,
//!     );
//!     for line in &lines {
//!         println!("{}", &line.text()[line.text_range()]);
//!     }
//!     Ok(())
//! }
//! ```
//!
//! Font discovery depends on the platform and installed fonts. For repeatable
//! output, disable discovery with [`font::FontOptions`] and register bundled
//! font bytes with [`font::FontCollection::register`].
//!
//! If a requested font is unavailable, shodo records a warning and emits
//! missing-glyph output. Ensure a matching font is available to render the
//! text normally. Read build warnings with [`Paragraph::warnings`] and layout
//! warnings with [`LayoutContext::take_warnings`].
//!
//! [`Paragraph::break_all`] is for fixed-width layout without float placement.
//! Use [`Paragraph::next_line`] for changing widths, height constraints or
//! caller-managed floats. Slice each line's own text as above: first-line
//! transforms can make [`Line::text`] differ from [`Paragraph::text`].
//!
//! # Measuring and rendering
//!
//! Choose a measurement based on whether you already know the available
//! inline size (width in horizontal writing, height in vertical writing).
//!
//! | Task | API |
//! | --- | --- |
//! | Size a container before wrapping | [`Paragraph::intrinsic_sizes`] returns [`IntrinsicSizes`]. `max_content` is the maximum inline size with soft wrapping disabled and forced breaks preserved. |
//! | Find the widest line advance at a given width | [`Paragraph::max_inline_size`] |
//! | Measure only the first line at a given width | [`Paragraph::first_line_advance`] |
//! | Inspect lines you already laid out | [`Line::inline_size`] for content and [`Line::block_size`] for the distance to the next line |
//!
//! To draw text without reshaping it, visit each [`Fragment::GlyphRun`] in
//! [`Line::fragments`]. A [`GlyphRunView`] provides the used size, font bytes
//! ([`GlyphRunView::font_data`]), glyph IDs and positions ([`GlyphRunView::glyphs`],
//! [`GlyphRunView::physical_origin`]). The repository's
//! `crates/shodo/examples/glyph_export.rs` measures a label and writes it as SVG.
//!
//! For pointer and caret queries, build a [`hit::LineLayout`] from the lines.
//! [`hit::HitResult::position`] refers to processed text. Use
//! [`hit::HitResult::origin`] to locate the corresponding input.
//!
//! # Cargo features
//!
//! | Feature | Default | Effect |
//! | --- | --- | --- |
//! | `system-fonts` | On | Discover installed fonts on supported native platforms. |
//! | `web-fonts` | On | Decode WOFF and WOFF2 bytes supplied by the caller. |
//! | `complex-scripts` | On | Enable ICU dictionary or neural segmentation for complex-context scripts. |
//! | `accesskit` | Off | Adapt [`accessibility`] output to AccessKit. |
//!
//! For bundled fonts only, `cargo add shodo --no-default-features --features complex-scripts`
//! keeps complex-script segmentation enabled. Add `web-fonts` for WOFF or WOFF2.
//!
//! # Integration guides
//!
//! Start with the [integration guide] for fonts, incremental layout, output
//! ownership, limits and hit testing. These links are pinned to a reviewed
//! repository revision, so their content stays stable when `main` changes.
//!
//! | Task | Guide |
//! | --- | --- |
//! | Integrate fonts and incremental line layout | [Integration guide][integration guide] |
//! | Limit lines by processed grapheme count | [Character-limited lines] |
//! | Supply exact normal and first-line styles | [First-line styles] |
//! | Track glyphs shared by several source nodes | [Shared glyph ownership] |
//! | Interpret horizontal metrics, spacing and source positions | [Horizontal output] |
//! | Configure Japanese breaks, spacing and hanging | [Japanese typography] |
//! | Paint vertical, sideways and combined text | [Vertical output] |
//! | Build and paint ruby readings | [Ruby layout] |
//! | Paint text and decorations | [Text paint] and [PNG rendering example] |
//! | Render emoji and color glyphs | [Emoji output] |
//! | Expose retained text to assistive technology | [Accessibility output] |
//! | Place, retry and withdraw floats | [Float integration] |
//!
//! See the [documentation index] for additional guides and examples.
//!
//! [integration guide]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/integration.md
//! [Character-limited lines]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/grapheme-limited-lines.md
//! [First-line styles]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/first-line-style-contract.md
//! [Shared glyph ownership]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/shared-glyph-contract.md
//! [Horizontal output]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/horizontal-layout-contracts.md
//! [Japanese typography]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/japanese-layout.md
//! [Vertical output]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/vertical-layout.md
//! [Ruby layout]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/ruby.md
//! [Text paint]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/paint-styles.md
//! [PNG rendering example]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/png-render-sample.md
//! [Emoji output]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/emoji.md
//! [Accessibility output]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/accessibility.md
//! [Float integration]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/guides/float-integration-harness.md
//! [documentation index]: https://github.com/fulgur-rs/shodo/blob/adf02f0dda2cb41837f371eef5b70b7389e28eea/docs/README.md
// The published library forbids unsafe code. Unit tests only deny it, so the
// test-only counting allocator in `test_support::alloc` can opt in locally.
#![cfg_attr(not(test), forbid(unsafe_code))]
#![cfg_attr(test, deny(unsafe_code))]

pub mod accessibility;
pub mod font;
pub mod geometry;
pub mod hit;
pub mod limits;
pub mod mapping;
pub mod node;
pub mod ruby;
pub mod style;
pub use ruby::{
    Ruby, RubyAlign, RubyAnnotation, RubyBase, RubyContent, RubyError, RubyHit, RubyLevel,
    RubyMerge, RubyOverhang, RubyPosition, RubySpan, RubyStyle, RubyVisibility,
};

mod analysis;
mod builder;
mod context;
mod hashing;
mod line;
mod logical;
mod output;
mod paragraph;
mod range;
mod sanitize;
mod shape;
mod sorted;
#[cfg(test)]
mod test_support;
mod unicode;

pub use analysis::breaks::{LineBreakContext, LineBreakOverride, SoftBreakOpportunity};
pub use analysis::first_letter::first_letter_range;
pub use builder::{ParagraphBuilder, RichText};
pub use context::LayoutContext;
#[cfg(feature = "bench-counters")]
pub use context::RubyDescendantCounters;
pub use output::{
    AnchorFragment, AnnotationMetrics, AtomicFragment, BreakReason, Cluster, ClusterFlags,
    DecorationRect, EmphasisMark, EmphasisSlot, ForcedBreak, Fragment, Glyph, GlyphRunView,
    GlyphTransform, Glyphs, InlineBoxFragment, Line, LineMetrics, PaintSpan, RubyAnnotationView,
    RubyTransform, TextCombination, Truncation,
};
pub use paragraph::{
    AtomicIntrinsic, AtomicIntrinsics, AtomicSize, AtomicSizes, BreakPlan, BreakToken, CellGlyph,
    ExternalLineMetrics, FloatClear, FloatCursor, FloatIntrinsic, FloatSide, IntrinsicSizes,
    LineConstraint, LineResult, Paragraph, ParagraphAnalysis, PreparedStyle, ShapedCell,
};
pub use shape::orientation::GlyphOrientation;

//! Read-only data used by accepted lines. Overlay glyphs still live on the
//! line. A run's source item, glyph index and shaping cluster index are three
//! distinct coordinates even when each happens to advance by one.
use crate::analysis::combine;
use crate::font::FontCollection;
use crate::geometry::LayoutUnit;
use crate::line::font_metrics::StyleMetrics;
use crate::node::NodeId;
use crate::paragraph::ParagraphRepr;
use crate::shape::{GlyphStore, ShapedRun};
use crate::style::{InlineStyle, ParagraphStyle};
use std::ops::Range;

pub(super) trait GlyphRunSource {
    fn text(&self) -> &str;
    fn style(&self) -> &ParagraphStyle;
    fn styles(&self) -> &[InlineStyle];
    fn style_metrics(&self) -> &[StyleMetrics];
    fn font_extents(&self, unit: usize) -> (f32, f32);
    fn fonts(&self) -> &FontCollection;
    fn base_level(&self) -> u8;
    fn owner(&self, item: u32) -> (u32, Option<NodeId>);
    fn run(&self, index: u32) -> &ShapedRun;
    fn glyphs(&self) -> GlyphBuffer<'_>;
    fn combination(&self, glyph: usize) -> Option<(combine::Paint, f32, f32)>;
    fn combined_scale(&self, text_start: u32) -> f32;
    fn cluster_index(&self, glyph: u32) -> usize;
    fn cluster_ranges(&self, index: usize) -> (Range<u32>, Range<u32>);
}

impl GlyphRunSource for ParagraphRepr {
    fn text(&self) -> &str {
        &self.text
    }

    fn style(&self) -> &ParagraphStyle {
        &self.style
    }

    fn styles(&self) -> &[InlineStyle] {
        &self.styles
    }

    fn style_metrics(&self) -> &[StyleMetrics] {
        &self.style_metrics
    }

    fn font_extents(&self, unit: usize) -> (f32, f32) {
        self.root_font_extents_at(unit)
    }

    fn fonts(&self) -> &FontCollection {
        &self.fonts
    }

    fn base_level(&self) -> u8 {
        self.base_level
    }

    fn owner(&self, item: u32) -> (u32, Option<NodeId>) {
        let item = &self.items[item as usize];
        (item.style, item.node)
    }

    fn run(&self, index: u32) -> &ShapedRun {
        &self.runs[index as usize]
    }

    fn glyphs(&self) -> GlyphBuffer<'_> {
        GlyphBuffer(&self.glyphs)
    }

    fn combination(&self, glyph: usize) -> Option<(combine::Paint, f32, f32)> {
        let paint = self.combine_geometry.glyphs.get(glyph).copied().flatten()?;
        Some((
            paint,
            self.combine_spans[paint.span].em,
            self.combine_geometry.baselines[paint.span],
        ))
    }

    fn combined_scale(&self, text_start: u32) -> f32 {
        let index = self
            .combine_spans
            .partition_point(|span| span.text.end <= text_start);
        self.combine_geometry.scales[index]
    }

    fn cluster_index(&self, glyph: u32) -> usize {
        self.glyph_clusters[glyph as usize] as usize
    }

    fn cluster_ranges(&self, index: usize) -> (Range<u32>, Range<u32>) {
        let u = &self.units[self.shaping_clusters()[index] as usize];
        let crate::analysis::units::UnitKind::Cluster { glyphs, .. } = &u.kind else {
            unreachable!()
        };
        (glyphs.clone(), u.shaping_text().clone())
    }
}

/// A borrowed view of shaping output, shared by paragraph runs and line-local
/// overlays. Reading a pen or advance never materializes a positioned glyph.
#[derive(Clone, Copy)]
pub(super) struct GlyphBuffer<'a>(pub(super) &'a GlyphStore);

impl GlyphBuffer<'_> {
    pub(super) fn id(self, index: usize) -> u32 {
        self.0.id[index]
    }

    pub(super) fn cluster(self, index: usize) -> u32 {
        self.0.cluster[index]
    }

    pub(super) fn pen(self, index: usize) -> LayoutUnit {
        self.0.pen[index]
    }

    pub(super) fn advance(self, index: usize) -> LayoutUnit {
        self.0.advance[index]
    }

    pub(super) fn offsets(self, index: usize) -> [LayoutUnit; 2] {
        self.0.offsets.get(index).copied().unwrap_or_default()
    }

    pub(super) fn spacing(self, index: usize) -> (LayoutUnit, Option<LayoutUnit>) {
        (
            self.0
                .leading
                .as_ref()
                .map_or(LayoutUnit::ZERO, |v| v[index]),
            self.0.spacing.as_ref().map(|v| v[index]),
        )
    }
}

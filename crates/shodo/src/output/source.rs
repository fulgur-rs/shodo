//! Read-only data used by accepted lines. Overlay glyphs still live on the
//! line. A run's source item, glyph index and shaping cluster index are three
//! distinct coordinates even when each happens to advance by one.
use crate::analysis::combine;
use crate::font::FontCollection;
use crate::geometry::LayoutUnit;
use crate::line::font_metrics::StyleMetrics;
use crate::node::NodeId;
use crate::paragraph::{ParagraphRepr, compact::CompactParagraph};
use crate::shape::{GlyphStore, ShapedRun};
use crate::style::{InlineStyle, ParagraphStyle};
use std::ops::Range;

pub(crate) trait GlyphRunSource {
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
        self.compact()
            .map_or_else(|| self.text.as_str(), |c| &c.text)
    }

    fn style(&self) -> &ParagraphStyle {
        self.compact()
            .map_or_else(|| &self.style, |c| &c.root.style)
    }

    fn styles(&self) -> &[InlineStyle] {
        self.compact()
            .map_or_else(|| &self.styles, |c| &c.root.styles)
    }

    fn style_metrics(&self) -> &[StyleMetrics] {
        self.compact().map_or_else(
            || self.style_metrics.as_slice(),
            |c| std::slice::from_ref(&c.root.metrics),
        )
    }

    fn font_extents(&self, unit: usize) -> (f32, f32) {
        self.compact()
            .map_or_else(|| self.root_font_extents_at(unit), |c| c.root.font_extents)
    }

    fn fonts(&self) -> &FontCollection {
        self.compact()
            .map_or_else(|| &self.fonts, |c| &c.root.fonts)
    }

    fn base_level(&self) -> u8 {
        self.compact().map_or_else(|| self.base_level, |_| 0)
    }

    fn owner(&self, item: u32) -> (u32, Option<NodeId>) {
        if let Some(c) = self.compact() {
            debug_assert_eq!(item, 0);
            return (0, Some(c.source.node()));
        }
        let item = &self.items[item as usize];
        (item.style, item.node)
    }

    fn run(&self, index: u32) -> &ShapedRun {
        self.compact()
            .map_or_else(|| &self.runs[index as usize], |c| &c.runs[index as usize])
    }

    fn glyphs(&self) -> GlyphBuffer<'_> {
        self.compact()
            .map_or_else(|| GlyphBuffer::Full(&self.glyphs), GlyphBuffer::Compact)
    }

    fn combination(&self, glyph: usize) -> Option<(combine::Paint, f32, f32)> {
        if self.compact().is_some() {
            return None;
        }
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
        self.compact().map_or_else(
            || self.glyph_clusters[glyph as usize] as usize,
            |c| usize::from(c.glyphs[glyph as usize].ordinal),
        )
    }

    fn cluster_ranges(&self, index: usize) -> (Range<u32>, Range<u32>) {
        if let Some(c) = self.compact() {
            return (
                c.glyph_index(index)..c.glyph_index(index + 1),
                c.byte(index)..c.byte(index + 1),
            );
        }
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
pub(crate) enum GlyphBuffer<'a> {
    Full(&'a GlyphStore),
    Compact(&'a CompactParagraph),
}

impl GlyphBuffer<'_> {
    pub(super) fn id(self, index: usize) -> u32 {
        match self {
            Self::Full(store) => store.id[index],
            Self::Compact(c) => c.glyphs[index].id,
        }
    }

    pub(crate) fn cluster(self, index: usize) -> u32 {
        match self {
            Self::Full(store) => store.cluster[index],
            Self::Compact(c) => c.glyphs[index].cluster.into(),
        }
    }

    pub(crate) fn pen(self, index: usize) -> LayoutUnit {
        match self {
            Self::Full(store) => store.pen[index],
            Self::Compact(c) => c.glyphs[index].pen,
        }
    }

    pub(crate) fn advance(self, index: usize) -> LayoutUnit {
        match self {
            Self::Full(store) => store.advance[index],
            Self::Compact(c) => c.glyphs[index].advance,
        }
    }

    pub(super) fn offsets(self, index: usize) -> [LayoutUnit; 2] {
        match self {
            Self::Full(store) => store.offsets.get(index).copied().unwrap_or_default(),
            Self::Compact(c) => c
                .offsets
                .binary_search_by_key(&(index as u32), |v| v.0)
                .map(|i| c.offsets[i].1)
                .unwrap_or_default(),
        }
    }

    pub(super) fn spacing(self, index: usize) -> (LayoutUnit, Option<LayoutUnit>) {
        let Self::Full(store) = self else {
            return (LayoutUnit::ZERO, None);
        };
        (
            store
                .leading
                .as_ref()
                .map_or(LayoutUnit::ZERO, |v| v[index]),
            store.spacing.as_ref().map(|v| v[index]),
        )
    }
}

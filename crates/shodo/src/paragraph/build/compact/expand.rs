//! Expand only the retained records. In particular there is no style, font,
//! analysis or shaping admission here: font registration after build must
//! have no effect on either the recorded glyphs or the edge inputs.
use super::*;
use crate::analysis::{
    breaks::{BreakAnalysis, BreakOpportunity},
    itemize::{ShapeContext, ShapeItem},
    units::BreakClass,
};

impl CompactParagraph {
    pub(crate) fn full(&self) -> &Arc<ParagraphData> {
        self.full.get_or_init(|| Arc::new(self.expand()))
    }

    fn shape_item(&self, run: &ShapedRun) -> ShapeItem {
        let start = run.text.start as usize;
        let end = run.text.end as usize;
        let left = self.text[..start]
            .char_indices()
            .rev()
            .nth(4)
            .map_or(0, |(i, _)| i);
        let mut i = self.glyphs[run.glyphs.start as usize].ordinal as usize;
        let scalars = self.text[start..end]
            .char_indices()
            .map(|(at, c)| {
                let offset = (start + at) as u32;
                let grapheme_start = self.byte(i) == offset;
                i += usize::from(grapheme_start);
                Scalar {
                    c,
                    offset,
                    end: offset + c.len_utf8() as u32,
                    item: 0,
                    grapheme_start,
                }
            })
            .collect();
        ShapeItem {
            segment: 0,
            scalars,
            end: run.text.end,
            style: 0,
            level: 0,
            script: run.instance.script,
            font: Some(self.face.clone()),
            orientation: run.orientation,
            combine: None,
            width_feature: None,
            before: ShapeContext::from_chars(self.text[left..start].chars()),
            after: ShapeContext::from_chars(self.text[end..].chars()),
        }
    }

    fn glyph_store(&self) -> GlyphStore {
        let mut offsets = Vec::new();
        for &(i, value) in &self.offsets {
            offsets.resize(i as usize, [LayoutUnit::ZERO; 2]);
            offsets.push(value);
        }
        GlyphStore {
            id: self.glyphs.iter().map(|g| g.id).collect(),
            advance: self.glyphs.iter().map(|g| g.advance).collect(),
            pen: self.glyphs.iter().map(|g| g.pen).collect(),
            cluster: self.glyphs.iter().map(|g| g.cluster.into()).collect(),
            flags: self.glyphs.iter().map(|g| g.flags).collect(),
            offsets,
            ..Default::default()
        }
    }

    fn expand(&self) -> ParagraphData {
        let len = self.text.len() as u32;
        let items = vec![Item {
            kind: ItemKind::Text,
            text: 0..len,
            style: 0,
            node: Some(self.source.node()),
            own_break_style: false,
        }];
        let shape_items: Vec<_> = self.runs.iter().map(|r| self.shape_item(r)).collect();
        let shape_features = crate::shape::FeatureSets::new(&shape_items, &self.styles);
        let breaks = BreakAnalysis::simple(
            (0..=self.clusters.len())
                .map(|i| {
                    let allowed = i != 0 && self.clusters[i - 1].flags & ALLOWED != 0;
                    BreakOpportunity {
                        offset: self.byte(i),
                        class: if allowed {
                            BreakClass::Allowed
                        } else {
                            BreakClass::Prohibited
                        },
                        min_content: allowed,
                    }
                })
                .collect(),
        );
        let glyphs = self.glyph_store();
        let UnitList { units, boxes } = build_units(
            &self.text,
            &items,
            &self.runs,
            &glyphs,
            &vec![0; len as usize],
            0,
            &breaks,
        );
        let mut data = Shaped {
            source_spans: Vec::new(),
            id: self.id,
            style: self.style.clone(),
            limits: self.limits.clone(),
            text: self.text.to_string(),
            items,
            styles: self.styles.clone(),
            combine_spans: Vec::new(),
            combine_geometry: Default::default(),
            style_metrics: vec![self.metrics],
            root_font_extents: self.root_font_extents,
            root_line_extents: self.root_line_extents,
            block_struts: Vec::new(),
            glyphs,
            runs: self.runs.to_vec(),
            shape_items,
            shape_features,
            breaks,
            units,
            boxes,
            clone_widths: Vec::new(),
            base_level: 0,
            bidi_paragraphs: vec![BidiParagraph {
                text: 0..len,
                base_level: 0,
                inline_level: 0,
            }],
            mapping: Some(OffsetMapping::single(self.source, len)),
            fonts: self.fonts.clone(),
            generations: self.generations,
            font_layer: self.font_layer.clone(),
            baselines: HashMap::new(),
        }
        .into_data();
        // Exactly one shaping cluster per grapheme, no first-line cuts,
        // French spacing or hyphens. Finalization cannot need a shape.
        let mut warnings = WarningSink::new(self.limits.max_warnings);
        let mut sat = Saturation::default();
        finalize_data(
            &mut data,
            None,
            &mut LayoutContext::new(),
            &mut warnings,
            &mut sat,
        );
        crate::line::prepare_hyphen_ends(&mut data);
        debug_assert!(warnings.pristine() && sat.is_clean());
        data
    }
}

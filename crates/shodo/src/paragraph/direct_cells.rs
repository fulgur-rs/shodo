use super::Paragraph;

/// A horizontal glyph with zero placement offset, in source-byte order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellGlyph {
    /// Glyph index in the cell's font face.
    pub id: u32,
    /// Horizontal advance in CSS pixels.
    pub advance: f32,
}

/// One cell accepted by [`Paragraph::direct_cells`].
#[derive(Clone, Debug)]
pub struct ShapedCell {
    /// Font bytes and face index for the glyphs.
    pub font: peniko::FontData,
    /// Resolved font size in CSS pixels, including font-size adjustment.
    pub font_size: f32,
    /// Sum of the glyph advances in CSS pixels.
    pub advance: f32,
    /// One glyph per ASCII byte, in drawing order.
    pub glyphs: Vec<CellGlyph>,
}

impl Paragraph {
    /// Extract natural, unpositioned glyph advances for newline-separated cells.
    ///
    /// Each cell must contain at most 32 bytes of ASCII letters, digits or interior spaces, shape
    /// left-to-right in one static face with one glyph per byte and zero glyph
    /// offsets, and fit the finite nonnegative content width in CSS pixels.
    /// The input must match the processed paragraph text. The glyph at index
    /// `i` corresponds to byte `i` of that cell.
    ///
    /// This returns all cells in source order or `None` for the entire input.
    /// Callers supply the baseline, alignment and paint style. Use
    /// [`Paragraph::break_all`] when line geometry, decoration, or fallback is needed.
    pub fn direct_cells(&self, input: &str, width: f32) -> Option<Vec<ShapedCell>> {
        let d = &self.data;
        if !width.is_finite()
            || width < 0.0
            || d.style.direction != crate::geometry::Direction::Ltr
            || d.boxes.len() > 1
            || d.boxes
                .iter()
                .any(|b| b.percent_sides != 0 || b.edges != Default::default())
            || !d.floats.is_empty()
            || !d.ruby.containers.is_empty()
            || d.needs_spacing
            || d.first_line.is_some()
            || !d.combine_spans.is_empty()
            || d.style.writing_mode != crate::geometry::WritingMode::HorizontalTb
            || d.text != input
            || !input.is_ascii()
            || d.glyphs.spacing.is_some()
            || d.glyphs.leading.is_some()
        {
            return None;
        }
        let mut out = Vec::new();
        let mut units = d.units.iter().filter(|unit| {
            !matches!(
                unit.kind,
                crate::analysis::units::UnitKind::Open { .. }
                    | crate::analysis::units::UnitKind::Close { .. }
            )
        });
        for (base, cell) in input.split('\n').scan(0usize, |base, cell| {
            let start = *base;
            *base += cell.len() + 1;
            Some((start, cell))
        }) {
            if base != 0 {
                let separator = units.next()?;
                if !matches!(
                    separator.kind,
                    crate::analysis::units::UnitKind::ForcedBreak
                ) || separator.text != (base as u32 - 1..base as u32)
                {
                    return None;
                }
            }
            if cell.is_empty() || cell.len() > 32 || cell.starts_with(' ') || cell.ends_with(' ') {
                return None;
            }
            let mut glyphs = Vec::with_capacity(cell.len());
            let mut font = None;
            let mut size = None;
            let mut advance = 0.;
            for (offset, byte) in cell.bytes().enumerate() {
                if !byte.is_ascii_alphanumeric() && byte != b' ' {
                    return None;
                }
                let u = units.next()?;
                let crate::analysis::units::UnitKind::Cluster {
                    run,
                    glyphs: ref range,
                    ..
                } = u.kind
                else {
                    return None;
                };
                let gi = range.start as usize;
                if u.level != 0
                    || u.shared_cluster.is_some()
                    || range.len() != 1
                    || u.text != ((base + offset) as u32..(base + offset + 1) as u32)
                    || d.glyphs.offset_inline[gi].to_f32() != 0.
                    || d.glyphs.offset_block[gi].to_f32() != 0.
                {
                    return None;
                }
                let run = &d.runs[run as usize];
                if size
                    .replace(run.font_size)
                    .is_some_and(|s| s != run.font_size)
                    || run.instance.embolden
                    || run.instance.skew.is_some()
                    || !run.instance.coords.is_empty()
                    || !run.instance.variations.is_empty()
                    || d.glyphs.cluster[gi] != u.text.start
                {
                    return None;
                }
                let face = run.font;
                if font.replace(face).is_some_and(|f| f != face) {
                    return None;
                }
                let a = d.glyphs.advance[gi].to_f32();
                advance += a;
                glyphs.push(CellGlyph {
                    id: d.glyphs.id[gi],
                    advance: a,
                });
            }
            if advance > width {
                return None;
            }
            out.push(ShapedCell {
                font: d.fonts.font_data(font?)?,
                font_size: size?,
                advance,
                glyphs,
            });
        }
        if units.next().is_some() {
            return None;
        }
        Some(out)
    }
}

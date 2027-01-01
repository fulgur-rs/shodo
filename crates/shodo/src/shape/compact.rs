//! Single-face horizontal input. The borrowed result lives only until the
//! consumer has read the shaper's buffer back into its final representation.
use super::{GlyphStore, LayoutUnit, Saturation, ShapedRun, orientation::RunOrientation};
use crate::LayoutContext;
use crate::font::{FontCollection, FontMatch};
use crate::limits::WarningSink;
use crate::style::InlineStyle;
use std::{ops::Range, sync::Arc};

/// Count horizontal features before allocating the retained array.
pub(crate) fn feature_bytes(style: &InlineStyle) -> u64 {
    let mut bytes = 0u64;
    super::features::visit_features(style, |_, _| {
        bytes = bytes.saturating_add(size_of::<harfrust::Feature>() as u64);
    });
    bytes
}

pub(crate) fn features(style: &InlineStyle) -> Arc<[harfrust::Feature]> {
    super::features::for_orientation(style, RunOrientation::Horizontal).into()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare(
    cx: &mut LayoutContext,
    fonts: &FontCollection,
    found: &Arc<FontMatch>,
    style: &InlineStyle,
    script: [u8; 4],
    features: &Arc<[harfrust::Feature]>,
    text: Range<u32>,
    remaining: u64,
) -> Option<ShapedRun> {
    let (data, expansion) = fonts.shaping_face(found.id)?;
    // The full path may split a budget window even if the actual output
    // fits. Only accept a whole input with room for the expansion bound.
    if super::expansion_window(expansion, false, remaining).ok()? < text.len() {
        return None;
    }
    let mut warnings = WarningSink::new(Some(1));
    let resolved =
        cx.window_instances
            .resolve(found, style, script, features, &mut warnings, || {
                super::prepare_run(fonts, &data, found, style, script, features)
            });

    warnings.pristine().then(|| ShapedRun {
        shaping_input: 0,
        glyphs: 0..0,
        text,
        item: 0,
        orientation: RunOrientation::Horizontal,
        font: found.id,
        font_size: resolved.2,
        instance: resolved.1.clone(),
    })
}

pub(crate) fn shape<T>(
    cx: &mut LayoutContext,
    fonts: &FontCollection,
    run: &ShapedRun,
    text: &str,
    bytes: Range<u32>,
    read: impl FnOnce(&harfrust::Buffer, f32) -> Option<T>,
) -> Option<T> {
    let instance = &run.instance;
    let shared = fonts.shaper_data(run.font)?;
    let font = shared
        .instance_builder()
        .normalized_coords(instance.coords.iter().copied())
        .build();
    let shaper = harfrust::ShaperFont::new(&font);
    let start = bytes.start as usize;
    let end = bytes.end as usize;
    let input = &text[start..end];
    let mut buffer = cx.scratch.take().unwrap_or_default();
    buffer.clear();
    buffer.reserve(input.len());
    for (i, c) in input.char_indices() {
        buffer.push(c as u32, bytes.start + i as u32);
    }
    let before = text[..start].char_indices().rev().nth(4).map_or(0, |v| v.0);
    let after = text[end..]
        .char_indices()
        .nth(5)
        .map_or(text.len(), |v| end + v.0);
    buffer.set_pre_context(&text[before..start]);
    buffer.set_post_context(&text[end..after]);
    buffer.set_direction(harfrust::Direction::LeftToRight);
    buffer.set_script(Some(
        harfrust::Script::from_iso15924_tag(harfrust::Tag::new(&instance.script))
            .unwrap_or(harfrust::Script::UNKNOWN),
    ));
    if let Some(language) = instance.language.as_ref().and_then(|l| l.parse().ok()) {
        buffer.set_language(Some(language));
    }
    buffer.set_flags(
        harfrust::BufferFlags::PRODUCE_UNSAFE_TO_CONCAT
            | harfrust::BufferFlags::REMOVE_DEFAULT_IGNORABLES,
    );
    let scalars = buffer.len();
    super::shape_buffer(
        &mut cx.plans,
        run.font,
        &shaper,
        &mut buffer,
        &instance.features,
        scalars,
    )
    .ok()?;
    let result = read(&buffer, run.font_size / shaper.units_per_em() as f32);
    super::recycle_buffer(cx, buffer, input.len());
    result
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Glyph {
    pub(crate) id: u32,
    pub(crate) advance: LayoutUnit,
    pub(crate) pen: LayoutUnit,
    pub(crate) cluster: u8,
    pub(crate) ordinal: u8,
    pub(crate) run: u8,
    /// Low bits are per-glyph safety. A one-to-one cluster can use the
    /// remaining bits for line breaks and spacing.
    pub(crate) flags: u8,
}

pub(crate) const UNSAFE_BREAK: u8 = 1;
pub(crate) const UNSAFE_CONCAT: u8 = 2;

#[derive(Default)]
pub(crate) struct Output {
    pub(crate) glyphs: Vec<Glyph>,
    pub(crate) offsets: Vec<(u32, [LayoutUnit; 2])>,
}

impl Output {
    pub(crate) fn append(&mut self, buffer: &harfrust::Buffer, scale: f32) -> Option<()> {
        let mut sat = Saturation::default();
        let mut pen = LayoutUnit::ZERO;
        for (info, pos) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            let advance = LayoutUnit::from_f32_round(pos.x_advance as f32 * scale, &mut sat);
            let offset = placement(pos, scale, &mut sat);
            if offset != [LayoutUnit::ZERO; 2] {
                self.offsets.push((self.glyphs.len() as u32, offset));
            }
            self.glyphs.push(Glyph {
                id: info.glyph_id,
                advance,
                pen,
                cluster: info.cluster.try_into().ok()?,
                ordinal: 0,
                run: 0,
                flags: u8::from(info.unsafe_to_break()) | (u8::from(info.unsafe_to_concat()) << 1),
            });
            pen = pen.add(advance, &mut sat);
            if advance < LayoutUnit::ZERO || pen.raw() > super::RUN_PEN_LIMIT {
                return None;
            }
        }
        sat.is_clean().then_some(())
    }
}

/// The full glyph store converts both coordinates even for an edge
/// measured solely for its width. Preserve that saturation check.
pub(crate) fn placement(
    pos: &harfrust::GlyphPosition,
    scale: f32,
    sat: &mut Saturation,
) -> [LayoutUnit; 2] {
    if pos.x_offset == 0 && pos.y_offset == 0 {
        return [LayoutUnit::ZERO; 2];
    }
    [
        LayoutUnit::from_f32_round(pos.x_offset as f32 * scale, sat),
        LayoutUnit::from_f32_round(-(pos.y_offset as f32) * scale, sat),
    ]
}

pub(crate) fn glyph_store(glyphs: &[Glyph], positions: &[(u32, [LayoutUnit; 2])]) -> GlyphStore {
    let mut offsets = Vec::new();
    for &(i, value) in positions {
        offsets.resize(i as usize, [LayoutUnit::ZERO; 2]);
        offsets.push(value);
    }
    GlyphStore {
        id: glyphs.iter().map(|g| g.id).collect(),
        advance: glyphs.iter().map(|g| g.advance).collect(),
        pen: glyphs.iter().map(|g| g.pen).collect(),
        cluster: glyphs.iter().map(|g| g.cluster.into()).collect(),
        flags: glyphs
            .iter()
            .map(|g| g.flags & (UNSAFE_BREAK | UNSAFE_CONCAT))
            .collect(),
        offsets,
        ..Default::default()
    }
}

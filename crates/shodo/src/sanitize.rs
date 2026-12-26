//! Normalization of caller-supplied `f32` values at build time, so that line
//! layout and the output views only ever see finite, in-range numbers.
//! Replaced values are reported through the bounded warning sink.

use crate::builder::RawItem;
use crate::geometry::{LayoutUnit, Saturation};
use crate::limits::{WarningKind, WarningSink};
use crate::node::{InlineEdgeLengths, InlineEdgePercents, InlineEdges, Sides};
use crate::paragraph::{AtomicSize, LineConstraint};
use crate::style::{InlineStyle, LineHeight, LineOptions, TabSize, VerticalAlign};

/// Round every caller length once before layout or geometry reads it.
pub(crate) fn layout_length(
    value: f32,
    non_negative: bool,
    warnings: &mut WarningSink,
    sat: &mut Saturation,
) -> f32 {
    let v = if non_negative {
        non_negative_length(value, "layout length", warnings)
    } else {
        length(value, "layout length", warnings)
    };
    LayoutUnit::from_f32_round(v, sat).to_f32()
}

/// Line options with the caller's `text-indent` length and group padding
/// rounded like any other signed layout length.
pub(crate) fn line_options(
    options: &LineOptions,
    warnings: &mut WarningSink,
    sat: &mut Saturation,
) -> LineOptions {
    let mut options = *options;
    options.text_indent.length = layout_length(options.text_indent.length, false, warnings, sat);
    options.group_padding = layout_length(options.group_padding, false, warnings, sat);
    options
}

pub(crate) fn atomic(
    mut value: AtomicSize,
    warnings: &mut WarningSink,
    sat: &mut Saturation,
) -> AtomicSize {
    value.inline_size = layout_length(value.inline_size, true, warnings, sat);
    value.block_size = layout_length(value.block_size, true, warnings, sat);
    value.baseline = value
        .baseline
        .map(|v| layout_length(v, false, warnings, sat));
    for v in [
        &mut value.margins.inline_start,
        &mut value.margins.inline_end,
        &mut value.margins.block_start,
        &mut value.margins.block_end,
    ] {
        *v = layout_length(*v, false, warnings, sat);
    }
    value
}

pub(crate) fn constraint<'a>(
    mut value: LineConstraint<'a>,
    warnings: &mut WarningSink,
    sat: &mut Saturation,
) -> LineConstraint<'a> {
    value.available_inline_size = layout_length(value.available_inline_size, true, warnings, sat);
    value.inline_start_offset = layout_length(value.inline_start_offset, false, warnings, sat);
    value.block_offset = layout_length(value.block_offset, false, warnings, sat);
    value.block_start_leading = layout_length(value.block_start_leading, true, warnings, sat);
    value.max_block_size = value
        .max_block_size
        .map(|v| layout_length(v, true, warnings, sat));
    if let Some(metrics) = &mut value.external_metrics {
        metrics.line_over = layout_length(metrics.line_over, true, warnings, sat);
        metrics.line_under = layout_length(metrics.line_under, true, warnings, sat);
    }
    value
}

/// Largest accepted magnitude of a length that may be negative (spacing,
/// margins, `vertical-align` lengths); larger values are clamped.
const MAX_LENGTH: f32 = 1.0e7;

/// Largest accepted font size in px; larger values are clamped.
const MAX_FONT_SIZE: f32 = 1.0e6;

/// Initial values of `font-weight` and `font-width` (CSS Fonts 4).
const INITIAL_FONT_WEIGHT: f32 = 400.0;
const INITIAL_FONT_WIDTH: f32 = 100.0;

fn finite_or(v: f32, fallback: f32, what: &str, warnings: &mut WarningSink) -> f32 {
    if v.is_finite() {
        v
    } else {
        warnings.push_lazy(WarningKind::NonFiniteInput, || {
            format!("non-finite {what} replaced with {fallback}")
        });
        fallback
    }
}

/// Finite value clamped to `±MAX_LENGTH`.
fn length(v: f32, what: &str, warnings: &mut WarningSink) -> f32 {
    let v = finite_or(v, 0.0, what, warnings);
    if v.abs() > MAX_LENGTH {
        warnings.push_lazy(WarningKind::Saturated, || {
            format!("{what} clamped to 1e7 px")
        });
        v.clamp(-MAX_LENGTH, MAX_LENGTH)
    } else {
        v
    }
}

/// Finite, non-negative value clamped to `MAX_LENGTH`.
fn non_negative_length(v: f32, what: &str, warnings: &mut WarningSink) -> f32 {
    let v = length(v, what, warnings);
    if v < 0.0 {
        warnings.push_lazy(WarningKind::NegativeInput, || {
            format!("negative {what} replaced with 0")
        });
        0.0
    } else {
        v
    }
}

/// Finite and non-negative, without an upper clamp (the value is scaled or
/// converted with saturation later).
fn non_negative(v: f32, what: &str, warnings: &mut WarningSink) -> f32 {
    let v = finite_or(v, 0.0, what, warnings);
    if v < 0.0 {
        warnings.push_lazy(WarningKind::NegativeInput, || {
            format!("negative {what} replaced with 0")
        });
        0.0
    } else {
        v
    }
}

/// Finite, non-negative font size clamped to `MAX_FONT_SIZE`.
pub(crate) fn font_size(size: f32, warnings: &mut WarningSink) -> f32 {
    let size = non_negative(size, "font-size", warnings);
    if size > MAX_FONT_SIZE {
        warnings.push(WarningKind::Saturated, "font-size clamped to 1e6 px");
        MAX_FONT_SIZE
    } else {
        size
    }
}

/// Sanitizes every float of an interned style except `font_size`, which the
/// paragraph clamps separately.
pub(crate) fn style(s: &mut InlineStyle, warnings: &mut WarningSink) {
    if s.lang
        .as_deref()
        .is_some_and(|language| !crate::analysis::language::recognized(language))
    {
        warnings.push(
            WarningKind::Unsupported,
            "unknown or invalid lang; using root language",
        );
        s.lang = None;
    }
    s.line_height = match s.line_height {
        LineHeight::Normal => LineHeight::Normal,
        LineHeight::Px(v) => LineHeight::Px(non_negative(v, "line-height", warnings)),
        LineHeight::Number(n) => LineHeight::Number(non_negative(n, "line-height", warnings)),
    };
    for decoration in [&mut s.paint.underline, &mut s.paint.strikethrough]
        .into_iter()
        .flatten()
    {
        for (value, non_negative) in [
            (&mut decoration.offset, false),
            (&mut decoration.thickness, true),
        ] {
            *value = value.and_then(|v| {
                if !v.is_finite() {
                    warnings.push(
                        WarningKind::NonFiniteInput,
                        "non-finite decoration length replaced with font metric",
                    );
                    None
                } else {
                    Some(if non_negative {
                        non_negative_length(v, "decoration thickness", warnings)
                    } else {
                        length(v, "decoration offset", warnings)
                    })
                }
            });
        }
    }
    s.letter_spacing = length(s.letter_spacing, "letter-spacing", warnings);
    s.word_spacing = length(s.word_spacing, "word-spacing", warnings);
    s.word_spacing_percent = length(s.word_spacing_percent, "word-spacing percentage", warnings);
    s.tab_size = match s.tab_size {
        TabSize::Spaces(n) => TabSize::Spaces(non_negative(n, "tab-size", warnings)),
        TabSize::Px(v) => TabSize::Px(non_negative(v, "tab-size", warnings)),
    };
    if let VerticalAlign::Length(v) = s.vertical_align {
        s.vertical_align = VerticalAlign::Length(length(v, "vertical-align", warnings));
    }
    s.font_weight = finite_or(s.font_weight, INITIAL_FONT_WEIGHT, "font-weight", warnings);
    s.font_width = finite_or(s.font_width, INITIAL_FONT_WIDTH, "font-width", warnings);
    for variation in &mut s.font_variations {
        variation.value = finite_or(variation.value, 0.0, "font variation", warnings);
    }
    if let Some(adjust) = &mut s.font_size_adjust {
        adjust.value = non_negative(adjust.value, "font-size-adjust", warnings);
    }
}

fn sides(s: &mut Sides, what: &str, allow_negative: bool, warnings: &mut WarningSink) {
    for v in s.values_mut() {
        *v = if allow_negative {
            length(*v, what, warnings)
        } else {
            non_negative_length(*v, what, warnings)
        };
    }
}

/// Margins may be negative (CSS 2.1 §8.3); padding and border widths may not
/// (CSS 2.1 §8.4, §8.5.1).
pub(crate) fn edges(e: &mut InlineEdges, warnings: &mut WarningSink) {
    sides(&mut e.margin, "margin", true, warnings);
    sides(&mut e.border, "border width", false, warnings);
    sides(&mut e.padding, "padding", false, warnings);
}

/// Largest accepted magnitude of an edge percentage as a fraction
/// (10,000,000%); larger values are clamped.
const MAX_EDGE_PERCENT: f32 = 1.0e5;

/// Finite percentage fractions clamped to `±MAX_EDGE_PERCENT`. Negative
/// padding percentages are kept: they combine with the px part before the
/// resolved padding is clamped to zero.
pub(crate) fn edge_percents(p: &mut InlineEdgePercents, warnings: &mut WarningSink) {
    for (s, what) in [
        (&mut p.margin, "margin percentage"),
        (&mut p.padding, "padding percentage"),
    ] {
        for v in s.values_mut() {
            let finite = finite_or(*v, 0.0, what, warnings);
            *v = if finite.abs() > MAX_EDGE_PERCENT {
                warnings.push_lazy(WarningKind::Saturated, || format!("{what} clamped to 1e5"));
                finite.clamp(-MAX_EDGE_PERCENT, MAX_EDGE_PERCENT)
            } else {
                finite
            };
        }
    }
}

/// Whether some percentage of `p` stays nonzero after [`edge_percents`].
pub(crate) fn edge_percents_nonzero(p: &InlineEdgePercents) -> bool {
    p.margin
        .values()
        .into_iter()
        .chain(p.padding.values())
        .any(|v| v.is_finite() && v != 0.0)
}

/// Finite, non-negative percentage basis clamped to `MAX_LENGTH`.
pub(crate) fn edge_basis(basis: f32, warnings: &mut WarningSink) -> f32 {
    non_negative_length(basis, "percentage basis", warnings)
}

/// Sanitize the px parts of `e`, then add the percentage parts of `p`
/// resolved against `basis`. The px part of a padding side with a percentage
/// may be negative (`calc(10% - 4px)`); only the resolved sum is clamped to
/// zero. Margins stay within `±MAX_LENGTH` and padding within
/// `0..=MAX_LENGTH`.
pub(crate) fn resolve_edge_percents(
    e: &mut InlineEdges,
    p: &InlineEdgePercents,
    extra: Option<InlineEdgeLengths>,
    basis: f32,
    warnings: &mut WarningSink,
) {
    sides(&mut e.margin, "margin", true, warnings);
    sides(&mut e.border, "border width", false, warnings);
    // With a resolver every padding side may depend on the basis, so a
    // negative px part is kept until the resolved sum is clamped.
    for (v, pct) in e.padding.values_mut().into_iter().zip(p.padding.values()) {
        *v = if pct == 0.0 && extra.is_none() {
            non_negative_length(*v, "padding", warnings)
        } else {
            length(*v, "padding", warnings)
        };
    }
    for (px, pct) in [(&mut e.margin, &p.margin), (&mut e.padding, &p.padding)] {
        for (v, pct) in px.values_mut().into_iter().zip(pct.values()) {
            *v += pct * basis;
        }
    }
    if let Some(extra) = extra {
        for (px, add) in [
            (&mut e.margin, extra.margin),
            (&mut e.padding, extra.padding),
        ] {
            for (v, add) in px.values_mut().into_iter().zip(add.values()) {
                *v += add;
            }
        }
    }
    sides(&mut e.margin, "resolved margin", true, warnings);
    for v in e.padding.values_mut() {
        // A percentage can legitimately cancel the px part, or the reverse;
        // the used padding is then zero, without a warning.
        *v = length(v.max(0.0), "resolved padding", warnings);
    }
}

/// Lengths from an edge resolver, with non-finite values replaced by zero
/// and magnitudes clamped like any signed length.
fn resolved_lengths(
    mut lengths: InlineEdgeLengths,
    warnings: &mut WarningSink,
) -> InlineEdgeLengths {
    for (s, what) in [
        (&mut lengths.margin, "resolved margin length"),
        (&mut lengths.padding, "resolved padding length"),
    ] {
        for v in s.values_mut() {
            *v = length(*v, what, warnings);
        }
    }
    lengths
}

/// Sanitize recorded edges, then resolve percentage edges against `basis`.
/// Returns whether any open inline box keeps a nonzero percentage.
/// Sanitize the edges of `items` and resolve their percentages against
/// `basis`. `first_line` holds the first-line px edges of some inline boxes,
/// by item index: they resolve with the percentages of the same box.
pub(crate) fn items(
    items: &mut [RawItem],
    first_line: &mut crate::hashing::FastMap<u32, InlineEdges>,
    basis: f32,
    warnings: &mut WarningSink,
) -> bool {
    let mut has_percents = false;
    for (index, item) in items.iter_mut().enumerate() {
        match item {
            RawItem::Open {
                edges: e, percents, ..
            } => {
                if let Some(p) = percents.as_deref_mut() {
                    edge_percents(&mut p.percents, warnings);
                    if p.is_empty() {
                        *percents = None;
                    }
                }
                let first = u32::try_from(index)
                    .ok()
                    .and_then(|index| first_line.get_mut(&index));
                match percents.as_deref() {
                    Some(p) => {
                        has_percents = true;
                        let extra = p
                            .resolver
                            .as_ref()
                            .map(|r| resolved_lengths(r.resolve(basis), warnings));
                        resolve_edge_percents(e, &p.percents, extra, basis, warnings);
                        if let Some(first) = first {
                            resolve_edge_percents(first, &p.percents, extra, basis, warnings);
                        }
                    }
                    None => {
                        edges(e, warnings);
                        if let Some(first) = first {
                            edges(first, warnings);
                        }
                    }
                }
            }
            RawItem::Atomic { edges: e, .. } => edges(e, warnings),
            _ => {}
        }
    }
    has_percents
}

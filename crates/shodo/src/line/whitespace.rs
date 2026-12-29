//! Shared trailing whitespace policy. Advances remain available to painting
//! and selection even when excluded from line fitting or alignment.
use crate::analysis::bidi::skips_bidi_controls;
use crate::analysis::units::{TrailingSpace, UnitKind};
use crate::geometry::{LayoutUnit, Saturation};
use crate::output::BreakReason;
use crate::paragraph::ParagraphData;
use crate::style::{TextWrapMode, WhiteSpaceCollapse};

#[cfg(test)]
std::thread_local! {
    pub(super) static OBSTRUCTION_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn classify_trailing_space(data: &ParagraphData, i: usize) -> TrailingSpace {
    TrailingSpace {
        hangable: is_hangable(data, i),
        transparent: is_transparent(data, i),
    }
}

pub(super) fn hangable(data: &ParagraphData, i: usize) -> bool {
    data.units[i].trailing_space.hangable
}

fn is_hangable(data: &ParagraphData, i: usize) -> bool {
    let unit = &data.units[i];
    let eligible = match unit.kind {
        UnitKind::Cluster { space: true, .. } | UnitKind::Tab => true,
        UnitKind::Cluster { space: false, .. } => {
            other_space_separators(&data.text[unit.text.start as usize..unit.text.end as usize])
        }
        _ => false,
    };
    if !eligible || data.combine_at_text(unit.text.start).is_some() {
        return false;
    }
    let s = &data.styles[data.items[unit.item as usize].style as usize];
    match s.white_space_collapse {
        WhiteSpaceCollapse::Collapse
        | WhiteSpaceCollapse::PreserveBreaks
        | WhiteSpaceCollapse::PreserveSpaces => true,
        WhiteSpaceCollapse::Preserve => s.text_wrap_mode != TextWrapMode::NoWrap,
        WhiteSpaceCollapse::BreakSpaces => false,
    }
}

/// Whether a cluster is made of other space separators: the general category
/// Zs characters except U+0020 SPACE and U+00A0 NO-BREAK SPACE (CSS Text 3
/// §4.1.3), which hang at the end of a line like spaces. Unlike collapsible
/// spaces they stay there, except a collapsible U+1680 (`quirk::trims`).
fn other_space_separators(text: &str) -> bool {
    // Every such character is outside ASCII and Latin-1.
    text.as_bytes().first().is_some_and(|b| *b >= 0xe1)
        && text.chars().all(|c| {
            matches!(
                c,
                '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
            )
        })
}

/// Whether unit `i` is a cluster of other space separators that is kept at
/// the end of a line (a collapsible U+1680 is removed there instead).
pub(super) fn other_space(data: &ParagraphData, i: usize) -> bool {
    let unit = &data.units[i];
    matches!(unit.kind, UnitKind::Cluster { space: false, .. })
        && other_space_separators(&data.text[unit.text.start as usize..unit.text.end as usize])
        && !super::quirk::trims(data, i)
}

/// First unit of `hang_start..end` from which collapsible spaces are removed
/// at the end of the line: those before the last other space separator of
/// the line are not at its end, so they hang with it (CSS Text 3 §4.1.3).
pub(crate) fn trim_start(data: &ParagraphData, hang_start: usize, end: usize) -> usize {
    (hang_start..end)
        .rev()
        .find(|&i| other_space(data, i))
        .map_or(hang_start, |i| i + 1)
}

/// A collapsible U+1680 OGHAM SPACE MARK that ends the line (at or after
/// its `trim_start`) is removed, glyph included, since unlike a space it is
/// visible (CSS Text 3 §4.1.3).
pub(crate) fn removed_ogham(data: &ParagraphData, i: usize, trim_start: usize) -> bool {
    let unit = &data.units[i];
    i >= trim_start
        && super::quirk::trims(data, i)
        && data
            .text
            .get(unit.text.start as usize..unit.text.end as usize)
            == Some("\u{1680}")
}

pub(super) fn preserved(data: &ParagraphData, i: usize) -> bool {
    let s = &data.styles[data.items[data.units[i].item as usize].style as usize];
    s.white_space_collapse == WhiteSpaceCollapse::Preserve
}

/// Bidi-class membership tests with a constant-time path for ASCII, where
/// the boundary-neutral controls are 00-08, 0E-1B and 7F.
fn transparent_char(c: char) -> bool {
    use unicode_bidi::BidiClass::*;
    if c.is_ascii() {
        return matches!(c, '\0'..='\u{8}' | '\u{e}'..='\u{1b}' | '\u{7f}');
    }
    !skips_bidi_controls(c)
        && matches!(
            unicode_bidi::bidi_class(c),
            LRI | RLI | FSI | PDI | LRE | RLE | LRO | RLO | PDF | BN
        )
}

/// Characters UAX #9 L1 resets at the end of a line: whitespace, segment and
/// paragraph separators, isolate/embedding controls and boundary neutrals.
fn trailing_char(c: char) -> bool {
    use unicode_bidi::BidiClass::*;
    if c.is_ascii() {
        return matches!(c, '\t'..='\r' | ' ' | '\u{1c}'..='\u{1f}') || transparent_char(c);
    }
    !skips_bidi_controls(c)
        && matches!(
            unicode_bidi::bidi_class(c),
            WS | S | B | LRI | RLI | FSI | PDI | LRE | RLE | LRO | RLO | PDF | BN
        )
}

pub(crate) fn transparent(data: &ParagraphData, i: usize) -> bool {
    data.units[i].trailing_space.transparent
}

fn is_transparent(data: &ParagraphData, i: usize) -> bool {
    match data.units[i].kind {
        UnitKind::Close { .. }
        | UnitKind::BidiControl
        | UnitKind::Float { .. }
        | UnitKind::Absolute { .. }
        | UnitKind::ForcedBreak => true,
        UnitKind::Cluster { .. } => data.text
            [data.units[i].text.start as usize..data.units[i].text.end as usize]
            .chars()
            .all(transparent_char),
        _ => false,
    }
}

/// End edges that occur between a preserved glyph and the line edge.
pub(super) fn obstructed(data: &ParagraphData, end: usize) -> bool {
    // The width index belongs to this exact set of units and resolved edges.
    // Use the same boundary for line fitting, intrinsic widths and quirks.
    if let Some(index) = &data.width_index {
        return index.obstructed[end];
    }
    scan_obstruction(data, end)
}

pub(super) fn scan_obstruction(data: &ParagraphData, end: usize) -> bool {
    for (offset, u) in data.units[end..].iter().enumerate() {
        #[cfg(test)]
        OBSTRUCTION_VISITS.with(|visits| visits.set(visits.get() + 1));
        match u.kind {
            UnitKind::Close { box_index } => {
                if super::quirk::end_edge(data, box_index) {
                    return true;
                }
            }
            UnitKind::BidiControl | UnitKind::Float { .. } | UnitKind::Absolute { .. } => {}
            UnitKind::Cluster { .. } if transparent(data, end + offset) => {}
            _ => break,
        }
    }
    super::decoration::ancestors(data, end).any(|b| {
        #[cfg(test)]
        OBSTRUCTION_VISITS.with(|visits| visits.set(visits.get() + 1));
        super::decoration::cloned(data, b) && super::quirk::end_edge(data, b)
    })
}

pub(super) fn fits_hanging(data: &ParagraphData, i: usize) -> bool {
    hangable(data, i) && (!preserved(data, i) || !obstructed(data, i + 1))
}

pub(super) fn trailing(
    data: &ParagraphData,
    start: usize,
    end: usize,
    widths: &[LayoutUnit],
    sat: &mut Saturation,
) -> (usize, LayoutUnit) {
    let mut begin = end;
    let mut sum = LayoutUnit::ZERO;
    let mut blocked = obstructed(data, end);
    for i in (start..end).rev() {
        if let UnitKind::Close { box_index } = data.units[i].kind {
            blocked |= super::quirk::end_edge(data, box_index);
        } else if hangable(data, i) && (!preserved(data, i) || !blocked) {
            begin = i;
            sum = sum.add(widths[i - start], sat);
        } else if !transparent(data, i) {
            break;
        }
    }
    (begin, sum)
}

/// Start of the backward run `trailing` scans, without widths and without
/// `finalize` resetting it when the hanging advance is zero. Every unit in
/// `start..end` that `trailing` would hang lies at or after it; quirks-mode
/// text presence (`line::quirk`) uses it so zero-width spaces still trim.
pub(crate) fn trailing_start(data: &ParagraphData, start: usize, end: usize) -> usize {
    let mut begin = end;
    let mut blocked = obstructed(data, end);
    for i in (start..end).rev() {
        if let UnitKind::Close { box_index } = data.units[i].kind {
            blocked |= super::quirk::end_edge(data, box_index);
        } else if !(hangable(data, i) && (!preserved(data, i) || !blocked)) && !transparent(data, i)
        {
            break;
        }
        begin = i;
    }
    begin
}

/// Logical trailing spaces/tabs, including both retained and hanging advances.
/// Inline end edges and transparent markers do not contribute to this measure.
pub(crate) fn trailing_advance(
    data: &ParagraphData,
    start: usize,
    end: usize,
    widths: &[LayoutUnit],
    sat: &mut Saturation,
) -> LayoutUnit {
    let mut sum = LayoutUnit::ZERO;
    for i in (start..end).rev() {
        if data.units[i].combine.is_some() {
            break;
        }
        if matches!(
            data.units[i].kind,
            UnitKind::Cluster { space: true, .. } | UnitKind::Tab
        ) {
            sum = sum.add(widths[i - start], sat);
        } else if !transparent(data, i) {
            break;
        }
    }
    sum
}

/// UAX #9 L1 resets logical trailing whitespace and isolate controls
/// regardless of CSS hanging. Inline edges and zero-width anchors do not end
/// that sequence.
pub(super) fn bidi_trailing(data: &ParagraphData, start: usize, end: usize) -> usize {
    let mut begin = end;
    for i in (start..end).rev() {
        match data.units[i].kind {
            UnitKind::Cluster { .. } => {
                if data.combine_at_text(data.units[i].text.start).is_some() {
                    break;
                }
                let text =
                    &data.text[data.units[i].text.start as usize..data.units[i].text.end as usize];
                if text.chars().all(trailing_char) {
                    begin = i;
                } else {
                    break;
                }
            }
            UnitKind::Tab => {
                if data.combine_at_text(data.units[i].text.start).is_some() {
                    break;
                }
                begin = i;
            }
            // L1 also resets isolate initiators and PDI in that sequence;
            // other controls (removed by X9) are skipped like edges.
            UnitKind::BidiControl
                if super::fragments::isolate_control(data, &data.units[i]).is_some() =>
            {
                begin = i;
            }
            UnitKind::Close { .. }
            | UnitKind::BidiControl
            | UnitKind::Float { .. }
            | UnitKind::Absolute { .. }
            | UnitKind::ForcedBreak => {}
            _ => break,
        }
    }
    begin
}

/// Fit has already excluded eligible whitespace. Forced/end lines keep the
/// part of preserved whitespace that fits, before alignment/justification.
pub(super) fn finalize(
    data: &ParagraphData,
    start: usize,
    scan: &mut super::Scan,
    available: LayoutUnit,
    indent: LayoutUnit,
    sat: &mut Saturation,
) {
    let (_, total) = trailing(data, start, scan.end, &scan.widths, sat);
    // A removed ogham space mark leaves no advance to hang, though it still
    // keeps the line's trailing run.
    let cut = trim_start(data, scan.hang_start.max(start), scan.end);
    let removed = (cut..scan.end)
        .filter(|&i| removed_ogham(data, i, cut))
        .fold(LayoutUnit::ZERO, |sum, i| {
            sum.add(scan.widths[i - start], sat)
        });
    scan.hanging_end = total.sub(removed, sat);
    if matches!(scan.reason, BreakReason::Regular | BreakReason::Emergency) {
        return;
    }
    // Only the preserved spaces that the forced break directly follows hang
    // conditionally; those before an other space separator that hangs
    // unconditionally (such as an ideographic space under
    // `white-space: normal`) are not followed by the forced break and hang
    // unconditionally too (CSS Text 3 §4.1.3). Collapsible spaces between
    // them and the break are removed, so they do not count.
    let conditional_start = (scan.hang_start..scan.end)
        .rev()
        .find(|i| other_space(data, *i) && hangable(data, *i) && !preserved(data, *i))
        .map_or(scan.hang_start, |i| i + 1);
    let conditional = (conditional_start..scan.end)
        .filter(|i| hangable(data, *i) && preserved(data, *i))
        .fold(LayoutUnit::ZERO, |sum, i| {
            sum.add(scan.widths[i - start], sat)
        });
    let retained = available
        .sub(indent, sat)
        .sub(scan.content, sat)
        .max(LayoutUnit::ZERO)
        .min(conditional);
    scan.content = scan.content.add(retained, sat);
    let hanging = total.sub(retained, sat);
    scan.hanging_end = hanging.sub(removed, sat);
    if hanging == LayoutUnit::ZERO {
        scan.hang_start = scan.end;
    }
}

#[cfg(test)]
mod tests;

//! UAX #9 paragraphs and CSS plaintext line direction. Byte offsets stay unchanged.
use super::{ItemKind, whitespace::Processed};
use crate::geometry::{Direction, WritingMode};
use crate::style::{InlineStyle, ParagraphStyle, TextOrientation, UnicodeBidi};
use std::{borrow::Cow, ops::Range};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

#[derive(Clone)]
pub(crate) struct BidiParagraph {
    pub(crate) text: Range<u32>,
    pub(crate) base_level: u8,
    // Neutral plaintext lines inherit the preceding line's direction; this
    // differs from UAX #9's default LTR paragraph level and block coordinates.
    pub(crate) inline_level: u8,
}

#[derive(Clone)]
pub(crate) struct BidiAnalysis {
    pub(crate) levels: Vec<u8>,
    pub(crate) paragraphs: Vec<BidiParagraph>,
}

/// CSS upright changes the used inline direction, without changing the
/// computed `direction` that children may inherit into horizontal flows.
pub(crate) fn used_root_direction(style: &ParagraphStyle, root: &InlineStyle) -> Direction {
    if style.writing_mode.is_typographic_vertical()
        && root.text_orientation == TextOrientation::Upright
    {
        Direction::Ltr
    } else {
        style.direction
    }
}

/// A same-byte-length view for UAX #9. The original Processed text and all
/// source mappings remain untouched; text in upright style is strong LTR.
pub(crate) fn upright_analysis_text(
    input: &Processed,
    styles: &[InlineStyle],
    mode: WritingMode,
    combined: &[super::combine::CombineSpan],
) -> Option<String> {
    if !mode.is_typographic_vertical()
        || (combined.is_empty()
            && !input.items.iter().any(|item| {
                matches!(item.kind, ItemKind::Text)
                    && styles[item.style as usize].text_orientation == TextOrientation::Upright
            }))
    {
        return None;
    }
    let mut bytes = input.text.as_bytes().to_vec();
    for item in &input.items {
        if !matches!(item.kind, ItemKind::Text)
            || styles[item.style as usize].text_orientation != TextOrientation::Upright
        {
            continue;
        }
        replace_with_ltr(&input.text, &mut bytes, &item.text);
    }
    // The composition is upright (strong LTR) in its containing paragraph.
    // Internal direction still belongs to the independent horizontal isolate.
    // Same-width scalars preserve external byte levels and source offsets.
    for span in combined {
        replace_with_ltr(&input.text, &mut bytes, &span.text);
    }
    Some(String::from_utf8(bytes).expect("same-width Unicode scalar replacement"))
}

fn replace_with_ltr(text: &str, bytes: &mut [u8], range: &Range<u32>) {
    let start = range.start as usize;
    let end = range.end as usize;
    for (offset, c) in text[start..end].char_indices() {
        let ltr: &[u8] = match c.len_utf8() {
            1 => b"A",
            2 => "À".as_bytes(),
            3 => "अ".as_bytes(),
            4 => "𐐀".as_bytes(),
            _ => unreachable!("UTF-8 scalar length"),
        };
        bytes[start + offset..start + offset + ltr.len()].copy_from_slice(ltr);
    }
}

/// This range includes kana, BMP unified ideographs and Hangul. It has
/// no RTL, bidi formatting, boundary neutral or whitespace characters.
/// U+3000 is ideographic space and must still go through the table.
pub(crate) fn skips_bidi_controls(c: char) -> bool {
    ('\u{3001}'..='\u{d7ff}').contains(&c)
}

/// The analysis budget and the resolver must classify the same text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BidiPlan {
    SingleLtr,
    SplitLtr,
    Resolve,
}

pub(crate) fn classify(c: char) -> BidiPlan {
    use BidiClass::*;
    use BidiPlan::*;
    if c.is_ascii() {
        return if matches!(c, '\n' | '\r' | '\u{1c}'..='\u{1e}') {
            SplitLtr
        } else {
            SingleLtr
        };
    }
    if skips_bidi_controls(c) {
        return SingleLtr;
    }
    match bidi_class(c) {
        R | AL | RLE | RLO | RLI | LRE | LRO | LRI | FSI | PDF | PDI => Resolve,
        B => SplitLtr,
        _ if c == '\u{2028}' => SplitLtr,
        _ => SingleLtr,
    }
}

/// `Some(is_L)` for ASCII, `None` when the table must decide.
fn strong_ltr_ascii(c: char) -> Option<bool> {
    c.is_ascii().then(|| c.is_ascii_alphabetic())
}

pub(crate) fn plan(
    text: &str,
    style: &ParagraphStyle,
    styles: &[InlineStyle],
    direction: Direction,
) -> BidiPlan {
    if style.unicode_bidi_plaintext
        || direction == Direction::Rtl
        || styles
            .iter()
            .any(|s| s.direction != Direction::Ltr || s.unicode_bidi != UnicodeBidi::Normal)
    {
        return BidiPlan::Resolve;
    }
    let mut plan = BidiPlan::SingleLtr;
    for c in text.chars() {
        match classify(c) {
            BidiPlan::Resolve => return BidiPlan::Resolve,
            BidiPlan::SplitLtr => plan = BidiPlan::SplitLtr,
            BidiPlan::SingleLtr => {}
        }
    }
    plan
}

fn first_strong(text: &str) -> Option<u8> {
    use BidiClass::*;
    let mut depth = 0usize;
    for c in text.chars() {
        if let Some(is_l) = strong_ltr_ascii(c) {
            if is_l && depth == 0 {
                return Some(0);
            }
            continue;
        }
        match bidi_class(c) {
            LRI | RLI | FSI => depth += 1,
            PDI => depth = depth.saturating_sub(1),
            L if depth == 0 => return Some(0),
            R | AL if depth == 0 => return Some(1),
            _ => {}
        }
    }
    None
}

pub(crate) fn analyze_bidi(
    text: &str,
    style: &ParagraphStyle,
    plan: BidiPlan,
    direction: Direction,
) -> BidiAnalysis {
    let coordinate_level = u8::from(direction == Direction::Rtl);
    if plan != BidiPlan::Resolve {
        let mut paragraphs = Vec::new();
        let mut start = 0;
        if plan == BidiPlan::SplitLtr {
            for (pos, c) in text.char_indices() {
                if classify(c) == BidiPlan::SplitLtr {
                    let end = (pos + c.len_utf8()) as u32;
                    paragraphs.push(BidiParagraph {
                        text: start..end,
                        base_level: 0,
                        inline_level: 0,
                    });
                    start = end;
                }
            }
        }
        if start < text.len() as u32 {
            paragraphs.push(BidiParagraph {
                text: start..text.len() as u32,
                base_level: 0,
                inline_level: 0,
            });
        }
        return BidiAnalysis {
            levels: vec![0; text.len()],
            paragraphs,
        };
    }
    // CSS preserved line separators start a new plaintext directional scope.
    // When replacement is needed, both scalars are three bytes, so byte offsets stay stable.
    let normalized = normalized_bidi_text(text);
    let normalized_text = normalized.as_ref();
    let default_level = if style.unicode_bidi_plaintext {
        None
    } else {
        Some(Level::new(coordinate_level).unwrap())
    };
    let info = BidiInfo::new(normalized_text, default_level);
    let mut inline_level = coordinate_level;
    let paragraphs = info
        .paragraphs
        .iter()
        .map(|p| {
            if style.unicode_bidi_plaintext
                && let Some(strong) = first_strong(&normalized_text[p.range.clone()])
            {
                inline_level = strong;
            }
            BidiParagraph {
                text: p.range.start as u32..p.range.end as u32,
                base_level: p.level.number(),
                inline_level,
            }
        })
        .collect();
    BidiAnalysis {
        levels: info.levels.iter().map(|l| l.number()).collect(),
        paragraphs,
    }
}

fn normalized_bidi_text(text: &str) -> Cow<'_, str> {
    if text.contains('\u{2028}') {
        Cow::Owned(text.replace('\u{2028}', "\u{2029}"))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests;

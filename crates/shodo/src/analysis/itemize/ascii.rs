//! Direct run construction for short horizontal ASCII labels.

use super::{Item, Scalar, ShapeContext, ShapeItem, after_context, font_selector};
use crate::analysis::bidi::BidiAnalysis;
use crate::font::{FontCluster, FontCollection, FontQuery};
use crate::limits::{LimitExceeded, ledger::LimitsLedger};

// Bound the first run's speculative reservation when fonts alternate.
pub(super) fn eligible(text: &str) -> bool {
    (1..=256).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
}

// Every byte is a full grapheme. The only strong script is Latin, which
// is also the resolver's default for a segment of just spaces and digits.
pub(super) fn runs(
    text: &str,
    (index, item): (usize, &Item),
    query: &FontQuery,
    bidi: &BidiAnalysis,
    fonts: &FontCollection,
    ledger: &mut LimitsLedger,
) -> Result<Vec<ShapeItem>, LimitExceeded> {
    let script = *b"Latn";
    let mut select = font_selector(fonts, query);
    let mut runs: Vec<ShapeItem> = Vec::with_capacity(1);
    for (i, byte) in text.bytes().enumerate() {
        let mut cluster = FontCluster::new(&text[i..i + 1]);
        let font = select(script, &mut cluster);
        let level = bidi.levels[i];
        let offset = i as u32;
        let end = offset + 1;
        let scalar = Scalar {
            c: char::from(byte),
            offset,
            end,
            item: index as u32,
            grapheme_start: true,
        };
        if let Some(prev) = runs.last_mut()
            && prev.level == level
            && prev.font == font
        {
            prev.scalars.push(scalar);
            prev.end = end;
            continue;
        }
        ledger.shape_item(index)?;
        if let Some(prev) = runs.last_mut() {
            prev.after = ShapeContext::from_chars(text[i..].chars());
        }
        let mut scalars = Vec::with_capacity(if i == 0 { text.len() } else { 1 });
        scalars.push(scalar);
        runs.push(ShapeItem {
            segment: 0,
            scalars,
            end,
            style: item.style,
            level,
            script,
            font,
            orientation: crate::shape::orientation::RunOrientation::Horizontal,
            combine: None,
            width_feature: None,
            before: ShapeContext::from_chars(text[i.saturating_sub(5)..i].chars()),
            after: ShapeContext::default(),
        });
    }
    runs.last_mut().unwrap().after = after_context(&[]);
    Ok(runs)
}

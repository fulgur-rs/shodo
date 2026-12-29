//! Itemization of one horizontal text item with complete paragraph graphemes.
use super::{Item, Scalar, ShapeContext, ShapeItem, after_context, font_selector};
use crate::analysis::{bidi::BidiAnalysis, scripts};
use crate::font::{FontCluster, FontCollection, FontQuery};
use crate::limits::{LimitExceeded, ledger::LimitsLedger};
use crate::shape::orientation::RunOrientation;

pub(super) fn runs(
    text: &str,
    cuts: &[u32],
    (index, item): (usize, &Item),
    query: &FontQuery,
    bidi: &BidiAnalysis,
    fonts: &FontCollection,
    ledger: &mut LimitsLedger,
) -> Result<Vec<ShapeItem>, LimitExceeded> {
    let mut scalars = Vec::with_capacity(text.chars().count());
    scalars.extend(text.char_indices().map(|(offset, c)| Scalar {
        c,
        offset: offset as u32,
        end: (offset + c.len_utf8()) as u32,
        item: index as u32,
        grapheme_start: false,
    }));
    let scripts = scripts::resolve(&scalars);
    let mut select = font_selector(fonts, query);
    let mut runs: Vec<ShapeItem> = Vec::with_capacity(1);
    let mut cursor = 0;
    let mut run_start = 0;
    for cut in cuts.windows(2) {
        let start = cut[0] as usize;
        let end = cut[1];
        let first = cursor;
        scalars[first].grapheme_start = true;
        cursor += 1;
        while cursor < scalars.len() && scalars[cursor].offset < end {
            cursor += 1;
        }
        let locale: icu_locale_core::subtags::Script = scripts[first].into();
        let script = locale.as_str().as_bytes().try_into().expect("script tag");
        let mut cluster = FontCluster::new(&text[start..end as usize]);
        let font = select(script, &mut cluster);
        let level = bidi.levels[start];
        if let Some(prev) = runs.last_mut()
            && prev.level == level
            && prev.script == script
            && prev.font == font
        {
            prev.end = end;
            continue;
        }
        ledger.shape_item(index)?;
        if let Some(prev) = runs.last_mut() {
            prev.scalars = scalars[run_start..first].to_vec();
            prev.after = after_context(&scalars[first..]);
        }
        run_start = first;
        runs.push(ShapeItem {
            segment: 0,
            scalars: Vec::new(),
            end,
            style: item.style,
            level,
            script,
            font,
            orientation: RunOrientation::Horizontal,
            combine: None,
            width_feature: None,
            before: ShapeContext::from_chars(
                scalars[first.saturating_sub(5)..first].iter().map(|s| s.c),
            ),
            after: ShapeContext::default(),
        });
    }
    // A single run can take the resolver input without copying any scalars.
    let last = runs.last_mut().expect("nonempty paragraph");
    last.scalars = if run_start == 0 {
        scalars
    } else {
        scalars[run_start..].to_vec()
    };
    last.after = after_context(&[]);
    Ok(runs)
}

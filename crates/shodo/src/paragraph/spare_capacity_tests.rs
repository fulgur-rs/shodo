//! A built paragraph keeps no room beyond the lengths of its vectors.

use crate::limits::Limits;
use crate::node::{NodeId, TextSource};
use crate::style::{FontFamily, ParagraphStyle};
use crate::{LayoutContext, ParagraphBuilder};

#[test]
fn trim_releases_large_overestimates_after_coalescing() {
    let mut values = Vec::with_capacity(16384);
    values.resize(2048, 1u8);
    super::trim(&mut values);
    assert_eq!(values.capacity(), values.len());
}

fn latin_paragraph(text: &str) -> crate::Paragraph {
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register(crate::test_support::fonts::LATIN.to_vec())
        .unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named("Noto Sans".into())];
    let mut builder = ParagraphBuilder::new(&style, &limits);
    builder.push_text(
        TextSource::Dom {
            node: NodeId(1),
            offset: 0,
        },
        text,
    );
    builder.build(&mut LayoutContext::new(), &fonts).unwrap()
}

#[test]
fn text_items_do_not_reserve_extra_units_beyond_the_trim_threshold() {
    let paragraph = latin_paragraph("012345678901234567890123456789");
    let units = &paragraph.data.units;
    assert_eq!(units.len(), 30);
    assert!(std::mem::size_of_val(units.as_slice()) > super::TRIM_BYTES);
    assert_eq!(units.capacity(), units.len());
}

#[test]
fn a_short_paragraph_keeps_no_spare_room() {
    let paragraph = latin_paragraph("Item 1");
    let data = &paragraph.data;

    // One style, one item and one run each sat in room grown for four.
    assert_eq!(data.styles.len(), 1);
    assert_eq!(data.styles.capacity(), data.styles.len());
    assert_eq!(data.items.capacity(), data.items.len());
    assert_eq!(data.shape_items.capacity(), data.shape_items.len());
    assert_eq!(data.runs.capacity(), data.runs.len());
    assert_eq!(data.units.capacity(), data.units.len());
    assert_eq!(data.text.capacity(), data.text.len());
    assert_eq!(data.glyphs.id.capacity(), data.glyphs.id.len());
    assert_eq!(
        data.breaks.opportunities.capacity(),
        data.breaks.opportunities.len()
    );
}

#[test]
fn combining_sequences_keep_their_entire_glyph_and_text_ranges() {
    use crate::analysis::units::UnitKind;
    let sequence = "x\u{301}\u{308}";
    let paragraph = latin_paragraph(&sequence.repeat(30));
    let data = &paragraph.data;
    assert_eq!(data.units.len(), 30);
    let mut next = 0;
    for unit in &data.units {
        let UnitKind::Cluster { glyphs, .. } = &unit.kind else {
            panic!("expected a text cluster");
        };
        assert_eq!(glyphs.start, next);
        assert!(glyphs.len() > 1);
        assert_eq!(
            &data.text[unit.text.start as usize..unit.text.end as usize],
            sequence
        );
        next = glyphs.end;
    }
    assert_eq!(next as usize, data.glyphs.len());
}

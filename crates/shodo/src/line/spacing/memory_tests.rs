use super::*;

#[test]
fn ordinary_text_keeps_spacing_below_64_bytes_per_unit() {
    let limits = crate::limits::Limits::default();
    let style = crate::style::ParagraphStyle::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    builder.push_text(
        crate::node::TextSource::Generated {
            node: crate::node::NodeId(1),
        },
        &"abcd".repeat(1024),
    );
    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    assert_eq!(paragraph.data.units.len(), 4096);
    let bytes = paragraph.data.unit_spacing.capacity() * std::mem::size_of::<UnitSpacing>()
        + paragraph.data.spacing_summaries.retained_bytes();
    assert!(
        bytes <= 64 * paragraph.data.units.len(),
        "ordinary spacing retains {bytes} bytes for 4096 units"
    );
}

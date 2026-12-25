#[test]
fn many_styles_are_not_rescanned_for_every_line() {
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{InlineStyle, ParagraphStyle, TextAutospace, WordBreak};
    let limits = crate::limits::Limits::default();
    let mut root = ParagraphStyle::default();
    root.root.text_autospace = TextAutospace::NoAutospace;
    root.root.word_break = WordBreak::BreakAll;
    let mut b = crate::ParagraphBuilder::new(&root, &limits);
    for i in 0..1000 {
        let style = InlineStyle {
            font_size: 10.0 + i as f32,
            ..root.root.clone()
        };
        b.open_inline(NodeId(i * 2 + 1), &style, InlineEdges::default())
            .push_text(
                TextSource::Generated {
                    node: NodeId(i * 2 + 2),
                },
                "a",
            )
            .close_inline();
    }
    let p = b
        .build(
            &mut crate::LayoutContext::new(),
            &crate::font::FontCollection::new(&limits),
        )
        .unwrap();
    let lines = p.break_all(
        &mut crate::LayoutContext::new(),
        &Default::default(),
        1.0,
        &crate::AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), 1000);
    let visits = p
        .data
        .spacing_setup_visits
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        visits <= 10_000,
        "{visits} whole-paragraph spacing setup visits"
    );
}

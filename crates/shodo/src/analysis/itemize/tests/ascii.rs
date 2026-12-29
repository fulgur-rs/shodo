use super::*;
use crate::font::FontFaceDescriptor;
use crate::style::FontFamily;

#[test]
fn short_ascii_uses_one_scalar_per_byte_without_staging_copies() {
    for text in ["Paragraph 00000000", &"0".repeat(256)] {
        super::super::SCALAR_CLONES.with(|count| count.set(0));
        let p = paragraph(WritingMode::HorizontalTb, text);
        let runs = &p.data.shape_items;
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run.script, *b"Latn");
        assert_eq!(run.end as usize, text.len());
        assert_eq!(run.scalars.len(), text.len());
        for (i, scalar) in run.scalars.iter().enumerate() {
            assert_eq!(scalar.offset as usize, i);
            assert_eq!(scalar.end as usize, i + 1);
            assert!(scalar.grapheme_start);
            assert_eq!(scalar.c, char::from(text.as_bytes()[i]));
        }
        super::super::SCALAR_CLONES.with(|count| assert_eq!(count.get(), 0));
    }
}

#[test]
fn ascii_font_boundaries_keep_context_and_charge_the_item_limit() {
    let fonts = crate::test_support::fonts::collection(&Limits::default());
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Letters".into(),
                unicode_ranges: vec![(97, 122)],
                ..Default::default()
            },
        )
        .unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named("Letters".into())];
    let build = |limits: &Limits| {
        let mut builder = ParagraphBuilder::new(&style, limits);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcdef123456gh");
        builder.build(&mut LayoutContext::new(), &fonts)
    };
    let p = build(&Limits::default()).unwrap();
    let runs = &p.data.shape_items;
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[0].after.as_str(), "12345");
    assert_eq!(runs[1].before.as_str(), "bcdef");
    assert_eq!(runs[1].after.as_str(), "gh");
    assert_eq!(runs[2].before.as_str(), "23456");
    assert_eq!(runs[2].after.as_str(), "");
    let limits = Limits {
        max_items: Some(2),
        ..Limits::default()
    };
    let error = build(&limits).expect_err("third run exceeds the item limit");
    assert_eq!(error.kind, crate::limits::LimitKind::Items);
    assert_eq!(error.actual, 3);
}

#[test]
fn ascii_keeps_level_changes_within_a_single_style() {
    let mut style = ParagraphStyle {
        direction: crate::geometry::Direction::Rtl,
        ..Default::default()
    };
    style.root.direction = style.direction;
    let p = build(&style, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "123 abc");
    });
    let runs = &p.data.shape_items;
    let levels: Vec<_> = runs.iter().map(|r| (r.end, r.level)).collect();
    assert_eq!(levels, [(3, 2), (4, 1), (7, 2)]);
}

#[test]
fn long_and_non_ascii_text_reuse_complete_graphemes() {
    for (text, count) in [(&"a".repeat(257)[..], 257), ("日本語", 3), ("a\u{301}", 1)] {
        assert!(!super::super::ascii::eligible(text));
        reset_paragraph_grapheme_comparisons();
        let p = paragraph(WritingMode::HorizontalTb, text);
        let scalars = p.data.shape_items.iter().flat_map(|run| &run.scalars);
        assert_eq!(scalars.clone().filter(|s| s.grapheme_start).count(), count);
        assert_eq!(
            scalars
                .map(|s| (s.offset as usize, s.c))
                .collect::<Vec<_>>(),
            text.char_indices().collect::<Vec<_>>()
        );
        assert_eq!(paragraph_grapheme_comparisons(), 0);
    }
}

#[test]
fn vertical_text_and_authored_controls_keep_general_itemization() {
    for (mode, text) in [
        (WritingMode::HorizontalTb, "a\u{2067}אב\u{2069}b"),
        (WritingMode::VerticalRl, "abc"),
    ] {
        reset_paragraph_grapheme_comparisons();
        let _ = paragraph(mode, text);
        assert!(paragraph_grapheme_comparisons() > 0);
    }
}

#[test]
fn nested_inlines_keep_the_text_item_and_reuse_paragraph_graphemes() {
    let style = ParagraphStyle::default();
    let mut inner = style.root.clone();
    inner.font_size = 24.0;
    for text in ["Q4", "売上高", "a\u{301}", "ABC日本語"] {
        reset_paragraph_grapheme_comparisons();
        let p = build(&style, |builder| {
            builder.open_inline(NodeId(1), &style.root, InlineEdges::default());
            builder.open_inline(NodeId(2), &inner, InlineEdges::default());
            builder.push_text(TextSource::Generated { node: NodeId(3) }, text);
            builder.close_inline();
            builder.close_inline();
        });
        let runs = &p.data.shape_items;
        assert!(runs.iter().all(|run| run.style == p.data.items[2].style));
        let scalars = runs.iter().flat_map(|run| &run.scalars);
        assert!(scalars.clone().all(|s| s.item == 2));
        assert_eq!(scalars.map(|s| s.c).collect::<String>(), text);
        assert_eq!(paragraph_grapheme_comparisons(), 0, "{text}");
    }
}

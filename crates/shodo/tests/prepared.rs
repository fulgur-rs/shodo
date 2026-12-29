use shodo::{
    LayoutContext, ParagraphBuilder, PreparedStyle,
    font::{FontCollection, FontOptions},
    limits::Limits,
    node::{NodeId, TextSource},
    style::ParagraphStyle,
};

#[test]
fn compact_builder_returns_a_paragraph_and_preserves_input_policies() {
    let limits = Limits::default();
    let fonts = FontCollection::with_options(
        &limits,
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    let mut cx = LayoutContext::new();
    let source = TextSource::Dom {
        node: NodeId(42),
        offset: 19,
    };
    for enabled in [false, true] {
        let mut builder = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        builder
            .with_offset_mapping(enabled)
            .push_text(source, "123");
        let reference = builder.clone().build(&mut cx, &fonts).unwrap();
        let p: shodo::Paragraph = builder.build_compact(&mut cx, &fonts).unwrap();
        assert_eq!(p.text(), "123");
        assert_eq!(p.warnings(), reference.warnings());
        assert_eq!(p.offset_mapping().is_some(), enabled);
        assert_eq!(p.offset_mapping(), reference.offset_mapping());
        let lines = p.break_all(&mut cx, &Default::default(), 200., &Default::default());
        assert_eq!(lines.len(), 1);
        let owners: Vec<_> = lines[0].owners().collect();
        if enabled {
            assert_eq!(owners, [(NodeId(42), 19..22)]);
        } else {
            assert!(owners.is_empty());
        }
    }
    let limits = Limits {
        max_text_bytes: Some(2),
        ..limits
    };
    let mut builder = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
    builder.push_text(source, "123");
    let expected = builder.error().unwrap();
    assert_eq!(
        builder.build_compact(&mut cx, &fonts).unwrap_err(),
        expected
    );
}

#[test]
fn prepared_text_replays_limits_and_warnings_after_failures() {
    let mut cx = LayoutContext::new();
    let fonts = FontCollection::with_options(
        &Limits::default(),
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    let source = TextSource::Dom {
        node: NodeId(2),
        offset: 19,
    };
    for first in [false, true] {
        let mut style = ParagraphStyle::default();
        style.root.font_size = f32::NAN;
        if first {
            style.first_line = Some(Default::default());
        }
        for limits in [
            Limits::default(),
            Limits {
                max_text_bytes: Some(4),
                ..Default::default()
            },
            Limits {
                max_items: Some(0),
                ..Default::default()
            },
            Limits {
                max_warnings: Some(0),
                ..Default::default()
            },
            Limits {
                max_styles: Some(1),
                ..Default::default()
            },
            Limits {
                max_analysis_bytes: Some(16),
                ..Default::default()
            },
            Limits {
                max_shaped_glyphs: Some(1),
                ..Default::default()
            },
            Limits {
                max_style_bytes: Some(0),
                ..Default::default()
            },
        ] {
            let prepared = PreparedStyle::new(&style, &limits);
            assert_eq!(
                prepared.as_ref().err().copied(),
                ParagraphBuilder::new(&style, &limits).error()
            );
            let Ok(prepared) = prepared else { continue };
            for text in ["too long", "", "a", "a\tb", "日", "a\nב", "x"] {
                let mut b = ParagraphBuilder::new(&style, &limits);
                b.push_text(source, text);
                let expected = b.build(&mut cx, &fonts);
                let actual = prepared.build(source, text, &mut cx, &fonts);
                assert_eq!(actual.as_ref().err(), expected.as_ref().err());
                if let (Ok(a), Ok(b)) = (actual, expected) {
                    assert_eq!(a.text(), b.text());
                    assert_eq!(a.warnings(), b.warnings());
                    let size = |p: &shodo::Paragraph, cx: &mut LayoutContext| {
                        p.intrinsic_sizes(cx, &Default::default(), &Default::default())
                    };
                    assert_eq!(size(&a, &mut cx), size(&b, &mut cx));
                }
            }
        }
    }
}

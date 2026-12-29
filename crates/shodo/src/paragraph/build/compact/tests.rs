use super::*;
use crate::{
    font::FontFaceDescriptor,
    style::{FontFamily, LineOptions},
    test_support::fonts,
};

fn fonts_with(bytes: &[u8]) -> (ParagraphStyle, FontCollection) {
    let fonts = fonts::collection(&Limits::default());
    fonts
        .register_face(
            bytes.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Selected".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named("Selected".into())];
    (style, fonts)
}

fn dom() -> TextSource {
    TextSource::Dom {
        node: NodeId(31),
        offset: 53,
    }
}

fn pair(
    style: &ParagraphStyle,
    fonts: &FontCollection,
    source: TextSource,
    text: &str,
) -> (Paragraph, Paragraph) {
    let limits = Limits::default();
    let mut cx = LayoutContext::new();
    let prepared = PreparedStyle::new(style, &limits).unwrap();
    let calls = crate::shape::HARFRUST_SHAPE_CALLS.get();
    let p = prepared.build(source, text, &mut cx, fonts).unwrap();
    assert!(p.data.compact().is_some(), "{text:?}");
    assert_eq!(
        crate::shape::HARFRUST_SHAPE_CALLS.get() - calls,
        p.data.compact().unwrap().runs.len()
    );
    let mut builder = ParagraphBuilder::new(style, &limits);
    builder.push_text(source, text);
    let reference = builder.build(&mut cx, fonts).unwrap();
    assert!(matches!(reference.data, ParagraphRepr::Full(_)));
    (p, reference)
}

fn check(p: &Paragraph, reference: &Paragraph) {
    let data = p.data.compact().unwrap();
    assert_eq!(p.text(), reference.text());
    assert_eq!(p.warnings(), reference.warnings());
    assert_eq!(p.font_generations(), reference.font_generations());
    assert_eq!(p.font_is_stale(), reference.font_is_stale());
    assert_eq!(
        format!("{:?}", p.offset_mapping()),
        format!("{:?}", reference.offset_mapping())
    );
    assert!(data.full.get().is_none());
    let mut left = LayoutContext::new();
    let mut right = LayoutContext::new();
    let options = LineOptions::default();
    let sizes = |p: &Paragraph, cx: &mut LayoutContext| {
        let sizes = p.intrinsic_sizes(cx, &options, &AtomicIntrinsics::EMPTY);
        (
            sizes.min_content.to_bits(),
            sizes.max_content.to_bits(),
            cx.edge_reshape_spent,
            cx.take_warnings(),
        )
    };
    let calls = || crate::shape::HARFRUST_SHAPE_CALLS.get();
    let before = calls();
    let result = sizes(p, &mut left);
    if !data.any_unsafe {
        assert_eq!(calls(), before);
    }
    assert_eq!(result, sizes(reference, &mut right), "{:?}", p.text());
    assert!(data.full.get().is_none());
    let before = calls();
    let expanded = data.full();
    assert_eq!(calls(), before, "promotion reshaped {:?}", p.text());
    assert_eq!(expanded.id, p.id());
    assert_eq!(expanded.generations, reference.data.generations);
    let bits = |(a, b): (f32, f32)| (a.to_bits(), b.to_bits());
    assert_eq!(
        bits(expanded.root_font_extents),
        bits(reference.data.root_font_extents)
    );
    assert_eq!(
        bits(expanded.root_line_extents),
        bits(reference.data.root_line_extents)
    );
    assert_eq!(expanded.needs_spacing, reference.data.needs_spacing);
    assert_eq!(expanded.breaks.graphemes, reference.data.breaks.graphemes);
    let cuts = |p: &ParagraphData| {
        p.breaks
            .opportunities
            .iter()
            .map(|o| (o.offset, o.class, o.min_content))
            .collect::<Vec<_>>()
    };
    assert_eq!(cuts(expanded), cuts(&reference.data));
    macro_rules! same {
        ($($field:ident),+) => {$(
            assert_eq!(format!("{:?}",expanded.$field),format!("{:?}",reference.data.$field),
            "{}: {:?}",stringify!($field),p.text());
        )+}
    }
    same!(runs, units, shape_items, style_metrics, mapping);
    let spans = |p: &ParagraphData| {
        p.source_spans
            .iter()
            .map(|s| (s.old.clone(), s.new.clone(), s.kind))
            .collect::<Vec<_>>()
    };
    assert_eq!(spans(expanded), spans(&reference.data));
    let (a, b) = (&expanded.glyphs, &reference.data.glyphs);
    assert_eq!(a.id, b.id);
    assert_eq!(a.pen, b.pen);
    assert_eq!(a.advance, b.advance);
    assert_eq!(a.flags, b.flags);
    assert_eq!(a.cluster, b.cluster);
    assert_eq!(a.offsets, b.offsets);
}

#[test]
fn direct_and_expanded_match_the_builder() {
    assert_eq!(size_of::<Glyph>(), 16);
    assert_eq!(size_of::<Cluster>(), 8);
    for (bytes, texts) in [
        (
            fonts::LATIN,
            &[
                "123.45",
                "Item name 00000",
                "x\u{301} mark",
                "AVATAR",
                "42,123.4",
            ][..],
        ),
        (
            fonts::CJK,
            &[
                "日本語",
                "ステープラー",
                "ノート A4",
                "マーカー 5本セット",
                "日本A語1日",
            ][..],
        ),
    ] {
        let (style, fonts) = fonts_with(bytes);
        for source in [dom(), TextSource::Generated { node: NodeId(1) }] {
            for &text in texts {
                let (p, reference) = pair(&style, &fonts, source, text);
                check(&p, &reference);
            }
        }
    }
}

#[test]
fn adding_a_preferred_face_cannot_change_an_existing_paragraph() {
    let (mut style, fonts) = fonts_with(fonts::LATIN);
    style
        .root
        .font_families
        .insert(0, FontFamily::Named("Preferred".into()));
    let (p, reference) = pair(&style, &fonts, dom(), "Item name 00000");
    let (wrapped, original) = pair(&style, &fonts, dom(), "A. V A. T");
    let id = p.data.compact().unwrap().face.id;
    let new = fonts
        .register_face(
            fonts::CJK.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Preferred".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_ne!(new, id);
    assert!(p.font_is_stale());
    assert!(wrapped.try_rebind_nodes(Some).is_none());
    layout::check_lines(&wrapped, &original, &[0., 10., 37., 300.]);
    let (fresh, _) = pair(&style, &fonts, dom(), p.text());
    assert_eq!(fresh.data.compact().unwrap().face.id, new);
    check(&p, &reference);
    assert_eq!(p.data.runs[0].font, id);
    assert!(Arc::ptr_eq(
        p.data.compact().unwrap().full(),
        &p.clone().data
    ));
}

fn oracle(
    style: &ParagraphStyle,
    fonts: &FontCollection,
    text: &str,
    limits: &Limits,
) -> Option<Paragraph> {
    let Ok(mut prepared) = PreparedStyle::new(style, limits) else {
        // The common style constructor runs before the compact path.
        return None;
    };
    let mut cx = LayoutContext::new();
    let actual = prepared.build(dom(), text, &mut cx, fonts);
    prepared.force_full();
    let expected = prepared.build(dom(), text, &mut cx, fonts);
    match (actual, expected) {
        (Err(a), Err(b)) => {
            assert_eq!(a, b);
            None
        }
        (Ok(a), Ok(b)) => {
            assert_eq!(a.warnings(), b.warnings());
            if a.data.compact().is_some() {
                check(&a, &b);
            } else {
                assert_eq!(a.text(), b.text());
                assert_eq!(a.data.glyphs.id, b.data.glyphs.id);
                assert_eq!(a.data.glyphs.advance, b.data.glyphs.advance);
                assert_eq!(a.data.glyphs.flags, b.data.glyphs.flags);
            }
            Some(a)
        }
        (a, b) => panic!("admission differs for {text:?} and {limits:?}: {a:?}, {b:?}"),
    }
}

#[test]
fn original_limits_and_warning_order_are_preserved() {
    let (style, fonts) = fonts_with(fonts::CJK);
    let text = "日本A語1日";
    let bytes = text.len() as u64;
    let mapping = crate::mapping::TRANSFORM_SPAN_BYTES + OffsetMapping::single_cost(dom());
    let bound = super::super::analysis_cost::single_bound(bytes);
    let tight = Limits {
        max_text_bytes: Some(bytes),
        max_mapping_bytes: Some(mapping),
        max_analysis_bytes: Some(bound),
        max_items: Some(bytes + 1),
        max_shaping_run_bytes: Some(bytes),
        max_reshape_window_bytes: Some(bytes),
        max_shaped_glyphs: Some(2 * crate::shape::expansion_ceiling(text.len())),
        max_styles: Some(1),
        max_warnings: Some(0),
        ..Limits::default()
    };
    assert!(
        oracle(&style, &fonts, text, &tight)
            .unwrap()
            .data
            .compact()
            .is_some()
    );
    for n in [
        0,
        1,
        2,
        5,
        bytes - 1,
        bytes,
        mapping - 1,
        mapping,
        256,
        512,
        1024,
        bound - 1,
        65535,
        65536,
    ] {
        macro_rules! sweep {
            ($($field:ident),+) => {$(oracle(&style,&fonts,text,&Limits{$field:Some(n),..tight.clone()});)+}
        }
        sweep!(
            max_text_bytes,
            max_mapping_bytes,
            max_analysis_bytes,
            max_items,
            max_styles,
            max_style_bytes,
            max_shaping_run_bytes,
            max_shaped_glyphs,
            max_reshape_window_bytes
        );
    }
    for n in [None, Some(0), Some(1)] {
        let mut s = style.clone();
        s.root.hyphens = Hyphens::Auto;
        s.root.font_size = f32::INFINITY;
        oracle(
            &s,
            &fonts,
            text,
            &Limits {
                max_warnings: n,
                ..Default::default()
            },
        );
        let mut s = style.clone();
        s.root.font_size = 1.0e7;
        oracle(
            &s,
            &fonts,
            &"日".repeat(80),
            &Limits {
                max_warnings: n,
                ..Default::default()
            },
        );
    }
}

#[test]
fn unsupported_inputs_keep_the_original_path() {
    let (style, fonts) = fonts_with(fonts::LATIN);
    let limits = Limits::default();
    let full = |style: &ParagraphStyle, text: &str| {
        let p = oracle(style, &fonts, text, &limits).unwrap();
        assert!(matches!(p.data, ParagraphRepr::Full(_)), "{text:?}");
    };
    for t in [
        "",
        " ",
        " a",
        "a ",
        "a  b",
        "a\tb",
        "a\nb",
        "a\u{2066}b",
        "\u{ad}",
        "a\u{2028}b",
        "a\u{200d}b",
        "abcא",
        "ا",
        "a\u{a0}b",
        "ffi",
        "a。",
        &"X".repeat(MAX_BYTES + 1),
    ] {
        full(&style, t);
    }
    let mut s = style.clone();
    s.first_line = Some(style.root.clone());
    full(&s, "name");
    s = style.clone();
    s.writing_mode = WritingMode::VerticalRl;
    full(&s, "name");
    s = style.clone();
    s.root.letter_spacing = 1.0;
    full(&s, "name");
    fonts
        .register_face(
            fonts::CJK.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Fallback".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s = style.clone();
    s.root
        .font_families
        .push(FontFamily::Named("Fallback".into()));
    full(&s, "A日本");
    let (p, reference) = pair(&style, &fonts, dom(), &"x".repeat(MAX_BYTES));
    check(&p, &reference);
}

#[test]
fn independent_text_and_glyph_indexes() {
    let (style, fonts) = fonts_with(fonts::LATIN);
    let (p, reference) = pair(
        &style,
        &fonts,
        TextSource::Dom {
            node: NodeId(1),
            offset: u32::MAX - 1,
        },
        "x\u{301}1",
    );
    let data = p.data.compact().unwrap();
    assert_eq!(data.clusters.len(), 2);
    assert_eq!(data.glyphs.len(), 3);
    assert_eq!(data.clusters[1].first, 2);
    assert!(!data.offsets.is_empty());
    check(&p, &reference);
}

#[test]
fn safe_intrinsic_width_needs_no_heap_or_shaping() {
    let (style, fonts) = fonts_with(fonts::LATIN);
    let (p, reference) = pair(&style, &fonts, dom(), "123 456 789");
    let data = p.data.compact().unwrap();
    assert!(data.has_breaks && !data.any_unsafe);
    let mut cx = LayoutContext::new();
    let options = LineOptions::default();
    let calls = crate::shape::HARFRUST_SHAPE_CALLS.get();
    let (_, peak) = crate::test_support::alloc::measure_peak(|| {
        p.intrinsic_sizes(&mut cx, &options, &AtomicIntrinsics::EMPTY)
    });
    assert_eq!(peak, 0);
    assert_eq!(crate::shape::HARFRUST_SHAPE_CALLS.get(), calls);
    assert!(data.mapping.get().is_none());
    check(&p, &reference);
}

#[test]
fn spacing_scripts_and_breaks_match_across_short_runs() {
    use crate::style::{TextAutospace, TextWrapMode};
    let (mut style, fonts) = fonts_with(fonts::CJK);
    let mut n = 0;
    for (lang, spacing, wrap) in [
        ("ja", TextAutospace::Normal, TextWrapMode::Wrap),
        ("zh-Hans", TextAutospace::Auto, TextWrapMode::Wrap),
        ("en", TextAutospace::NoAutospace, TextWrapMode::NoWrap),
        (
            "ja",
            TextAutospace::Custom {
                ideograph_alpha: false,
                ideograph_numeric: true,
                punctuation: false,
            },
            TextWrapMode::Wrap,
        ),
    ] {
        style.root.lang = Some(lang.into());
        style.root.text_autospace = spacing;
        style.root.text_wrap_mode = wrap;
        for prefix in ["日本", "A", "45", "カー", "テープ", "水A", "テスト "] {
            for suffix in [
                "語1",
                "A",
                "1日",
                "-A",
                "ー",
                "ゃ",
                "テスト",
                "A A",
                "12,345",
                "A/1",
            ] {
                let text = format!("{prefix}{suffix}");
                let (p, reference) = pair(&style, &fonts, dom(), &text);
                n += usize::from(p.data.compact().unwrap().any_unsafe);
                check(&p, &reference);
            }
        }
    }
    assert!(n > 0);
}

mod layout;

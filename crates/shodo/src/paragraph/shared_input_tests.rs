//! Paragraphs built one after another with one context share the style and
//! limits they were given when those are the same.

use std::sync::Arc;

use crate::limits::Limits;
use crate::node::{NodeId, TextSource};
use crate::style::{FontFamily, ParagraphStyle};
use crate::{LayoutContext, Paragraph, ParagraphBuilder};

fn style() -> ParagraphStyle {
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named("Noto Sans".into())];
    style
}

fn build(cx: &mut LayoutContext, style: &ParagraphStyle, limits: &Limits, text: &str) -> Paragraph {
    let fonts = crate::test_support::fonts::collection(limits);
    fonts
        .register(crate::test_support::fonts::LATIN.to_vec())
        .unwrap();
    let mut builder = ParagraphBuilder::new(style, limits);
    builder.push_text(
        TextSource::Dom {
            node: NodeId(1),
            offset: 0,
        },
        text,
    );
    builder.build(cx, &fonts).unwrap()
}

#[test]
fn paragraphs_of_one_style_and_limits_share_them() {
    let (style, limits) = (style(), Limits::default());
    let mut cx = LayoutContext::new();
    let one = build(&mut cx, &style, &limits, "Item 1");
    let other = build(&mut cx, &style, &limits, "Item 2");
    assert!(Arc::ptr_eq(&one.data.style, &other.data.style));
    assert!(Arc::ptr_eq(&one.data.limits, &other.data.limits));
    assert_eq!(*one.data.style, style);
    assert_eq!(*one.data.limits, limits);
}

#[test]
fn shrink_releases_cached_paragraph_inputs() {
    for bytes in [0, 1024] {
        let mut cx = LayoutContext::new();
        let mut style = style();
        let limits = Limits::default();
        let first = build(&mut cx, &style, &limits, "Item 1");
        style.root.font_size += 1.0;
        let second = build(&mut cx, &style, &limits, "Item 2");
        let first_style = Arc::downgrade(&first.data.style);
        let second_style = Arc::downgrade(&second.data.style);
        let cached_limits = Arc::downgrade(&second.data.limits);
        drop((first, second));

        cx.shrink_to(bytes);
        assert!(first_style.upgrade().is_none());
        assert!(second_style.upgrade().is_none());
        assert!(cached_limits.upgrade().is_none());
    }
}

#[test]
fn a_paragraph_of_another_style_or_limits_keeps_its_own() {
    let (style, limits) = (style(), Limits::default());
    let mut cx = LayoutContext::new();
    let one = build(&mut cx, &style, &limits, "Item 1");

    let mut larger = style.clone();
    larger.root.font_size = 20.0;
    let other = build(&mut cx, &larger, &limits, "Item 2");
    assert!(!Arc::ptr_eq(&one.data.style, &other.data.style));
    assert_eq!(other.data.style.root.font_size, 20.0);
    assert!(Arc::ptr_eq(&one.data.limits, &other.data.limits));

    let tighter = Limits {
        max_items: Some(64),
        ..limits.clone()
    };
    let third = build(&mut cx, &larger, &tighter, "Item 3");
    assert!(Arc::ptr_eq(&other.data.style, &third.data.style));
    assert!(!Arc::ptr_eq(&other.data.limits, &third.data.limits));
    assert_eq!(third.data.limits.max_items, Some(64));
}

#[test]
fn styles_that_compare_equal_but_differ_in_a_zero_sign_are_not_shared() {
    let (style, limits) = (style(), Limits::default());
    let mut cx = LayoutContext::new();
    let mut negative = style.clone();
    negative.root.letter_spacing = -0.0;
    assert_eq!(style, negative);
    let one = build(&mut cx, &style, &limits, "Item 1");
    let other = build(&mut cx, &negative, &limits, "Item 2");
    assert!(!Arc::ptr_eq(&one.data.style, &other.data.style));
    assert!(other.data.style.root.letter_spacing.is_sign_negative());
    assert!(other.data.styles[0].letter_spacing.is_sign_negative());
    assert!(!Arc::ptr_eq(&one.data.styles, &other.data.styles));
}

#[test]
fn a_first_line_style_tells_two_paragraph_styles_apart() {
    let (style, limits) = (style(), Limits::default());
    let mut cx = LayoutContext::new();
    let mut with_first_line = style.clone();
    with_first_line.first_line = Some(crate::style::InlineStyle {
        font_size: 20.0,
        ..style.root.clone()
    });
    let one = build(&mut cx, &style, &limits, "Item 1");
    let other = build(&mut cx, &with_first_line, &limits, "Item 2");
    let third = build(&mut cx, &with_first_line, &limits, "Item 3");
    assert!(!Arc::ptr_eq(&one.data.style, &other.data.style));
    assert!(Arc::ptr_eq(&other.data.style, &third.data.style));
    let first = &other.data.first_line.as_ref().unwrap().data;
    let next = &third.data.first_line.as_ref().unwrap().data;
    assert!(Arc::ptr_eq(&first.styles, &next.styles));
    assert!(!Arc::ptr_eq(&first.styles, &other.data.styles));
    assert_eq!(first.styles[0].font_size, 20.0);
}

#[test]
fn root_tables_follow_the_two_style_slots_without_keeping_buffers_alive() {
    let limits = Limits::default();
    let mut cx = LayoutContext::new();
    let a = style();
    let mut b = a.clone();
    b.root.font_size += 1.0;
    let mut c = b.clone();
    c.root.font_size += 1.0;

    let first = build(&mut cx, &a, &limits, "Item 1");
    let second = build(&mut cx, &b, &limits, "Item 2");
    let again = build(&mut cx, &a, &limits, "Item 3");
    assert!(Arc::ptr_eq(&first.data.styles, &again.data.styles));
    assert!(!Arc::ptr_eq(&first.data.styles, &second.data.styles));
    let third = build(&mut cx, &c, &limits, "Item 4");
    let old = Arc::downgrade(&third.data.styles);
    drop(third);
    assert!(old.upgrade().is_none());
    let refreshed = build(&mut cx, &c, &limits, "Item 5");
    assert_eq!(refreshed.data.styles[0], c.root);
    let evicted = build(&mut cx, &b, &limits, "Item 6");
    assert!(!Arc::ptr_eq(&second.data.styles, &evicted.data.styles));
    cx.shrink_to(0);
    let new = build(&mut cx, &b, &limits, "Item 7");
    assert!(!Arc::ptr_eq(&new.data.styles, &evicted.data.styles));
}

#[test]
fn additional_inline_styles_do_not_alias_a_root_table() {
    let limits = Limits::default();
    let mut cx = LayoutContext::new();
    let root = style();
    let single = build(&mut cx, &root, &limits, "Item");
    let mut span = root.root.clone();
    span.font_size += 1.;
    let fonts = crate::test_support::fonts::collection(&limits);
    let mixed = crate::RichText::new(&root)
        .push("price", &span)
        .build(&mut cx, &fonts)
        .unwrap();
    assert!(Arc::ptr_eq(&single.data.style, &mixed.data.style));
    assert_eq!(mixed.data.styles.as_ref(), &[root.root.clone(), span]);
    let again = build(&mut cx, &root, &limits, "Other");
    assert!(Arc::ptr_eq(&single.data.styles, &again.data.styles));
}

#[test]
fn prepared_roots_share_storage_but_resolve_each_font_layer() {
    let limits = Limits::default();
    let shared = crate::test_support::fonts::collection(&limits);
    let doc = crate::font::FontCollection::for_document(&shared, &limits);
    let other = crate::test_support::fonts::collection(&limits);
    let mut cx = LayoutContext::new();
    let style = style();
    let prepared = crate::PreparedStyle::new(&style, &limits).unwrap();
    let source = TextSource::Generated { node: NodeId(7) };
    let old = prepared.build(source, "abc", &mut cx, &doc).unwrap();
    shared
        .register(crate::test_support::fonts::LATIN.to_vec())
        .unwrap();
    assert!(old.font_is_stale());
    for fonts in [&doc, &other, &shared] {
        let p = prepared.build(source, "abc", &mut cx, fonts).unwrap();
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.push_text(source, "abc");
        let reference = b.build(&mut cx, fonts).unwrap();
        assert!(!p.font_is_stale());
        assert!(Arc::ptr_eq(&old.data.styles, &p.data.styles));
        assert!(Arc::ptr_eq(&old.data.style, &p.data.style));
        assert_eq!(p.warnings(), reference.warnings());
        assert_eq!(p.data.glyphs.id, reference.data.glyphs.id);
        assert_eq!(p.data.glyphs.advance, reference.data.glyphs.advance);
    }
}

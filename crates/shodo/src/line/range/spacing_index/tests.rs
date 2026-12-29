use super::*;
use crate::line::spacing_summary::Edge;
use crate::node::{InlineEdges, NodeId, TextSource};
use crate::style::ParagraphStyle;

fn paragraph(text: &str, style: &ParagraphStyle) -> crate::Paragraph {
    let limits = crate::limits::Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut builder = crate::ParagraphBuilder::new(style, &limits);
    builder
        .open_inline(NodeId(1), &style.root, InlineEdges::default())
        .push_text(TextSource::Generated { node: NodeId(2) }, text)
        .close_inline();
    builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap()
}

#[test]
fn neutral_ranges_match_tree_with_markers_and_replacements() {
    check_ranges("a bcd", false);
}

#[test]
fn prefix_ranges_match_tree_at_every_boundary() {
    for text in ["水a", "水水abc水", "水a\n水abc水", "日本語123文字"] {
        check_ranges(text, true);
    }
}

fn check_ranges(text: &str, prefix: bool) {
    let p = paragraph(text, &ParagraphStyle::default());
    let data = &p.data;
    let n = data.units.len();
    let index = SpacingIndex::new(data);
    if prefix {
        assert!(
            matches!(&index, SpacingIndex::Prefix(_, costs) if costs.iter().any(|&v| v != 0)),
            "{text}: {index:?}"
        );
    } else {
        assert!(matches!(&index, SpacingIndex::Neutral(span, _) if *span == (1..n-1)));
    }
    assert!(data.units[1..n - 1].iter().all(|u| u.parent_box == Some(0)));
    compare_with_tree(data, &index);
}

fn compare_with_tree(data: &ParagraphData, index: &SpacingIndex) {
    let n = data.units.len();
    let tree = RangeIndex::new(
        (0..n).map(|i| (spacing_level(data, i), data.spacing_summaries.get(i))),
        Some(data),
    );
    let tracked = Summary::leaf(
        Edge {
            tracking: 64,
            ..Default::default()
        },
        None,
    );
    for start in 0..=n {
        for end in start..=n {
            let range = start..end;
            assert_eq!(
                index.summary(data, range.clone(), None),
                tree.query(range.clone(), Some(data))
            );
            for at in 0..n {
                for replacement in [tracked, Summary::barrier(), Summary::default()] {
                    let leaf = Some((at, replacement));
                    assert_eq!(
                        index.summary(data, range.clone(), leaf),
                        tree.query_replace(range.clone(), leaf, Some(data))
                    );
                }
            }
        }
    }
}

#[test]
fn bidi_and_barriers_keep_the_general_index() {
    for text in ["aאb", "a\u{200b}b"] {
        let p = paragraph(text, &ParagraphStyle::default());
        assert!(
            matches!(SpacingIndex::new(&p.data), SpacingIndex::General(_)),
            "{text}"
        );
    }
}

#[test]
fn tracked_ranges_match_tree_across_transparent_units() {
    for tracking in [-1.0, 0.25] {
        let mut style = ParagraphStyle::default();
        style.root.letter_spacing = tracking;
        for text in ["abcd", "a b c", "a\u{ad}b", "水a水", "office"] {
            let p = paragraph(text, &style);
            let index = SpacingIndex::new(&p.data);
            assert!(
                matches!(index, SpacingIndex::Sparse(_)),
                "{text}: {index:?}"
            );
            compare_with_tree(&p.data, &index);
        }
    }
}

#[test]
fn mixed_tracking_matches_tree_across_inline_markers() {
    let limits = crate::limits::Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let style = ParagraphStyle::default();
    let mut inner = style.root.clone();
    inner.letter_spacing = 0.25;
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    builder
        .push_text(TextSource::Generated { node: NodeId(1) }, "a")
        .open_inline(NodeId(2), &inner, InlineEdges::default())
        .push_text(TextSource::Generated { node: NodeId(3) }, "水b")
        .close_inline()
        .push_text(TextSource::Generated { node: NodeId(4) }, "c");
    let p = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    let index = SpacingIndex::new(&p.data);
    assert!(matches!(index, SpacingIndex::Sparse(_)));
    compare_with_tree(&p.data, &index);
}

#[test]
fn first_line_keeps_the_general_index() {
    let mut style = ParagraphStyle::default();
    style.first_line = Some(crate::style::InlineStyle {
        letter_spacing: 2.5,
        ..style.root.clone()
    });
    let p = paragraph("abcd", &style);
    assert!(matches!(
        SpacingIndex::new(&p.data),
        SpacingIndex::General(_)
    ));
}

#[test]
fn unbreakable_width_matches_full_intrinsic_and_line_scans() {
    use crate::{AtomicIntrinsics, AtomicSizes, LayoutContext, style::LineOptions};
    use std::sync::Arc;
    let limits = crate::limits::Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register(crate::test_support::fonts::LATIN.to_vec())
        .unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![crate::style::FontFamily::Named("Noto Sans".into())];
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    builder.with_offset_mapping(true);
    builder
        .open_inline(NodeId(1), &style.root, InlineEdges::default())
        .push_text(
            TextSource::Dom {
                node: NodeId(2),
                offset: 7,
            },
            "1,280",
        )
        .close_inline();
    let mut p = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
    let width = p
        .data
        .width_index
        .as_ref()
        .unwrap()
        .unbreakable()
        .unwrap()
        .to_f32();
    assert!(width > 0.0);
    let measure = |p: &crate::Paragraph, indent| {
        let mut cx = LayoutContext::new();
        let mut options = LineOptions::default();
        options.text_indent.length = indent;
        let sizes = p.intrinsic_sizes(&mut cx, &options, &AtomicIntrinsics::EMPTY);
        let mut results = Vec::new();
        for w in [width, width - 1.0 / 64.0, width * 2.0] {
            let lines = p.break_all(&mut cx, &options, w, &AtomicSizes::EMPTY);
            assert_eq!(lines.len(), 1);
            let line = &lines[0];
            let glyphs = line
                .fragments()
                .flat_map(|f| match f {
                    crate::Fragment::GlyphRun(run) => run.glyphs().collect::<Vec<_>>(),
                    _ => Vec::new(),
                })
                .collect::<Vec<_>>();
            results.push((
                line.text_range(),
                line.break_reason(),
                line.inline_size(),
                glyphs,
            ));
        }
        let counted =
            p.break_all_with_grapheme_limit(&mut cx, &options, width * 2.0, 2, &AtomicSizes::EMPTY);
        assert!(counted.len() > 1);
        (sizes, results, format!("{:?}", cx.take_warnings()))
    };
    let indents = [0.0, 5.0, -3.0];
    let fast = indents.map(|indent| measure(&p, indent));
    let data = Arc::get_mut(&mut p.data).unwrap();
    let index = Arc::get_mut(data.width_index.as_mut().unwrap()).unwrap();
    let SpacingIndex::Neutral(_, cached) = &mut index.spacing else {
        unreachable!()
    };
    *cached = None;
    assert_eq!(fast, indents.map(|indent| measure(&p, indent)));

    for text in ["a b", "a\u{ad}b", "水a", "a\tb", "a\nb"] {
        assert!(
            paragraph(text, &style)
                .data
                .width_index
                .as_ref()
                .unwrap()
                .unbreakable()
                .is_none(),
            "{text}"
        );
    }
}

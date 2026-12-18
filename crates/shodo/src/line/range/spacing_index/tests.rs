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
        assert!(matches!(&index, SpacingIndex::Neutral(span) if *span == (1..n-1)));
    }
    assert!(data.units[1..n - 1].iter().all(|u| u.parent_box == Some(0)));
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
fn bidi_barriers_and_tracking_keep_the_general_index() {
    for text in ["aאb", "a\u{200b}b"] {
        let p = paragraph(text, &ParagraphStyle::default());
        assert!(
            matches!(SpacingIndex::new(&p.data), SpacingIndex::General(_)),
            "{text}"
        );
    }
    let mut style = ParagraphStyle::default();
    style.root.letter_spacing = 1.0;
    let p = paragraph("abcd", &style);
    assert!(matches!(
        SpacingIndex::new(&p.data),
        SpacingIndex::General(_)
    ));
}

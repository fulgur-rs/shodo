use super::*;
use unicode_bidi::{BidiClass::*, bidi_class};

#[test]
fn class_shortcuts_match_the_unicode_table() {
    for c in '\0'..=char::MAX {
        let class = bidi_class(c);
        assert_eq!(
            transparent_char(c),
            matches!(
                class,
                LRI | RLI | FSI | PDI | LRE | RLE | LRO | RLO | PDF | BN
            ),
            "transparent {c:?}"
        );
        assert_eq!(
            trailing_char(c),
            matches!(
                class,
                WS | S | B | LRI | RLI | FSI | PDI | LRE | RLE | LRO | RLO | PDF | BN
            ),
            "trailing {c:?}"
        );
    }
}

#[test]
fn finalized_units_match_source_classification_in_both_style_sets() {
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{InlineStyle, ParagraphStyle};
    let limits = crate::limits::Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    for collapse in [
        WhiteSpaceCollapse::Collapse,
        WhiteSpaceCollapse::Preserve,
        WhiteSpaceCollapse::BreakSpaces,
    ] {
        let root = InlineStyle {
            white_space_collapse: collapse,
            ..Default::default()
        };
        let style = ParagraphStyle {
            first_line: Some(InlineStyle {
                font_size: 24.0,
                ..root.clone()
            }),
            root,
            ..Default::default()
        };
        let mut builder = crate::ParagraphBuilder::new(&style, &limits);
        builder.open_inline(NodeId(1), &style.root, InlineEdges::default());
        builder.push_text(
            TextSource::Generated { node: NodeId(2) },
            "fi a\t中\u{2003}\u{200b}b\u{ad}c ",
        );
        builder.close_inline();
        builder.push_forced_break(NodeId(3));
        let paragraph = builder
            .build(&mut crate::LayoutContext::new(), &fonts)
            .unwrap();
        let normal = &*paragraph.data;
        for data in [normal, &*normal.first_line.as_ref().unwrap().data] {
            for (i, unit) in data.units.iter().enumerate() {
                assert_eq!(
                    unit.trailing_space,
                    classify_trailing_space(data, i),
                    "{unit:?}"
                );
            }
        }
    }
}

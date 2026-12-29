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
        let mut edges = InlineEdges::default();
        edges.border.inline_end = 1.0;
        builder.open_inline(NodeId(1), &style.root, edges);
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
            for end in 0..=data.units.len() {
                assert_eq!(obstructed(data, end), scan_obstruction(data, end));
            }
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

#[test]
fn preserved_spaces_reuse_boundary_obstructions_at_any_depth() {
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{BoxDecorationBreak, InlineStyle, ParagraphStyle};
    use crate::{AtomicIntrinsics, AtomicSizes, LayoutContext, ParagraphBuilder};

    let limits = crate::limits::Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register(crate::test_support::fonts::LATIN.to_vec())
        .unwrap();
    for mode in [BoxDecorationBreak::Slice, BoxDecorationBreak::Clone] {
        for depth in [16, 64, 128] {
            let style = ParagraphStyle {
                root: InlineStyle {
                    white_space_collapse: WhiteSpaceCollapse::Preserve,
                    box_decoration_break: mode,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut builder = ParagraphBuilder::new(&style, &limits);
            for i in 0..depth {
                builder.open_inline(NodeId(i + 1), &style.root, InlineEdges::default());
            }
            let text = "a ".repeat(depth as usize) + "b";
            builder.push_text(TextSource::Generated { node: NodeId(256) }, &text);
            for _ in 0..depth {
                builder.close_inline();
            }
            let mut cx = LayoutContext::new();
            let p = builder.build(&mut cx, &fonts).unwrap();
            OBSTRUCTION_VISITS.with(|v| v.set(0));
            let lines = p.break_all(
                &mut cx,
                &Default::default(),
                1_000_000.0,
                &AtomicSizes::EMPTY,
            );
            assert_eq!(lines.len(), 1);
            let sizes = p.intrinsic_sizes(&mut cx, &Default::default(), &AtomicIntrinsics::EMPTY);
            assert_eq!(lines[0].inline_size(), sizes.max_content);
            let visits = OBSTRUCTION_VISITS.with(|v| v.get());
            assert_eq!(visits, 0, "{mode:?} at depth {depth} rescanned boundaries");
        }
    }
}

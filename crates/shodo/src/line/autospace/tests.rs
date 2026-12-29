use super::super::spacing_summary::{Cursor, Summary};
use super::*;
use crate::node::{InlineEdges, NodeId, TextSource};
use crate::style::{InlineStyle, ParagraphStyle};
use unicode_bidi::{BidiInfo, Level};

fn oracle(data: &ParagraphData, a: Edge, b: Edge) -> i64 {
    if a.class == b.class {
        return 0;
    }
    let path = |mut node: usize| {
        let mut result = vec![node];
        while node != 0 {
            node = data.boxes[node - 1].parent.map_or(0, |p| p as usize + 1);
            result.push(node);
        }
        result
    };
    let left = path(a.box_node as usize);
    let right = path(b.box_node as usize);
    let common = *left.iter().find(|p| right.contains(p)).unwrap();
    for (nodes, physical_right) in [(&left, true), (&right, false)] {
        for &node in nodes.iter().take_while(|n| **n != common) {
            let b = &data.boxes[node - 1];
            let rtl = data.styles[b.style as usize].direction == Direction::Rtl;
            let e = b.edges;
            let side = if physical_right != rtl {
                [
                    e.margin.inline_end,
                    e.border.inline_end,
                    e.padding.inline_end,
                ]
            } else {
                [
                    e.margin.inline_start,
                    e.border.inline_start,
                    e.padding.inline_start,
                ]
            };
            if side.iter().any(|v| *v != 0.0) {
                return 0;
            }
        }
    }
    let style = if common == 0 {
        0
    } else {
        data.boxes[common - 1].style as usize
    };
    if data.styles[style].text_autospace == TextAutospace::NoAutospace {
        0
    } else {
        LayoutUnit::from_f32_round(
            data.styles[style].font_size / 8.0,
            &mut Saturation::default(),
        )
        .raw() as i64
    }
}

#[test]
fn autospace_candidates_match_reorder_and_independent_ancestor_walk() {
    let limits = crate::limits::Limits::default();
    let root = InlineStyle {
        font_size: 20.0,
        ..Default::default()
    };
    let mut b = crate::ParagraphBuilder::new(
        &ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        },
        &limits,
    );
    let group = InlineStyle {
        font_size: 32.0,
        ..root.clone()
    };
    b.open_inline(NodeId(10), &group, InlineEdges::default());
    for i in 0..6 {
        if i == 3 {
            b.close_inline();
        }
        let child = InlineStyle {
            direction: if i % 2 == 0 {
                Direction::Ltr
            } else {
                Direction::Rtl
            },
            ..root.clone()
        };
        let mut edges = InlineEdges::default();
        if i == 1 {
            edges.padding.inline_start = 2.0;
        }
        if i == 4 {
            edges.padding.inline_end = 2.0;
        }
        b.open_inline(NodeId(i * 2 + 20), &child, edges)
            .push_text(
                TextSource::Generated {
                    node: NodeId(i * 2 + 21),
                },
                if i % 2 == 0 { "水" } else { "a" },
            )
            .close_inline();
    }
    let p = b
        .build(
            &mut crate::LayoutContext::new(),
            &crate::font::FontCollection::new(&limits),
        )
        .unwrap();
    let edges: Vec<_> = p
        .data
        .unit_spacing
        .iter()
        .enumerate()
        .filter_map(|(index, _)| p.data.spacing_summaries.get(index).first)
        .collect();
    assert_eq!(edges.len(), 6);
    for profile in 0..4096usize {
        let levels: Vec<_> = (0..6)
            .map(|i| Level::new(((profile >> (i * 2)) & 3) as u8).unwrap())
            .collect();
        let mut cursor = Cursor::default();
        for end in 1..=6 {
            cursor.push(
                levels[end - 1].number(),
                Summary::leaf(edges[end - 1], Some(&p.data)),
                Some(&p.data),
            );
            let order = BidiInfo::reorder_visual(&levels[..end]);
            let expected: i64 = order
                .windows(2)
                .map(|pair| oracle(&p.data, edges[pair[0]], edges[pair[1]]))
                .sum();
            assert_eq!(
                cursor.summary(Some(&p.data)).cost,
                expected,
                "profile {profile}, prefix {end}"
            );
        }
    }
}

#[test]
fn deep_inline_index_keeps_logarithmic_ancestor_queries() {
    let limits = crate::limits::Limits {
        max_nesting_depth: None,
        ..Default::default()
    };
    let style = ParagraphStyle::default();
    let mut b = crate::ParagraphBuilder::new(&style, &limits);
    for i in 0..4096 {
        b.open_inline(NodeId(i), &style.root, InlineEdges::default());
    }
    b.push_text(TextSource::Generated { node: NodeId(4096) }, "水a");
    for _ in 0..4096 {
        b.close_inline();
    }
    b.push_text(TextSource::Generated { node: NodeId(4097) }, "a");
    let p = b
        .build(
            &mut crate::LayoutContext::new(),
            &crate::font::FontCollection::new(&limits),
        )
        .unwrap();
    let tree = &p.data.spacing_tree;
    assert_eq!(tree.nodes.len(), 4097);
    assert!((1..=4096).all(|node| tree.has_content(node)));
    assert_eq!(tree.jumps.len(), 13);
    assert_eq!(tree.jumps.iter().map(Vec::len).sum::<usize>(), 4097 * 13);
    for a in 0..=4096 {
        for b in [0, 1, 2048, 4096] {
            assert_eq!(tree.common(a, b), a.min(b));
        }
    }
    let lines = p.break_all(
        &mut crate::LayoutContext::new(),
        &Default::default(),
        1000.0,
        &crate::AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), 1);
}

#[test]
fn cloned_edges_block_hanging_through_descendants_on_the_physical_side() {
    let limits = crate::limits::Limits::default();
    let style = ParagraphStyle::default();
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    let outer = InlineStyle {
        direction: Direction::Rtl,
        box_decoration_break: crate::style::BoxDecorationBreak::Clone,
        ..style.root.clone()
    };
    let mut edges = InlineEdges::default();
    edges.padding.inline_start = 2.0;
    builder
        .open_inline(NodeId(1), &outer, edges)
        .open_inline(NodeId(2), &style.root, InlineEdges::default())
        .push_text(TextSource::Generated { node: NodeId(3) }, "水")
        .close_inline()
        .close_inline()
        .open_inline(NodeId(4), &style.root, InlineEdges::default())
        .close_inline();
    let p = builder
        .build(
            &mut crate::LayoutContext::new(),
            &crate::test_support::fonts::collection(&limits),
        )
        .unwrap();
    let tree = &p.data.spacing_tree;
    for node in [1, 2] {
        assert!(tree.has_content(node));
        assert!(tree.cloned_outer_clear(node, true));
        assert!(!tree.cloned_outer_clear(node, false));
    }
    assert!(!tree.has_content(3));
    assert!(tree.cloned_outer_clear(3, false));
}

#[test]
fn sibling_boxes_need_no_ancestor_table() {
    let limits = crate::limits::Limits::default();
    let style = ParagraphStyle::default();
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    for i in 0..3 {
        builder
            .open_inline(NodeId(2 * i), &style.root, InlineEdges::default())
            .push_text(
                TextSource::Generated {
                    node: NodeId(2 * i + 1),
                },
                "水a",
            )
            .close_inline();
    }
    let p = builder
        .build(
            &mut crate::LayoutContext::new(),
            &crate::test_support::fonts::collection(&limits),
        )
        .unwrap();
    let tree = &p.data.spacing_tree;
    assert_eq!(tree.jumps.capacity(), 0);
    for a in 0..=3 {
        assert!(tree.has_content(a));
        for b in 0..=3 {
            assert_eq!(tree.common(a, b), if a == b { a } else { 0 });
        }
    }
}

#[test]
fn boxless_items_share_an_implicit_root_without_allocating_tree_storage() {
    let limits = crate::limits::Limits::default();
    let style = ParagraphStyle::default();
    let mut b = crate::ParagraphBuilder::new(&style, &limits);
    b.push_text(TextSource::Generated { node: NodeId(1) }, "水a");
    b.push_text(TextSource::Generated { node: NodeId(2) }, "。、1");
    let p = b
        .build(
            &mut crate::LayoutContext::new(),
            &crate::test_support::fonts::collection(&limits),
        )
        .unwrap();
    assert!(p.data.boxes.is_empty());
    assert!(!p.data.items.is_empty());
    let tree = &p.data.spacing_tree;
    for i in 0..p.data.items.len() {
        assert_eq!(tree.item_node(i), 0);
    }
    assert_eq!(tree.common(0, 0), 0);
    assert!(tree.unobstructed(0, 0));
    assert!(tree.cloned_outer_clear(0, true));
    assert!(tree.cloned_outer_clear(0, false));
    assert_eq!(
        [
            tree.nodes.capacity(),
            tree.jumps.capacity(),
            tree.item_nodes.capacity(),
        ],
        [0; 3]
    );
}

#[test]
fn ascii_spacing_matches_unicode_classification_in_both_orientations() {
    for ch in '\0'..='\x7f' {
        for chinese in [false, true] {
            let gc = CodePointMapData::<GeneralCategory>::new().get(ch);
            let expected = classify_character(ch, gc, chinese);
            for (mode, orientation) in [
                (WritingMode::HorizontalTb, TextOrientation::Mixed),
                (WritingMode::VerticalRl, TextOrientation::Sideways),
                (WritingMode::VerticalLr, TextOrientation::Upright),
            ] {
                let class = if orientation == TextOrientation::Upright
                    && matches!(expected, Class::Letter | Class::Digit)
                {
                    Class::Other
                } else {
                    expected
                };
                assert_eq!(
                    classify(ch, gc, mode, orientation, chinese),
                    class,
                    "{ch:?} {chinese} {mode:?} {orientation:?}"
                );
            }
        }
    }
}

#[test]
fn conditional_punctuation_uses_each_source_language() {
    let limits = crate::limits::Limits::default();
    let cases = [
        (None, Class::Other),
        (Some("zh-Hans"), Class::Letter),
        (Some("ja"), Class::Other),
        (Some("YUE-hk"), Class::Letter),
    ];
    // Exercise both stack and heap storage with distinct styles.
    for count in [4, 32] {
        let mut b = crate::ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        let mut expected = Vec::new();
        for (i, (lang, class)) in cases.into_iter().cycle().take(count).enumerate() {
            expected.push(class);
            let style = InlineStyle {
                lang: lang.map(str::to_owned),
                font_size: 14.0 + i as f32 * 0.25,
                ..Default::default()
            };
            b.open_inline(NodeId(2 * i as u64 + 1), &style, InlineEdges::default())
                .push_text(
                    TextSource::Generated {
                        node: NodeId(2 * i as u64 + 2),
                    },
                    ",",
                )
                .close_inline();
        }
        let p = b
            .build(
                &mut crate::LayoutContext::new(),
                &crate::font::FontCollection::new(&limits),
            )
            .unwrap();
        let classes = (0..p.data.units.len())
            .filter_map(|i| p.data.spacing_summaries.get(i).first.map(|edge| edge.class))
            .collect::<Vec<_>>();
        assert_eq!(classes, expected);
    }
}

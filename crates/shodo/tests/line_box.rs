mod common;
#[test]
fn preserved_tab_and_empty_forced_inline_keep_participating_height() {
    let mut root = style();
    root.root.white_space_collapse = shodo::style::WhiteSpaceCollapse::Preserve;
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "\t");
    });
    let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(l.block_size(), 10.0);
    assert!(!l.is_empty());
    let mut child = root.root.clone();
    child.font_size = 20.0;
    let p = build(&root, |b| {
        b.open_inline(NodeId(2), &child, InlineEdges::default())
            .push_forced_break(NodeId(3))
            .close_inline();
    });
    let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(l.block_size(), 20.0);
    assert_eq!(l.baseline(BaselineKind::Alphabetic), 16.0);
}
use common::*;
use shodo::geometry::BaselineKind;
use shodo::node::{InlineEdges, NodeId, Sides, TextSource};
use shodo::style::{LineOptions, VerticalAlign};
use shodo::{AtomicSize, AtomicSizes, Fragment};

#[test]
fn opening_edges_stay_with_atomic_after_soft_break() {
    let root = style();
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "aa")
            .open_inline(
                NodeId(2),
                &root.root,
                InlineEdges {
                    padding: Sides {
                        inline_start: 2.0,
                        ..Sides::default()
                    },
                    ..InlineEdges::default()
                },
            )
            .push_atomic(NodeId(3), &root.root, InlineEdges::default())
            .close_inline();
    });
    let mut sizes = AtomicSizes::new();
    sizes.insert(
        NodeId(3),
        AtomicSize {
            inline_size: 20.0,
            ..Default::default()
        },
    );
    let l = first_line(&p, 25.0, &LineOptions::default(), &sizes);
    assert_eq!(l.inline_size(), 20.0);
    assert!(l.fragments().all(|f| !matches!(f, Fragment::InlineBox(_))));
}

#[test]
fn central_atomic_baseline_aligns_to_parent_central_baseline() {
    let mut root = style();
    root.writing_mode = shodo::geometry::WritingMode::VerticalRl;
    let p = build(&root, |b| {
        b.push_atomic(NodeId(2), &root.root, InlineEdges::default());
    });
    assert_eq!(p.required_baseline(NodeId(2)), Some(BaselineKind::Central));
    let mut sizes = AtomicSizes::new();
    sizes.insert(
        NodeId(2),
        AtomicSize {
            inline_size: 10.0,
            block_size: 30.0,
            ..Default::default()
        },
    );
    let l = first_line(&p, 100.0, &LineOptions::default(), &sizes);
    let Fragment::Atomic(a) = l.fragments().next().unwrap() else {
        panic!()
    };
    assert_eq!(a.baseline, l.baseline(BaselineKind::Central));
    assert_eq!(a.margin_rect.block_start, 0.0);
    assert_eq!(l.block_size(), 30.0);
}

#[test]
fn height_limit_is_pure_and_can_be_retried() {
    let p = paragraph("a");
    let mut cx = shodo::LayoutContext::new();
    let mut c = shodo::LineConstraint::new(100.0);
    for limit in [9.0, 9.0, 0.0, -1.0, f32::NAN] {
        c.max_block_size = Some(limit);
        assert!(matches!(
            p.next_line(
                &mut cx,
                p.start_token(),
                &LineOptions::default(),
                &c,
                &AtomicSizes::EMPTY
            ),
            shodo::LineResult::BlockSizeExceeded {
                needed_block_size: 10.0
            }
        ));
    }
    for limit in [Some(10.0), None] {
        c.max_block_size = limit;
        assert!(matches!(
            p.next_line(
                &mut cx,
                p.start_token(),
                &LineOptions::default(),
                &c,
                &AtomicSizes::EMPTY
            ),
            shodo::LineResult::Line(_)
        ));
    }
}

#[test]
fn block_boundary_respects_each_line_indent() {
    let p = build(&style(), |b| {
        b.push_block_in_inline(NodeId(2))
            .push_text(TextSource::Generated { node: NodeId(3) }, "a");
    });
    let mut cx = shodo::LayoutContext::new();
    let c = shodo::LineConstraint::new(100.0);
    for (each_line, hanging, expected) in
        [(false, false, 0.0), (true, false, 5.0), (true, true, 0.0)]
    {
        let mut o = LineOptions::default();
        o.text_indent.length = 5.0;
        o.text_indent.each_line = each_line;
        o.text_indent.hanging = hanging;
        let shodo::LineResult::BlockInInline { token_after, .. } =
            p.next_line(&mut cx, p.start_token(), &o, &c, &AtomicSizes::EMPTY)
        else {
            panic!()
        };
        let shodo::LineResult::Line(l) =
            p.next_line(&mut cx, token_after, &o, &c, &AtomicSizes::EMPTY)
        else {
            panic!()
        };
        assert_eq!(glyphs(&l)[0].inline_position, expected);
    }
}

#[test]
fn atomic_height_retry_and_zero_height_block_prefix() {
    let root = style();
    let p = build(&root, |b| {
        b.push_atomic(NodeId(2), &root.root, InlineEdges::default());
    });
    let mut sizes = AtomicSizes::new();
    sizes.insert(
        NodeId(2),
        AtomicSize {
            inline_size: 10.0,
            block_size: 30.0,
            baseline: Some(20.0),
            ..AtomicSize::default()
        },
    );
    let mut c = shodo::LineConstraint::new(100.0);
    c.max_block_size = Some(20.0);
    let mut cx = shodo::LayoutContext::new();
    assert!(matches!(
        p.next_line(
            &mut cx,
            p.start_token(),
            &LineOptions::default(),
            &c,
            &sizes
        ),
        shodo::LineResult::BlockSizeExceeded {
            needed_block_size: 30.0
        }
    ));
    c.max_block_size = None;
    c.available_inline_size = 1.0;
    assert!(matches!(
        p.next_line(
            &mut cx,
            p.start_token(),
            &LineOptions::default(),
            &c,
            &sizes
        ),
        shodo::LineResult::Line(_)
    ));
    let p = build(&root, |b| {
        b.open_inline(NodeId(2), &root.root, InlineEdges::default())
            .push_block_in_inline(NodeId(3))
            .close_inline();
    });
    c.max_block_size = Some(0.0);
    let shodo::LineResult::Line(l) = p.next_line(
        &mut cx,
        p.start_token(),
        &LineOptions::default(),
        &c,
        &AtomicSizes::EMPTY,
    ) else {
        panic!()
    };
    assert_eq!(l.block_size(), 0.0);
}

#[test]
fn larger_inline_expands_line_height() {
    let root = style();
    let mut child = root.root.clone();
    child.font_size = 20.0;
    let p = build(&root, |b| {
        b.open_inline(NodeId(2), &child, InlineEdges::default())
            .push_text(TextSource::Generated { node: NodeId(3) }, "ab")
            .close_inline();
    });
    let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(l.block_size(), 20.0);
    assert_eq!(l.baseline(BaselineKind::Alphabetic), 16.0);
}

#[test]
fn atomic_baseline_and_height_expand_line() {
    let root = style();
    let p = build(&root, |b| {
        b.push_atomic(NodeId(2), &root.root, InlineEdges::default());
    });
    let mut a = AtomicSizes::new();
    a.insert(
        NodeId(2),
        AtomicSize {
            inline_size: 10.0,
            block_size: 30.0,
            baseline: Some(20.0),
            ..AtomicSize::default()
        },
    );
    let l = first_line(&p, 100.0, &LineOptions::default(), &a);
    assert_eq!(l.block_size(), 30.0);
    assert_eq!(l.baseline(BaselineKind::Alphabetic), 20.0);
}

#[test]
fn inline_block_padding_is_paint_geometry_only() {
    let root = style();
    let p = build(&root, |b| {
        b.open_inline(
            NodeId(2),
            &root.root,
            InlineEdges {
                padding: Sides {
                    block_start: 100.0,
                    ..Sides::default()
                },
                ..InlineEdges::default()
            },
        )
        .push_text(TextSource::Generated { node: NodeId(3) }, "a")
        .close_inline();
    });
    let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(l.block_size(), 10.0);
    let box_ = l
        .fragments()
        .find_map(|f| {
            if let Fragment::InlineBox(v) = f {
                Some(v)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(box_.rect.block_size, 110.0);
}

#[test]
fn empty_before_block_has_zero_height_but_edges_are_content() {
    let root = style();
    for (edge, expected_empty) in [(0.0, true), (2.0, false)] {
        let p = build(&root, |b| {
            b.open_inline(
                NodeId(2),
                &root.root,
                InlineEdges {
                    border: Sides {
                        inline_start: edge,
                        ..Sides::default()
                    },
                    ..InlineEdges::default()
                },
            )
            .push_block_in_inline(NodeId(3))
            .close_inline();
        });
        let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
        assert_eq!(l.is_empty(), expected_empty);
        assert_eq!(l.block_size(), if expected_empty { 0.0 } else { 10.0 });
        assert_ne!(l.break_token(), p.start_token());
    }
}

#[test]
fn vertical_align_length_moves_child_baseline_and_expands_height() {
    let root = style();
    let mut child = root.root.clone();
    child.vertical_align = VerticalAlign::Length(5.0);
    let p = build(&root, |b| {
        b.open_inline(NodeId(2), &child, InlineEdges::default())
            .push_text(TextSource::Generated { node: NodeId(3) }, "a")
            .close_inline();
    });
    let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(l.block_size(), 15.0);
    assert_eq!(l.baseline(BaselineKind::Alphabetic), 13.0);
    let r = l
        .fragments()
        .find_map(|f| {
            if let Fragment::GlyphRun(r) = f {
                Some(r)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(r.baseline(), 8.0);
}

#[test]
fn nested_alignment_accumulates_and_top_bottom_align_to_line_edges() {
    let root = style();
    for (align, expected) in [(VerticalAlign::Top, 8.0), (VerticalAlign::Bottom, 28.0)] {
        let mut large = root.root.clone();
        large.font_size = 30.0;
        let mut small = root.root.clone();
        small.vertical_align = align;
        let p = build(&root, |b| {
            b.open_inline(NodeId(2), &large, InlineEdges::default())
                .push_text(TextSource::Generated { node: NodeId(3) }, "a")
                .close_inline()
                .open_inline(NodeId(4), &small, InlineEdges::default())
                .push_text(TextSource::Generated { node: NodeId(5) }, "b")
                .close_inline();
        });
        let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
        assert_eq!(l.block_size(), 30.0);
        let baselines: Vec<_> = l
            .fragments()
            .filter_map(|f| match f {
                Fragment::GlyphRun(r) => Some(r.baseline()),
                _ => None,
            })
            .collect();
        assert_eq!(baselines, vec![24.0, expected]);
    }
    let mut raised = root.root.clone();
    raised.vertical_align = VerticalAlign::Length(5.0);
    let p = build(&root, |b| {
        b.open_inline(NodeId(2), &raised, InlineEdges::default())
            .open_inline(NodeId(3), &raised, InlineEdges::default())
            .push_text(TextSource::Generated { node: NodeId(4) }, "a")
            .close_inline()
            .close_inline();
    });
    let l = first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(l.block_size(), 20.0);
    assert_eq!(l.baseline(BaselineKind::Alphabetic), 18.0);
}

#[test]
fn forced_empty_line_keeps_strut_and_direct_block_is_not_a_line() {
    let root = style();
    let p = build(&root, |b| {
        b.push_forced_break(NodeId(2));
    });
    assert_eq!(
        first_line(&p, 100.0, &LineOptions::default(), &AtomicSizes::EMPTY).block_size(),
        10.0
    );
    let p = build(&root, |b| {
        b.push_block_in_inline(NodeId(2));
    });
    assert!(matches!(
        p.next_line(
            &mut shodo::LayoutContext::new(),
            p.start_token(),
            &LineOptions::default(),
            &shodo::LineConstraint::new(100.0),
            &AtomicSizes::EMPTY
        ),
        shodo::LineResult::BlockInInline { .. }
    ));
}

#[test]
fn cloned_edges_are_reserved_and_painted_on_continuations() {
    let root = style();
    let mut child = root.root.clone();
    child.box_decoration_break = shodo::style::BoxDecorationBreak::Clone;
    let p = build(&root, |b| {
        b.open_inline(
            NodeId(2),
            &child,
            InlineEdges {
                padding: Sides {
                    inline_start: 2.0,
                    inline_end: 3.0,
                    ..Sides::default()
                },
                ..InlineEdges::default()
            },
        )
        .push_text(TextSource::Generated { node: NodeId(3) }, "a b c")
        .close_inline();
    });
    let mut token = p.start_token();
    let mut count = 0;
    loop {
        match p.next_line(
            &mut shodo::LayoutContext::new(),
            token,
            &LineOptions::default(),
            &shodo::LineConstraint::new(20.0),
            &AtomicSizes::EMPTY,
        ) {
            shodo::LineResult::Line(l) => {
                token = l.break_token();
                count += 1;
                assert_eq!(l.inline_size(), 15.0);
                let b = l
                    .fragments()
                    .find_map(|f| match f {
                        Fragment::InlineBox(b) => Some(b),
                        _ => None,
                    })
                    .unwrap();
                assert!(b.has_start_edge && b.has_end_edge);
                assert_eq!(glyphs(&l)[0].inline_position, 2.0);
            }
            shodo::LineResult::Done => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(count, 3);
}

#[test]
fn fallback_face_grows_the_line_only_for_normal_line_height() {
    use shodo::font::{FontCollection, FontFaceDescriptor, FontOptions};
    use shodo::geometry::BaselineKind;
    use shodo::geometry::WritingMode;
    use shodo::limits::Limits;
    use shodo::style::{FontFamily, LineHeight, TextOrientation};
    let fonts = FontCollection::with_options(
        &Limits::default(),
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    for (bytes, family) in [
        (
            &include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf")[..],
            "Latin",
        ),
        (
            &include_bytes!("../../../dev/fixtures/assets/fonts/cjk.otf")[..],
            "CJK",
        ),
    ] {
        fonts
            .register_face(
                bytes.to_vec(),
                0,
                FontFaceDescriptor {
                    family: family.into(),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let laid_out = |line_height: LineHeight,
                    text: &str,
                    mode: WritingMode,
                    orientation: TextOrientation,
                    primary: &str,
                    fallback: &str| {
        let mut root = style();
        root.writing_mode = mode;
        root.root.text_orientation = orientation;
        root.root.font_size = 40.0;
        root.root.line_height = line_height;
        root.root.font_families = vec![
            FontFamily::Named(primary.into()),
            FontFamily::Named(fallback.into()),
        ];
        let mut b = shodo::ParagraphBuilder::new(&root, &Limits::default());
        b.push_text(TextSource::Generated { node: NodeId(1) }, text);
        let p = b.build(&mut shodo::LayoutContext::new(), &fonts).unwrap();
        let l = first_line(&p, 1000.0, &LineOptions::default(), &AtomicSizes::EMPTY);
        (l.block_size(), l.baseline(BaselineKind::Alphabetic))
    };
    let line = |line_height: LineHeight, text: &str| {
        laid_out(
            line_height,
            text,
            WritingMode::HorizontalTb,
            TextOrientation::Mixed,
            "Latin",
            "CJK",
        )
    };
    // Like Blink: a used line-height other than `normal` sizes every text
    // run from the primary face, so a fallback run neither grows the line
    // nor moves its baseline (CSS 2.1 10.8.1, WPT line-height-201).
    for fixed in [LineHeight::Px(100.0), LineHeight::Number(2.5)] {
        let primary = line(fixed, "a");
        assert!((primary.0 - 100.0).abs() < 0.02, "{primary:?}");
        assert_eq!(line(fixed, "a日"), primary);
        assert_eq!(line(fixed, "日"), primary);
    }
    // With `normal`, the fallback face's ascent and descent still count.
    let primary = line(LineHeight::Normal, "a");
    let mixed = line(LineHeight::Normal, "a日");
    assert!(mixed.0 > primary.0, "{mixed:?} vs {primary:?}");
    assert_eq!(line(LineHeight::Normal, "日").0, mixed.0);
    // Vertical text: a sideways fallback run, whose glyphs center on the
    // central baseline with their own face's metrics, still leaves the line
    // at the fixed height, as does an alphabetic sideways line.
    for orientation in [TextOrientation::Mixed, TextOrientation::Sideways] {
        let vertical = |text: &str| {
            laid_out(
                LineHeight::Px(100.0),
                text,
                WritingMode::VerticalRl,
                orientation,
                "CJK",
                "Latin",
            )
        };
        let primary = vertical("日");
        assert!((primary.0 - 100.0).abs() < 0.02, "{primary:?}");
        assert_eq!(vertical("日a"), primary, "{orientation:?}");
    }
    // Upright fallback runs in vertical text use the primary face's vertical
    // metrics too.
    for orientation in [TextOrientation::Mixed, TextOrientation::Upright] {
        let vertical = |text: &str| {
            laid_out(
                LineHeight::Px(100.0),
                text,
                WritingMode::VerticalRl,
                orientation,
                "Latin",
                "CJK",
            )
        };
        let primary = vertical("a");
        assert!((primary.0 - 100.0).abs() < 0.02, "{primary:?}");
        assert_eq!(vertical("a日"), primary, "{orientation:?}");
    }
}

#[test]
fn first_available_font_is_the_first_face_with_a_space() {
    use shodo::font::{FontCollection, FontFaceDescriptor, FontOptions};
    use shodo::geometry::BaselineKind;
    use shodo::limits::Limits;
    use shodo::style::{FontFamily, LineHeight};
    let shared = FontCollection::with_options(
        &Limits::default(),
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    let latin = &include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf")[..];
    let cjk = &include_bytes!("../../../dev/fixtures/assets/fonts/cjk.otf")[..];
    let register = |fonts: &FontCollection, bytes: &[u8], family: &str, unicode_ranges| {
        fonts
            .register_face(
                bytes.to_vec(),
                0,
                FontFaceDescriptor {
                    family: family.into(),
                    unicode_ranges,
                    ..Default::default()
                },
            )
            .unwrap();
    };
    register(&shared, cjk, "A-no-space", vec![(0x61, 0x61)]);
    register(&shared, latin, "B-no-space", vec![(0x61, 0x61)]);
    register(&shared, latin, "B", vec![]);
    // A face whose range includes U+0020.
    register(
        &shared,
        cjk,
        "C-range-space",
        vec![(0x20, 0x20), (0x61, 0x61)],
    );
    // A face of "Split" without U+0020, and one with it at the same style.
    register(&shared, cjk, "Split", vec![(0x61, 0x61)]);
    register(&shared, latin, "Split", vec![(0x20, 0x20)]);
    // Equally ranked faces at weight 400, with different weight ranges.
    register(&shared, latin, "Ranked", vec![(0x20, 0x20)]);
    shared
        .register_face(
            cjk.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Ranked".into(),
                weight: (100.0, 900.0),
                unicode_ranges: vec![(0x61, 0x61)],
                ..Default::default()
            },
        )
        .unwrap();
    register(&shared, latin, "Layered", vec![]);
    let document = FontCollection::for_document(&shared, &Limits::default());
    register(&document, cjk, "Layered", vec![(0x61, 0x61)]);
    let line = |fonts: &FontCollection, families: &[&str], text: &str| {
        let mut root = style();
        root.root.font_size = 100.0;
        root.root.line_height = LineHeight::Px(100.0);
        root.root.font_families = families
            .iter()
            .map(|family| FontFamily::Named((*family).into()))
            .collect();
        let mut b = shodo::ParagraphBuilder::new(&root, &Limits::default());
        b.push_text(TextSource::Generated { node: NodeId(1) }, text);
        let p = b.build(&mut shodo::LayoutContext::new(), fonts).unwrap();
        let l = first_line(&p, 1000.0, &LineOptions::default(), &AtomicSizes::EMPTY);
        (l.block_size(), l.baseline(BaselineKind::Alphabetic))
    };
    // Like Blink (WPT first-available-font-005 / 006): a registered face
    // whose unicode-range leaves out U+0020 is not the primary font, so the
    // baseline of a fixed line-height comes from the next family.
    let latin_line = line(&shared, &["B"], "bb");
    let cjk_line = line(&shared, &["C-range-space", "B"], "bb");
    assert_ne!(latin_line, cjk_line);
    assert_eq!(line(&shared, &["A-no-space", "B"], "bb"), latin_line);
    assert_eq!(line(&shared, &["B-no-space", "B"], "bb"), latin_line);
    assert_eq!(line(&shared, &["A-no-space", "B"], "aa"), latin_line);
    assert_eq!(line(&shared, &["Split", "C-range-space"], "aa"), latin_line);
    assert_eq!(
        line(&shared, &["Ranked", "C-range-space"], "aa"),
        latin_line
    );
    // Generic families resolve to their names first.
    shared.set_generic_families(
        shodo::style::GenericFamily::Serif,
        vec!["A-no-space".into(), "B".into()],
    );
    let mut serif = style();
    serif.root.font_size = 100.0;
    serif.root.line_height = LineHeight::Px(100.0);
    serif.root.font_families = vec![
        FontFamily::Generic(shodo::style::GenericFamily::Serif),
        FontFamily::Named("C-range-space".into()),
    ];
    let mut b = shodo::ParagraphBuilder::new(&serif, &Limits::default());
    b.push_text(TextSource::Generated { node: NodeId(1) }, "bb");
    let p = b.build(&mut shodo::LayoutContext::new(), &shared).unwrap();
    let l = first_line(&p, 1000.0, &LineOptions::default(), &AtomicSizes::EMPTY);
    assert_eq!(
        (l.block_size(), l.baseline(BaselineKind::Alphabetic)),
        latin_line
    );
    // The parent layer's face of a family still counts, as for clusters.
    assert_eq!(
        line(&document, &["Layered", "C-range-space"], "bb"),
        latin_line
    );
    // Without any face that covers U+0020, the face U+0020 falls back to
    // stands in for the default font.
    assert_eq!(line(&shared, &["A-no-space"], "bb"), latin_line);
}

#[test]
fn lines_after_a_block_with_its_own_strut_use_that_strut() {
    // A block-level box whose lines this paragraph lays out (a `display:
    // block` pseudo-element) has its own strut. A smaller one must not be
    // joined by the paragraph's, which would make its lines taller.
    // The quirk keeps the root strut only where a line credits it;
    // `force_root_strut` credits it on every line, as standards mode does.
    for quirk in [false, true] {
        let mut root = style();
        root.root.line_height = shodo::style::LineHeight::Px(10.0);
        root.line_height_quirk = quirk;
        root.force_root_strut = quirk;
        let mut big = root.root.clone();
        big.font_size = 20.0;
        let lines = |with_strut: bool| {
            let p = build(&root, |b| {
                b.push_text(TextSource::Generated { node: NodeId(1) }, "a");
                if with_strut {
                    b.push_block_in_inline_with_strut(NodeId(2), &big);
                } else {
                    b.push_block_in_inline(NodeId(2));
                }
                b.open_inline(NodeId(3), &big, InlineEdges::default())
                    .push_text(TextSource::Generated { node: NodeId(4) }, "xx")
                    .close_inline()
                    .push_block_in_inline(NodeId(5))
                    .push_text(TextSource::Generated { node: NodeId(6) }, "b");
            });
            let mut cx = shodo::LayoutContext::new();
            let c = shodo::LineConstraint::new(1000.0);
            let mut token = p.start_token();
            let mut out = Vec::new();
            loop {
                match p.next_line(
                    &mut cx,
                    token,
                    &LineOptions::default(),
                    &c,
                    &AtomicSizes::EMPTY,
                ) {
                    shodo::LineResult::Line(l) => {
                        out.push((
                            l.block_size(),
                            l.baseline(BaselineKind::Alphabetic),
                            l.metrics().text_over,
                        ));
                        token = l.break_token();
                    }
                    shodo::LineResult::BlockInInline { token_after, .. } => token = token_after,
                    shodo::LineResult::Done => break,
                    other => panic!("{other:?}"),
                }
            }
            out
        };
        // The same text as a paragraph of its own, whose root has that strut.
        let mut own = root.clone();
        own.root = big.clone();
        let alone = build(&own, |b| {
            b.push_text(TextSource::Generated { node: NodeId(4) }, "xx");
        });
        let alone = first_line(&alone, 1000.0, &LineOptions::default(), &AtomicSizes::EMPTY);
        let alone = (
            alone.block_size(),
            alone.baseline(BaselineKind::Alphabetic),
            alone.metrics().text_over,
        );

        let plain = lines(false);
        let strut = lines(true);
        assert_eq!(plain.len(), 3);
        assert_eq!(strut.len(), 3);
        assert!(plain[1].0 > alone.0, "{plain:?} {alone:?}");
        assert_eq!(strut[1], alone);
        // The lines before the box and after the next one keep the root strut.
        assert_eq!(strut[0], plain[0]);
        assert_eq!(strut[2], plain[2]);
        assert_eq!(strut[0].0, 10.0);
    }
}

#[test]
fn a_ruby_base_keeps_the_strut_of_its_own_block_in_inline() {
    use shodo::limits::Limits;
    use shodo::{
        ParagraphBuilder, Ruby, RubyAnnotation, RubyBase, RubyContent, RubyLevel, RubySpan,
    };
    // The base's own style table is merged into the paragraph's, so its
    // strut style must be renumbered with it.
    let root = style();
    let mut big = root.root.clone();
    big.font_size = 20.0;
    let mut other = root.root.clone();
    other.font_size = 30.0;
    let limits = Limits::default();
    let mut inner = ParagraphBuilder::new(
        &shodo::style::ParagraphStyle {
            root: other.clone(),
            ..Default::default()
        },
        &limits,
    );
    inner
        .push_text(TextSource::Generated { node: NodeId(11) }, "a")
        .push_block_in_inline_with_strut(NodeId(12), &big)
        .push_text(TextSource::Generated { node: NodeId(13) }, "b");
    let ruby = Ruby::new(
        vec![RubyBase {
            node: NodeId(10),
            content: RubyContent::from_builder(inner),
            align: Default::default(),
        }],
        vec![RubyLevel {
            annotations: vec![RubyAnnotation {
                node: NodeId(14),
                content: RubyContent::text(
                    TextSource::Generated { node: NodeId(15) },
                    "r",
                    &root.root,
                    &limits,
                ),
                span: RubySpan::Auto,
                visibility: Default::default(),
            }],
            style: Default::default(),
        }],
    )
    .unwrap();
    let p = build(&root, |b| {
        b.push_ruby(NodeId(9), &root.root, ruby);
    });
    let mut cx = shodo::LayoutContext::new();
    let c = shodo::LineConstraint::new(1000.0);
    let mut token = p.start_token();
    let mut lines = 0;
    loop {
        match p.next_line(
            &mut cx,
            token,
            &LineOptions::default(),
            &c,
            &AtomicSizes::EMPTY,
        ) {
            shodo::LineResult::Line(l) => {
                lines += 1;
                assert!(l.block_size().is_finite());
                token = l.break_token();
            }
            shodo::LineResult::BlockInInline { token_after, .. } => token = token_after,
            shodo::LineResult::Done => break,
            other => panic!("{other:?}"),
        }
    }
    assert!(lines >= 1);
}

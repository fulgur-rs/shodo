mod common;
#[test]
fn forced_break_preserves_cloned_start_and_end_edges() {
    let mut root = style();
    root.root.white_space_collapse = shodo::style::WhiteSpaceCollapse::Preserve;
    let mut child = root.root.clone();
    child.box_decoration_break = shodo::style::BoxDecorationBreak::Clone;
    let p = build(&root, |b| {
        b.open_inline(
            NodeId(2),
            &child,
            InlineEdges {
                padding: shodo::node::Sides {
                    inline_start: 2.0,
                    inline_end: 2.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .push_text(TextSource::Generated { node: NodeId(3) }, "aa\nbb")
        .close_inline();
    });
    let sizes = p.intrinsic_sizes(
        &mut LayoutContext::new(),
        &LineOptions::default(),
        &AtomicIntrinsics::EMPTY,
    );
    assert_eq!((sizes.min_content, sizes.max_content), (24.0, 24.0));
}
use common::*;
use shodo::node::{InlineEdges, NodeId, OutOfFlowKind, TextSource};
use shodo::style::{LineOptions, OverflowWrap, WordBreak};
use shodo::{
    AtomicIntrinsic, AtomicIntrinsics, FloatClear, FloatIntrinsic, FloatSide, LayoutContext,
};

#[test]
fn words_and_forced_sections_measure_intrinsics() {
    let p = paragraph("aa bbb");
    let s = p.intrinsic_sizes(
        &mut LayoutContext::new(),
        &LineOptions::default(),
        &AtomicIntrinsics::EMPTY,
    );
    assert_eq!((s.min_content, s.max_content), (30.0, 60.0));
    let p = build(&style(), |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "aaa")
            .push_forced_break(NodeId(2))
            .push_text(TextSource::Generated { node: NodeId(1) }, "bb");
    });
    assert_eq!(
        p.intrinsic_sizes(
            &mut LayoutContext::new(),
            &LineOptions::default(),
            &AtomicIntrinsics::EMPTY
        )
        .max_content,
        30.0
    );
}

#[test]
fn word_break_break_word_uses_anywhere_min_content_regardless_of_overflow_wrap() {
    for overflow_wrap in [
        OverflowWrap::Normal,
        OverflowWrap::BreakWord,
        OverflowWrap::Anywhere,
    ] {
        let mut root = style();
        root.root.word_break = WordBreak::BreakWord;
        root.root.overflow_wrap = overflow_wrap;
        let p = build(&root, |b| {
            b.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
        });
        let sizes = p.intrinsic_sizes(
            &mut LayoutContext::new(),
            &LineOptions::default(),
            &AtomicIntrinsics::EMPTY,
        );
        assert_eq!(
            (sizes.min_content, sizes.max_content),
            (10.0, 40.0),
            "overflow-wrap={overflow_wrap:?}"
        );
    }

    let mut root = style();
    root.root.overflow_wrap = OverflowWrap::BreakWord;
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
    });
    let sizes = p.intrinsic_sizes(
        &mut LayoutContext::new(),
        &LineOptions::default(),
        &AtomicIntrinsics::EMPTY,
    );
    assert_eq!((sizes.min_content, sizes.max_content), (40.0, 40.0));
}

#[test]
fn block_boundary_each_line_indent_is_included_in_intrinsic_sizes() {
    let p = build(&style(), |b| {
        b.push_block_in_inline(NodeId(2))
            .push_text(TextSource::Generated { node: NodeId(3) }, "a");
    });
    for (hanging, expected) in [(false, 22.0), (true, 10.0)] {
        let options = LineOptions {
            text_indent: shodo::style::TextIndent {
                length: 12.0,
                each_line: true,
                hanging,
            },
            ..Default::default()
        };
        let sizes = p.intrinsic_sizes(
            &mut LayoutContext::new(),
            &options,
            &AtomicIntrinsics::EMPTY,
        );
        assert_eq!(
            (sizes.min_content, sizes.max_content),
            (expected, expected),
            "hanging={hanging}"
        );
    }
}

#[test]
fn atomic_widths_are_already_margin_box_widths() {
    let root = style();
    let p = build(&root, |b| {
        b.push_atomic(NodeId(2), &root.root, InlineEdges::default());
    });
    let mut a = AtomicIntrinsics::new();
    a.insert_atomic(
        NodeId(2),
        AtomicIntrinsic {
            min_content: 20.0,
            max_content: 50.0,
        },
    );
    let s = p.intrinsic_sizes(&mut LayoutContext::new(), &LineOptions::default(), &a);
    assert_eq!((s.min_content, s.max_content), (20.0, 50.0));
}

#[test]
fn floats_accumulate_on_both_sides_and_clear_resets_target() {
    let mut root = style();
    root.direction = shodo::geometry::Direction::Rtl;
    let p = build(&root, |b| {
        b.push_out_of_flow(NodeId(2), OutOfFlowKind::Float)
            .push_out_of_flow(NodeId(3), OutOfFlowKind::Float);
    });
    for (side, clear, expected) in [
        (FloatSide::Right, FloatClear::None, 70.0),
        (FloatSide::Right, FloatClear::Both, 50.0),
        (FloatSide::Right, FloatClear::Right, 50.0),
        (FloatSide::Left, FloatClear::Left, 70.0),
        (FloatSide::InlineEnd, FloatClear::InlineStart, 50.0),
    ] {
        let mut a = AtomicIntrinsics::new();
        a.insert_float(
            NodeId(2),
            FloatIntrinsic {
                min_content: 20.0,
                max_content: 20.0,
                side: FloatSide::InlineStart,
                clear: FloatClear::None,
            },
        );
        a.insert_float(
            NodeId(3),
            FloatIntrinsic {
                min_content: 50.0,
                max_content: 50.0,
                side,
                clear,
            },
        );
        let s = p.intrinsic_sizes(&mut LayoutContext::new(), &LineOptions::default(), &a);
        assert_eq!(s.max_content, expected);
        assert!(s.min_content <= s.max_content);
    }
}

#[test]
fn missing_and_nonfinite_inputs_are_finite_and_warn() {
    let root = style();
    let p = build(&root, |b| {
        b.push_atomic(NodeId(2), &root.root, InlineEdges::default());
    });
    let mut cx = LayoutContext::new();
    let s = p.intrinsic_sizes(&mut cx, &LineOptions::default(), &AtomicIntrinsics::EMPTY);
    assert_eq!(s.max_content, 0.0);
    assert!(!cx.take_warnings().is_empty());
    let mut a = AtomicIntrinsics::new();
    a.insert_atomic(
        NodeId(2),
        AtomicIntrinsic {
            min_content: f32::NAN,
            max_content: f32::INFINITY,
        },
    );
    let s = p.intrinsic_sizes(&mut cx, &LineOptions::default(), &a);
    assert!(s.min_content.is_finite() && s.max_content.is_finite());
    assert!(!cx.take_warnings().is_empty());
}

/// `<span>aaa </span><span>aaa</span>` and `<span>aaa </span>aa<span>aaa</span>`:
/// the soft break after the space takes the first span's end with it, as the
/// line breaker does, so no line carries an empty fragment of that span.
#[test]
fn a_box_that_ends_after_a_soft_break_keeps_its_end_on_the_line_before() {
    let edges = InlineEdges {
        padding: shodo::node::Sides {
            inline_start: 14.0,
            inline_end: 22.0,
            ..Default::default()
        },
        ..Default::default()
    };
    for decoration in [
        shodo::style::BoxDecorationBreak::Clone,
        shodo::style::BoxDecorationBreak::Slice,
    ] {
        let root = style();
        let mut span = root.root.clone();
        span.box_decoration_break = decoration;
        let measure = |between: &str| {
            let p = build(&root, |b| {
                b.open_inline(NodeId(2), &span, edges)
                    .push_text(TextSource::Generated { node: NodeId(3) }, "aaa ")
                    .close_inline()
                    .push_text(TextSource::Generated { node: NodeId(4) }, between)
                    .open_inline(NodeId(5), &span, edges)
                    .push_text(TextSource::Generated { node: NodeId(6) }, "aaa")
                    .close_inline();
            });
            let sizes = p.intrinsic_sizes(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                &AtomicIntrinsics::EMPTY,
            );
            (sizes.min_content, sizes.max_content)
        };
        assert_eq!(measure(""), (66.0, 142.0), "{decoration:?}");
        assert_eq!(measure("aa"), (86.0, 162.0), "{decoration:?}");
    }
}

/// The widest line that the line breaker makes at the min-content width,
/// with every soft break taken.
fn widest_line_at_min_content(p: &shodo::Paragraph) -> (f32, f32) {
    let min = p
        .intrinsic_sizes(
            &mut LayoutContext::new(),
            &LineOptions::default(),
            &AtomicIntrinsics::EMPTY,
        )
        .min_content;
    let mut token = p.start_token();
    let mut widest = 0.0f32;
    loop {
        let shodo::LineResult::Line(line) = p.next_line(
            &mut LayoutContext::new(),
            token,
            &LineOptions::default(),
            &shodo::LineConstraint::new(min),
            &shodo::AtomicSizes::new(),
        ) else {
            panic!("expected line")
        };
        widest = widest.max(line.inline_size());
        if line.is_last() {
            return (min, widest);
        }
        token = line.break_token();
    }
}

/// Nested cloned boxes that end after a soft break or a soft hyphen measure
/// as the lines the breaker makes from them.
#[test]
fn min_content_matches_lines_whose_breaks_pull_nested_box_ends() {
    let edges = |start: f32, end: f32| InlineEdges {
        padding: shodo::node::Sides {
            inline_start: start,
            inline_end: end,
            ..Default::default()
        },
        ..Default::default()
    };
    let root = style();
    let mut span = root.root.clone();
    span.box_decoration_break = shodo::style::BoxDecorationBreak::Clone;
    for (first, expected) in [("aaa ", 60.0), ("aaa\u{ad}", 66.0)] {
        let p = build(&root, |b| {
            b.open_inline(NodeId(2), &span, edges(3.0, 5.0))
                .open_inline(NodeId(3), &span, edges(7.0, 11.0))
                .push_text(TextSource::Generated { node: NodeId(4) }, first)
                .close_inline()
                .close_inline()
                .push_text(TextSource::Generated { node: NodeId(5) }, "bbbbbb");
        });
        let (min, widest) = widest_line_at_min_content(&p);
        assert_eq!(min, expected, "{first:?}");
        assert_eq!(widest, min, "{first:?}");
    }
}

#[test]
fn auto_phrase_soft_hyphens_break_only_an_overflowing_line() {
    for lang in ["en", "ja"] {
        let mut root = style();
        root.root.word_break = WordBreak::AutoPhrase;
        root.root.lang = Some(lang.into());
        let p = build(&root, |b| {
            b.push_text(
                TextSource::Generated { node: NodeId(1) },
                "con\u{ad}sid\u{ad}era\u{ad}tion",
            );
        });
        // Min-content keeps the word whole, without hyphenation.
        let sizes = p.intrinsic_sizes(
            &mut LayoutContext::new(),
            &LineOptions::default(),
            &AtomicIntrinsics::EMPTY,
        );
        assert_eq!(
            (sizes.min_content, sizes.max_content),
            (130.0, 130.0),
            "{lang}"
        );
        // A line narrower than the word still hyphenates.
        let line = common::first_line(&p, 0.0, &LineOptions::default(), &shodo::AtomicSizes::EMPTY);
        assert_eq!(line.text_range(), 0..5, "{lang}");
        // An unhyphenated break that fits comes first, as in browsers.
        let p = build(&root, |b| {
            b.push_text(
                TextSource::Generated { node: NodeId(1) },
                "a con\u{ad}sid\u{ad}era\u{ad}tion",
            );
        });
        let mut cx = LayoutContext::new();
        for (width, end) in [(200.0, 21), (60.0, 2), (40.0, 2), (5.0, 2)] {
            let shodo::LineResult::Line(retry) = p.next_line(
                &mut cx,
                p.start_token(),
                &LineOptions::default(),
                &shodo::LineConstraint::new(width),
                &shodo::AtomicSizes::EMPTY,
            ) else {
                panic!("line at {width}")
            };
            let fresh = common::first_line(
                &p,
                width,
                &LineOptions::default(),
                &shodo::AtomicSizes::EMPTY,
            );
            assert_eq!(fresh.text_range().end, end, "{lang} {width}");
            assert_eq!(retry.text_range(), fresh.text_range(), "{lang} {width}");
        }
        // Past the space, a line too narrow for the word hyphenates at the
        // last soft hyphen that fits.
        let token = common::first_line(
            &p,
            60.0,
            &LineOptions::default(),
            &shodo::AtomicSizes::EMPTY,
        )
        .break_token();
        let shodo::LineResult::Line(second) = p.next_line(
            &mut LayoutContext::new(),
            token,
            &LineOptions::default(),
            &shodo::LineConstraint::new(80.0),
            &shodo::AtomicSizes::EMPTY,
        ) else {
            panic!("second line")
        };
        assert_eq!(second.text_range(), 2..12, "{lang}");
    }
}

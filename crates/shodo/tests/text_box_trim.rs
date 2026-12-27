//! `text-box-trim` trims the first line's block-start side and the last
//! line's block-end side to the root style's `text-box-edge`.

mod common;

use common::*;
use shodo::geometry::{BaselineKind, WritingMode};
use shodo::node::{InlineEdges, NodeId, OutOfFlowKind, TextSource};
use shodo::style::{
    LineHeight, LineOptions, ParagraphStyle, TextBoxEdge, TextBoxTrim, TextEdge, TextOrientation,
};
use shodo::{AtomicSizes, LayoutContext, Line, LineConstraint, LineResult, Paragraph};

/// A paragraph whose 10px root font has an 8px ascent and a 2px descent,
/// in a 30px line height, so each line has 10px of half-leading per side.
fn tall(edge: TextBoxEdge, mode: WritingMode, text: &str) -> Paragraph {
    let mut root: ParagraphStyle = style();
    root.writing_mode = mode;
    root.root.text_orientation = TextOrientation::Sideways;
    root.root.line_height = LineHeight::Px(30.0);
    root.root.text_box_edge = edge;
    build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, text);
    })
}

fn lines(p: &Paragraph, width: f32, trim: TextBoxTrim) -> Vec<Line> {
    let options = LineOptions {
        text_box_trim: trim,
        ..Default::default()
    };
    let mut cx = LayoutContext::new();
    let mut token = p.start_token();
    let mut out = Vec::new();
    loop {
        match p.next_line(
            &mut cx,
            token,
            &options,
            &LineConstraint::new(width),
            &AtomicSizes::EMPTY,
        ) {
            LineResult::Line(line) => {
                token = line.break_token();
                out.push(line);
            }
            LineResult::Done => return out,
            _ => panic!("expected a line"),
        }
    }
}

/// Block size and alphabetic baseline of each line.
fn geometry(lines: &[Line]) -> Vec<(f32, f32)> {
    lines
        .iter()
        .map(|line| (line.block_size(), line.baseline(BaselineKind::Alphabetic)))
        .collect()
}

#[test]
fn a_single_line_loses_its_half_leading_on_the_trimmed_sides() {
    let p = tall(TextBoxEdge::default(), WritingMode::HorizontalTb, "ab");
    for (trim, expected) in [
        (TextBoxTrim::None, (30.0, 18.0)),
        (TextBoxTrim::TrimStart, (20.0, 8.0)),
        (TextBoxTrim::TrimEnd, (20.0, 18.0)),
        (TextBoxTrim::TrimBoth, (10.0, 8.0)),
    ] {
        assert_eq!(geometry(&lines(&p, 1000.0, trim)), [expected], "{trim:?}");
    }
}

#[test]
fn only_the_first_and_last_lines_are_trimmed() {
    let p = tall(
        TextBoxEdge::default(),
        WritingMode::HorizontalTb,
        "ab cd ef",
    );
    let lines = lines(&p, 25.0, TextBoxTrim::TrimBoth);
    assert_eq!(geometry(&lines), [(20.0, 8.0), (30.0, 18.0), (20.0, 18.0)]);
}

#[test]
fn the_edge_metrics_set_how_far_each_side_is_trimmed() {
    let alphabetic = TextBoxEdge {
        over: TextEdge::Text,
        under: TextEdge::Alphabetic,
    };
    let p = tall(alphabetic, WritingMode::HorizontalTb, "ab");
    assert_eq!(
        geometry(&lines(&p, 1000.0, TextBoxTrim::TrimBoth)),
        [(8.0, 8.0)]
    );
    let ideographic = TextBoxEdge {
        over: TextEdge::Ideographic,
        under: TextEdge::Ideographic,
    };
    let p = tall(ideographic, WritingMode::HorizontalTb, "ab");
    // The 8:2 ascent and descent already add up to the 10px font size.
    assert_eq!(
        geometry(&lines(&p, 1000.0, TextBoxTrim::TrimBoth)),
        [(10.0, 8.0)]
    );
    for over in [TextEdge::Cap, TextEdge::Ex] {
        let p = tall(
            TextBoxEdge {
                over,
                under: TextEdge::Text,
            },
            WritingMode::HorizontalTb,
            "ab",
        );
        let [(size, baseline)] = geometry(&lines(&p, 1000.0, TextBoxTrim::TrimStart))[..] else {
            panic!("one line")
        };
        assert!(baseline < 8.0 && baseline > 0.0, "{over:?}: {baseline}");
        assert_eq!(size - baseline, 12.0, "{over:?}");
    }
}

#[test]
fn block_start_in_vertical_lr_is_the_line_under_side() {
    let edge = TextBoxEdge {
        over: TextEdge::Text,
        under: TextEdge::Alphabetic,
    };
    let rl = tall(edge, WritingMode::VerticalRl, "ab");
    let lr = tall(edge, WritingMode::VerticalLr, "ab");
    let start = |p: &Paragraph| lines(p, 1000.0, TextBoxTrim::TrimStart)[0].block_size();
    // Sideways Latin keeps the alphabetic baseline: vertical-rl trims the
    // over side's half-leading, vertical-lr the under side down to it.
    assert_eq!(start(&rl), 20.0);
    assert_eq!(start(&lr), 18.0);
}

#[test]
fn an_empty_line_is_not_trimmed() {
    let mut root = style();
    root.root.line_height = LineHeight::Px(30.0);
    let inner = root.root.clone();
    let p = build(&root, |b| {
        b.open_inline(NodeId(2), &inner, InlineEdges::default())
            .close_inline();
    });
    let lines = lines(&p, 1000.0, TextBoxTrim::TrimBoth);
    assert_eq!(geometry(&lines), [(0.0, 18.0)]);
}

#[test]
fn vertical_text_keeps_each_metric_offset_from_its_text_edge() {
    let edge = TextBoxEdge {
        over: TextEdge::Cap,
        under: TextEdge::Alphabetic,
    };
    let mut root = style();
    root.writing_mode = WritingMode::VerticalRl;
    root.root.line_height = LineHeight::Px(30.0);
    root.root.text_box_edge = edge;
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
    });
    let text = TextBoxEdge::default();
    let mut plain = root.clone();
    plain.root.text_box_edge = text;
    let plain = build(&plain, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
    });
    let trimmed = lines(&p, 1000.0, TextBoxTrim::TrimBoth)[0].block_size();
    let full = lines(&plain, 1000.0, TextBoxTrim::TrimBoth)[0].block_size();
    // The cap height and the alphabetic baseline sit inside the text edges.
    assert_eq!((trimmed, full), (6.59375, 10.0));
}

#[test]
fn a_trailing_forced_break_ends_the_last_line() {
    let mut root = style();
    root.root.line_height = LineHeight::Px(30.0);
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
        b.push_forced_break(NodeId(2));
        b.push_text(TextSource::Generated { node: NodeId(3) }, "cd");
        b.push_forced_break(NodeId(4));
        b.push_text(TextSource::Generated { node: NodeId(5) }, "  ");
    });
    let lines = lines(&p, 1000.0, TextBoxTrim::TrimBoth);
    assert_eq!(geometry(&lines), [(20.0, 8.0), (20.0, 18.0)]);
}

#[test]
fn empty_inline_boxes_after_the_last_line_leave_it_last() {
    let mut root = style();
    root.root.line_height = LineHeight::Px(30.0);
    let inner = root.root.clone();
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
        b.push_forced_break(NodeId(2));
        b.open_inline(NodeId(3), &inner, InlineEdges::default())
            .close_inline();
    });
    let lines = lines(&p, 1000.0, TextBoxTrim::TrimEnd);
    assert_eq!(geometry(&lines)[0], (20.0, 18.0));
}

#[test]
fn a_line_that_ends_the_lines_shown_trims_its_block_end() {
    let p = tall(TextBoxEdge::default(), WritingMode::HorizontalTb, "ab cd");
    let mut lines = lines(&p, 25.0, TextBoxTrim::None);
    lines[0].trim_text_box_end();
    assert_eq!(geometry(&lines), [(20.0, 18.0), (30.0, 18.0)]);
    let lr = tall(TextBoxEdge::default(), WritingMode::VerticalLr, "ab");
    let mut line = lines_of(&lr);
    line.trim_text_box_end();
    assert_eq!(line.block_size(), 20.0);
    let mut root = style();
    root.root.line_height = LineHeight::Px(30.0);
    let inner = root.root.clone();
    let empty = build(&root, |b| {
        b.open_inline(NodeId(2), &inner, InlineEdges::default())
            .close_inline();
    });
    let mut line = lines_of(&empty);
    line.trim_text_box_end();
    assert_eq!(line.block_size(), 0.0);
}

fn lines_of(p: &Paragraph) -> Line {
    lines(p, 1000.0, TextBoxTrim::None).remove(0)
}

#[test]
fn the_callers_leading_survives_the_trim() {
    let p = tall(TextBoxEdge::default(), WritingMode::HorizontalTb, "ab");
    let options = LineOptions {
        text_box_trim: TextBoxTrim::TrimStart,
        ..Default::default()
    };
    let mut constraint = LineConstraint::new(1000.0);
    constraint.block_start_leading = 12.0;
    let LineResult::Line(line) = p.next_line(
        &mut LayoutContext::new(),
        p.start_token(),
        &options,
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("expected a line")
    };
    assert_eq!(geometry(&[line]), [(32.0, 20.0)]);
}

#[test]
fn upright_text_centers_the_ideographic_em_box() {
    let mut root = style();
    root.writing_mode = WritingMode::VerticalRl;
    root.root.text_orientation = TextOrientation::Upright;
    root.root.line_height = LineHeight::Px(30.0);
    root.root.text_box_edge = TextBoxEdge {
        over: TextEdge::Ideographic,
        under: TextEdge::Ideographic,
    };
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
    });
    let line = lines(&p, 1000.0, TextBoxTrim::TrimBoth).remove(0);
    assert_eq!(line.block_size(), 10.0);
}

#[test]
fn a_decorated_empty_inline_box_after_a_break_makes_the_last_line() {
    let mut root = style();
    root.root.line_height = LineHeight::Px(30.0);
    let inner = root.root.clone();
    let mut edges = InlineEdges::default();
    edges.padding.inline_start = 2.0;
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
        b.push_forced_break(NodeId(2));
        b.open_inline(NodeId(3), &inner, edges).close_inline();
    });
    let lines = lines(&p, 1000.0, TextBoxTrim::TrimEnd);
    assert_eq!(lines.len(), 2);
    assert_eq!(geometry(&lines)[0], (30.0, 18.0));
}

#[test]
fn trimmed_leading_is_no_longer_reusable_space() {
    let p = tall(TextBoxEdge::default(), WritingMode::HorizontalTb, "ab");
    let space = |line: &Line| {
        let metrics = line.annotation_metrics();
        (metrics.space_over, metrics.space_under)
    };
    for (trim, expected) in [
        (TextBoxTrim::None, (10.0, 10.0)),
        (TextBoxTrim::TrimStart, (0.0, 10.0)),
        (TextBoxTrim::TrimEnd, (10.0, 0.0)),
        (TextBoxTrim::TrimBoth, (0.0, 0.0)),
    ] {
        assert_eq!(space(&lines(&p, 1000.0, trim)[0]), expected, "{trim:?}");
    }
    let mut line = lines_of(&p);
    line.trim_text_box_end();
    assert_eq!(space(&line), (10.0, 0.0));
}

#[test]
fn trimming_does_not_offer_the_callers_leading_as_reusable_space() {
    let p = tall(TextBoxEdge::default(), WritingMode::HorizontalTb, "ab");
    let options = LineOptions {
        text_box_trim: TextBoxTrim::TrimBoth,
        ..Default::default()
    };
    let mut constraint = LineConstraint::new(1000.0);
    constraint.block_start_leading = 12.0;
    let LineResult::Line(mut line) = p.next_line(
        &mut LayoutContext::new(),
        p.start_token(),
        &options,
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("expected a line")
    };
    let space_over = |line: &Line| line.annotation_metrics().space_over;
    assert_eq!(space_over(&line), 0.0);
    line.trim_text_box_end();
    assert_eq!(space_over(&line), 0.0);
}

#[test]
fn out_of_flow_boxes_after_the_last_line_leave_it_last() {
    let mut root = style();
    root.root.line_height = LineHeight::Px(30.0);
    let p = build(&root, |b| {
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab");
        b.push_forced_break(NodeId(2));
        b.push_out_of_flow(NodeId(3), OutOfFlowKind::Absolute);
    });
    let lines = lines(&p, 1000.0, TextBoxTrim::TrimEnd);
    assert_eq!(geometry(&lines)[0], (20.0, 18.0));
}

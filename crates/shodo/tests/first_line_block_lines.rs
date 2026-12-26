use shodo::font::{FontCollection, FontOptions};
use shodo::limits::Limits;
use shodo::node::{NodeId, TextSource};
use shodo::style::{
    InlineStyle, LineHeight, LineOptions, ParagraphStyle, TextIndent, TextWrapStyle,
};
use shodo::{
    AtomicIntrinsics, AtomicSizes, LayoutContext, Line, LineConstraint, LineResult, Paragraph,
    ParagraphBuilder,
};

/// A 10px paragraph whose first line is 20px.
fn style() -> ParagraphStyle {
    let mut s = ParagraphStyle::default();
    s.root.font_size = 10.0;
    s.first_line = Some(InlineStyle {
        font_size: 20.0,
        ..s.root.clone()
    });
    s
}

fn build(style: &ParagraphStyle, input: impl FnOnce(&mut ParagraphBuilder)) -> Paragraph {
    let mut b = ParagraphBuilder::new(style, &Limits::default());
    input(&mut b);
    b.build(
        &mut LayoutContext::new(),
        &FontCollection::with_options(
            &Limits::default(),
            FontOptions {
                system_fonts: false,
                ..Default::default()
            },
        ),
    )
    .unwrap()
}

fn dom(node: u64) -> TextSource {
    TextSource::Dom {
        node: NodeId(node),
        offset: 0,
    }
}

/// A block whose lines are the paragraph's ("aa"), then the paragraph's own
/// text ("bb"). `holds_lines` picks the start that says so.
fn leading_block(style: &ParagraphStyle, holds_lines: bool) -> Paragraph {
    let root = style.root.clone();
    build(style, |b| {
        if holds_lines {
            b.push_block_with_lines(NodeId(5), &root, None);
        } else {
            b.push_block_in_inline_with_strut(NodeId(5), &root);
        }
        b.push_text(dom(1), "aa")
            .push_block_in_inline(NodeId(6))
            .push_text(dom(2), "bb");
    })
}

/// The lines of `p` and the blocks between them, by node.
fn layout(
    p: &Paragraph,
    options: &LineOptions,
    constraint: &LineConstraint<'_>,
) -> (Vec<Line>, Vec<u64>) {
    let mut cx = LayoutContext::new();
    let mut token = p.start_token();
    let (mut lines, mut blocks) = (Vec::new(), Vec::new());
    loop {
        match p.next_line(&mut cx, token, options, constraint, &AtomicSizes::EMPTY) {
            LineResult::Line(line) => {
                token = line.break_token();
                lines.push(line);
            }
            LineResult::BlockInInline { node, token_after } => {
                blocks.push(node.0);
                token = token_after;
            }
            LineResult::Done => return (lines, blocks),
            other => panic!("unexpected {other:?}"),
        }
        assert!(lines.len() + blocks.len() < 16, "no progress");
    }
}

fn sizes(p: &Paragraph, options: &LineOptions) -> Vec<f32> {
    layout(p, options, &LineConstraint::new(500.0))
        .0
        .iter()
        .map(Line::inline_size)
        .collect()
}

#[test]
fn a_leading_block_with_lines_holds_the_first_line() {
    let p = leading_block(&style(), true);
    let (lines, blocks) = layout(&p, &LineOptions::default(), &LineConstraint::new(500.0));
    assert_eq!(blocks, [5, 6]);
    let texts: Vec<_> = lines.iter().map(|l| &p.text()[l.text_range()]).collect();
    assert_eq!(texts, ["aa", "bb"]);
    // The block's line is the first line, set at 20px; the text after the
    // block is not.
    assert_eq!(
        lines.iter().map(Line::inline_size).collect::<Vec<_>>(),
        [40.0, 20.0]
    );
}

#[test]
fn a_leading_block_without_lines_keeps_its_line_ordinary() {
    let p = leading_block(&style(), false);
    assert_eq!(sizes(&p, &LineOptions::default()), [20.0, 20.0]);
}

/// The indent of a line laid out `width` wide: what neither its content nor
/// the space left takes.
fn indent_in(line: &Line, width: f32) -> f32 {
    width - line.inline_size() - line.remaining_inline_size()
}

fn indent(line: &Line) -> f32 {
    indent_in(line, 500.0)
}

#[test]
fn the_first_line_of_a_leading_block_takes_the_first_line_indent() {
    let indented = LineOptions {
        text_indent: TextIndent {
            length: 7.0,
            ..TextIndent::default()
        },
        ..LineOptions::default()
    };
    let lines = layout(
        &leading_block(&style(), true),
        &indented,
        &LineConstraint::new(500.0),
    )
    .0;
    assert_eq!(indent(&lines[0]), 7.0);
    assert_eq!(indent(&lines[1]), 0.0);
    // Without first-line styles the line is still the first line.
    let mut plain = style();
    plain.first_line = None;
    let lines = layout(
        &leading_block(&plain, true),
        &indented,
        &LineConstraint::new(500.0),
    )
    .0;
    assert_eq!(indent(&lines[0]), 7.0);
    assert_eq!(indent(&lines[1]), 0.0);
}

#[test]
fn intrinsic_sizes_measure_the_first_line_inside_a_leading_block() {
    let measure = |holds_lines| {
        leading_block(&style(), holds_lines).intrinsic_sizes(
            &mut LayoutContext::new(),
            &LineOptions::default(),
            &AtomicIntrinsics::EMPTY,
        )
    };
    let (holds, plain) = (measure(true), measure(false));
    assert_eq!((holds.min_content, holds.max_content), (40.0, 40.0));
    assert_eq!((plain.min_content, plain.max_content), (20.0, 20.0));
}

#[test]
fn a_block_with_lines_after_text_does_not_hold_the_first_line() {
    let style = style();
    let root = style.root.clone();
    let p = build(&style, |b| {
        b.push_text(dom(1), "x")
            .push_block_with_lines(NodeId(5), &root, None)
            .push_text(dom(2), "aa")
            .push_block_in_inline(NodeId(6));
    });
    assert_eq!(sizes(&p, &LineOptions::default()), [20.0, 20.0]);
}

#[test]
fn break_plans_start_the_first_line_after_a_leading_block() {
    let style = style();
    let root = style.root.clone();
    let p = build(&style, |b| {
        b.push_block_with_lines(NodeId(5), &root, None)
            .push_text(dom(1), "aa aa aa aa")
            .push_block_in_inline(NodeId(6))
            .push_text(dom(2), "bb bb bb bb");
    });
    for wrap in [TextWrapStyle::Pretty, TextWrapStyle::Balance] {
        let options = LineOptions {
            text_wrap_style: wrap,
            ..LineOptions::default()
        };
        let plan = p.plan_breaks(
            &mut LayoutContext::new(),
            &options,
            130.0,
            &AtomicSizes::EMPTY,
        );
        let mut constraint = LineConstraint::new(130.0);
        constraint.break_plan = Some(&plan);
        let (planned, blocks) = layout(&p, &options, &constraint);
        assert_eq!(blocks, [5, 6], "{wrap:?}");
        let texts: Vec<_> = planned.iter().map(|l| &p.text()[l.text_range()]).collect();
        // The 20px first line fits two words in 130px; later lines four.
        assert_eq!(texts[0].trim_end(), "aa aa", "{wrap:?}");
        assert!(planned.iter().all(|l| l.inline_size() <= 130.0), "{wrap:?}");
        assert!(p.text()[planned.last().unwrap().text_range()].starts_with("bb"));
    }
}

#[test]
fn the_first_line_of_a_leading_block_takes_the_first_line_strut() {
    let mut style = style();
    style.root.line_height = LineHeight::Px(5.0);
    let first = style.first_line.as_mut().unwrap();
    first.line_height = LineHeight::Px(5.0);
    let strut = InlineStyle {
        line_height: LineHeight::Px(30.0),
        ..style.root.clone()
    };
    // The strut on the first line has the line's 20px font, so it sits as
    // the text does.
    let first_strut = InlineStyle {
        font_size: 20.0,
        line_height: LineHeight::Px(5.0),
        ..strut.clone()
    };
    let heights = |first: Option<&InlineStyle>| {
        let p = build(&style, |b| {
            b.push_block_with_lines(NodeId(5), &strut, first)
                .push_text(dom(1), "aa")
                .push_block_in_inline(NodeId(6));
        });
        layout(&p, &LineOptions::default(), &LineConstraint::new(500.0))
            .0
            .iter()
            .map(Line::block_size)
            .collect::<Vec<_>>()
    };
    assert_eq!(heights(Some(&first_strut))[0], 5.0);
    assert_eq!(heights(None)[0], 30.0);
}

#[test]
fn pretty_plans_indent_the_first_line_inside_a_leading_block() {
    let mut plain = style();
    plain.first_line = None;
    let root = plain.root.clone();
    let p = build(&plain, |b| {
        b.push_block_with_lines(NodeId(5), &root, None)
            .push_text(dom(1), "aa aa aa aa aa aa")
            .push_block_in_inline(NodeId(6));
    });
    let options = LineOptions {
        text_wrap_style: TextWrapStyle::Pretty,
        text_indent: TextIndent {
            length: 20.0,
            ..TextIndent::default()
        },
        ..LineOptions::default()
    };
    let plan = p.plan_breaks(
        &mut LayoutContext::new(),
        &options,
        90.0,
        &AtomicSizes::EMPTY,
    );
    let mut constraint = LineConstraint::new(90.0);
    constraint.break_plan = Some(&plan);
    let lines = layout(&p, &options, &constraint).0;
    let texts: Vec<_> = lines.iter().map(|l| &p.text()[l.text_range()]).collect();
    // Greedy breaks give two, three and one words; the plan evens them out
    // with the first line indented.
    assert_eq!(texts, ["aa aa ", "aa aa ", "aa aa"]);
    assert_eq!(indent_in(&lines[0], 90.0), 20.0);
}

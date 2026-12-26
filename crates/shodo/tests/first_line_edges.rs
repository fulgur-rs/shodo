use shodo::font::{FontCollection, FontOptions};
use shodo::limits::{Limits, WarningKind};
use shodo::node::{InlineEdgePercents, InlineEdges, NodeId, Sides, TextSource};
use shodo::style::{InlineStyle, LineOptions, ParagraphStyle};
use shodo::{
    AtomicIntrinsics, AtomicSizes, Fragment, InlineBoxFragment, LayoutContext, Line,
    LineConstraint, LineResult, Paragraph, ParagraphBuilder,
};

fn style() -> ParagraphStyle {
    let mut s = ParagraphStyle::default();
    s.root.font_size = 10.0;
    s
}

fn first_style(style: &ParagraphStyle) -> InlineStyle {
    InlineStyle {
        font_size: 20.0,
        ..style.root.clone()
    }
}

fn fonts() -> FontCollection {
    FontCollection::with_options(
        &Limits::default(),
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    )
}

fn build(style: &ParagraphStyle, input: impl FnOnce(&mut ParagraphBuilder)) -> Paragraph {
    let mut b = ParagraphBuilder::new(style, &Limits::default());
    input(&mut b);
    b.build(&mut LayoutContext::new(), &fonts()).unwrap()
}

fn dom(node: u64) -> TextSource {
    TextSource::Dom {
        node: NodeId(node),
        offset: 0,
    }
}

/// `padding-inline-start: 1em; border-inline-start: 0.5em`, `margin-inline-start: 1em`
/// for a font `size` px high.
fn em_edges(size: f32) -> InlineEdges {
    InlineEdges {
        margin: Sides {
            inline_start: size,
            ..Sides::default()
        },
        border: Sides {
            inline_start: size / 2.0,
            ..Sides::default()
        },
        padding: Sides {
            inline_start: size,
            ..Sides::default()
        },
    }
}

fn lines(p: &Paragraph, width: f32) -> Vec<Line> {
    let mut cx = LayoutContext::new();
    let mut token = p.start_token();
    let mut out = Vec::new();
    while let LineResult::Line(line) = p.next_line(
        &mut cx,
        token,
        &LineOptions::default(),
        &LineConstraint::new(width),
        &AtomicSizes::EMPTY,
    ) {
        token = line.break_token();
        out.push(line);
        assert!(out.len() < 16, "no progress");
    }
    out
}

fn boxes(line: &Line) -> Vec<InlineBoxFragment> {
    line.fragments()
        .filter_map(|f| match f {
            Fragment::InlineBox(b) => Some(b),
            _ => None,
        })
        .collect()
}

/// Two spans with em edges, the second after a forced break, each pushed
/// with its first-line edges.
fn two_spans(style: &ParagraphStyle, set_first: bool) -> Paragraph {
    let first = first_style(style);
    build(style, |b| {
        for (node, text) in [(1, "a"), (3, "b")] {
            b.open_inline_with_first_line(NodeId(node), &style.root, &first, em_edges(10.0));
            if set_first {
                b.set_first_line_edges(em_edges(20.0));
            }
            b.push_text(dom(node + 1), text).close_inline();
            if node == 1 {
                b.push_forced_break(NodeId(9));
            }
        }
    })
}

#[test]
fn first_line_boxes_take_their_first_line_edges() {
    let style = style();
    let p = two_spans(&style, true);
    let ls = lines(&p, 500.0);
    assert_eq!(ls.len(), 2);
    let first = boxes(&ls[0]);
    let second = boxes(&ls[1]);
    // The margin (20px) sits before the border box; border 10px and padding
    // 20px before the content.
    assert_eq!(first[0].rect.inline_start, 20.0);
    assert_eq!(first[0].content_rect.inline_start, 50.0);
    // The second line keeps the ordinary 10px, 5px and 10px.
    assert_eq!(second[0].rect.inline_start, 10.0);
    assert_eq!(second[0].content_rect.inline_start, 25.0);
}

#[test]
fn without_first_line_edges_the_first_line_keeps_the_open_edges() {
    let style = style();
    let p = two_spans(&style, false);
    let ls = lines(&p, 500.0);
    let first = boxes(&ls[0]);
    assert_eq!(first[0].rect.inline_start, 10.0);
    assert_eq!(first[0].content_rect.inline_start, 25.0);
}

#[test]
fn intrinsic_sizes_count_the_first_line_edges_on_the_first_line() {
    let style = style();
    let with = two_spans(&style, true);
    let without = two_spans(&style, false);
    let sizes = |p: &Paragraph| {
        p.intrinsic_sizes(
            &mut LayoutContext::new(),
            &LineOptions::default(),
            &AtomicIntrinsics::EMPTY,
        )
    };
    let (with, without) = (sizes(&with), sizes(&without));
    // The first line's 50px of edges replace its 25px.
    assert_eq!(with.max_content - without.max_content, 25.0);
    assert_eq!(with.min_content - without.min_content, 25.0);
}

#[test]
fn a_box_across_lines_takes_the_first_line_start_and_the_ordinary_end() {
    let style = style();
    let first = first_style(&style);
    let mut normal = em_edges(10.0);
    normal.padding.inline_end = 10.0;
    let mut on_first = em_edges(20.0);
    on_first.padding.inline_end = 20.0;
    let p = build(&style, |b| {
        b.open_inline_with_first_line(NodeId(1), &style.root, &first, normal)
            .set_first_line_edges(on_first)
            .push_text(dom(2), "a")
            .push_forced_break(NodeId(9))
            .push_text(dom(3), "b")
            .close_inline();
    });
    let ls = lines(&p, 500.0);
    let first = boxes(&ls[0]);
    let second = boxes(&ls[1]);
    assert!(first[0].has_start_edge && !first[0].has_end_edge);
    assert_eq!(first[0].content_rect.inline_start, 50.0);
    assert!(!second[0].has_start_edge && second[0].has_end_edge);
    // The 10px glyph and the ordinary 10px end padding.
    assert_eq!(second[0].rect.inline_size, 20.0);
}

#[test]
fn first_line_edges_resolve_with_the_box_percentages() {
    let style = style();
    let first = first_style(&style);
    let percents = InlineEdgePercents {
        padding: Sides {
            inline_start: 0.1,
            ..Sides::default()
        },
        ..InlineEdgePercents::default()
    };
    let p = build(&style, |b| {
        b.open_inline_with_first_line(NodeId(1), &style.root, &first, em_edges(10.0))
            .set_inline_edge_percents(percents)
            .set_first_line_edges(em_edges(20.0))
            .push_text(dom(2), "a")
            .close_inline();
    });
    let p = p
        .with_edge_basis(100.0, &mut LayoutContext::new(), &fonts())
        .unwrap();
    let ls = lines(&p, 500.0);
    // 20px margin, 10px border, 20px + 10% of 100px padding.
    assert_eq!(boxes(&ls[0])[0].content_rect.inline_start, 60.0);
}

#[test]
fn first_line_edges_alone_activate_first_line_layout() {
    let style = style();
    let p = build(&style, |b| {
        b.open_inline(NodeId(1), &style.root, em_edges(10.0))
            .set_first_line_edges(em_edges(20.0))
            .push_text(dom(2), "a")
            .close_inline();
    });
    let ls = lines(&p, 500.0);
    assert_eq!(boxes(&ls[0])[0].content_rect.inline_start, 50.0);
}

#[test]
fn first_line_edges_without_an_open_inline_are_ignored_with_a_warning() {
    let style = style();
    let p = build(&style, |b| {
        b.push_text(dom(1), "a")
            .set_first_line_edges(em_edges(20.0));
    });
    assert!(
        p.warnings()
            .iter()
            .any(|w| w.kind == WarningKind::UnbalancedInline)
    );
    assert_eq!(lines(&p, 500.0).len(), 1);
}

#[test]
fn non_finite_first_line_edges_become_zero_with_a_warning() {
    let style = style();
    let mut bad = em_edges(20.0);
    bad.padding.inline_start = f32::NAN;
    let p = build(&style, |b| {
        b.open_inline(NodeId(1), &style.root, em_edges(10.0))
            .set_first_line_edges(bad)
            .push_text(dom(2), "a")
            .close_inline();
    });
    assert!(
        p.warnings().iter().any(|w| w.message.contains("padding")),
        "{:?}",
        p.warnings()
    );
    let ls = lines(&p, 500.0);
    assert_eq!(boxes(&ls[0])[0].content_rect.inline_start, 30.0);
}

#[test]
fn first_line_edges_count_as_an_item() {
    let style = style();
    let limits = Limits {
        max_items: Some(2),
        ..Limits::default()
    };
    let attempt = |set_first: bool| {
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.open_inline(NodeId(1), &style.root, em_edges(10.0));
        if set_first {
            // A second call for the same box replaces the first.
            b.set_first_line_edges(em_edges(20.0))
                .set_first_line_edges(em_edges(20.0));
        }
        b.push_text(dom(2), "a");
        b.error().map(|error| error.kind)
    };
    assert_eq!(attempt(false), None);
    assert_eq!(attempt(true), Some(shodo::limits::LimitKind::Items));
}

#[test]
fn first_line_edges_past_the_item_limit_fail_the_build() {
    let style = style();
    let limits = Limits {
        max_items: Some(1),
        ..Limits::default()
    };
    let mut b = ParagraphBuilder::new(&style, &limits);
    b.open_inline(NodeId(1), &style.root, em_edges(10.0));
    b.set_first_line_edges(em_edges(20.0));
    assert_eq!(
        b.error().map(|error| error.kind),
        Some(shodo::limits::LimitKind::Items)
    );
    // Later calls leave the failed build as it is.
    b.set_first_line_edges(em_edges(30.0));
    assert_eq!(
        b.error().map(|error| error.kind),
        Some(shodo::limits::LimitKind::Items)
    );
}

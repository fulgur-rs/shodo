//! Public layout regressions at boundaries where text and unit indices differ.
use shodo::geometry::WritingMode;
use shodo::limits::Limits;
use shodo::node::{InlineEdges, NodeId, TextSource};
use shodo::style::{
    InlineStyle, LineOptions, ParagraphStyle, TextCombineUpright, TextEmphasis, TextEmphasisShape,
};
use shodo::{
    AtomicSizes, LayoutContext, ParagraphBuilder, Ruby, RubyAlign, RubyAnnotation, RubyBase,
    RubyContent, RubyLevel, RubySpan, RubyVisibility,
};

fn text(b: &mut ParagraphBuilder, n: u64, s: &str) {
    b.push_text(
        TextSource::Dom {
            node: NodeId(n),
            offset: 0,
        },
        s,
    );
}

fn base(s: &InlineStyle, parts: &[&str]) -> RubyBase {
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: s.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    for x in parts {
        text(&mut b, 50, x);
    }
    RubyBase {
        node: NodeId(60),
        content: RubyContent::from_builder(b),
        align: RubyAlign::SpaceAround,
    }
}

fn check_lines(b: ParagraphBuilder, combinations: usize, readings: usize) {
    let f = shodo_fixtures::load_emoji_fonts(&Limits::default())
        .unwrap()
        .base
        .collection;
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &f).unwrap();
    for w in [0.0, 1.0, 20.0] {
        let lines = p.break_all(&mut cx, &LineOptions::default(), w, &AtomicSizes::EMPTY);
        assert!(!lines.is_empty());
        for line in &lines {
            let rect = line.overflow_rect();
            assert!(rect.inline_size.is_finite() && rect.block_size.is_finite());
        }
        assert_eq!(
            lines.iter().flat_map(|l| l.text_combinations()).count(),
            combinations
        );
        assert_eq!(
            lines.iter().flat_map(|l| l.ruby_annotations()).count(),
            readings
        );
    }
}

#[test]
fn combined_ruby_after_bidi_control() {
    let ps = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(&ps, &Limits::default());
    text(&mut b, 1, " İ  ");
    text(&mut b, 2, "\u{2069}       ");
    let c = InlineStyle {
        text_combine_upright: TextCombineUpright::All,
        ..Default::default()
    };
    b.push_ruby(
        NodeId(3),
        &c,
        Ruby::new(vec![base(&c, &["🇯🇵🇫🇷"])], vec![]).unwrap(),
    );
    check_lines(b, 1, 0);
}

#[test]
fn first_line_ruby_with_collapsed_bases() {
    collapsed_bases(vec![]);
}

#[test]
fn unmatched_first_line_edges_keep_the_whole_reading() {
    collapsed_bases(vec![RubyLevel {
        annotations: vec![RubyAnnotation {
            node: NodeId(90),
            content: RubyContent::text(
                TextSource::Generated { node: NodeId(91) },
                "abc",
                &InlineStyle::default(),
                &Limits::default(),
            ),
            span: RubySpan::All,
            visibility: RubyVisibility::Visible,
        }],
        style: Default::default(),
    }]);
}

fn collapsed_bases(levels: Vec<RubyLevel>) {
    let readings = levels.len();
    let ps = ParagraphStyle::default();
    let d = InlineStyle::default();
    let mut b = ParagraphBuilder::new(&ps, &Limits::default());
    text(&mut b, 1, " ");
    text(&mut b, 2, "\u{fffc}");
    b.push_ruby_with_first_line(
        NodeId(3),
        &d,
        &d,
        Ruby::new(
            vec![
                base(&d, &[]),
                base(&d, &[]),
                base(&d, &[]),
                base(&d, &[" ", " ", " ", " "]),
            ],
            levels,
        )
        .unwrap(),
    );
    text(&mut b, 4, "\u{fe0f}\r\n     ");
    check_lines(b, 0, readings);
}

#[test]
fn emphasis_on_isolate_without_glyphs() {
    let ps = ParagraphStyle::default();
    let mut b = ParagraphBuilder::new(&ps, &Limits::default());
    let e = InlineStyle {
        text_emphasis: Some(TextEmphasis {
            shape: TextEmphasisShape::Dot,
            filled: true,
            position: Default::default(),
        }),
        ..Default::default()
    };
    b.open_inline(NodeId(1), &e, InlineEdges::default());
    text(&mut b, 2, "\u{2067}");
    check_lines(b, 0, 0);
}

//! Real-font ruby geometry: literal advances, positions and neighbor clearance.
use shodo::geometry::WritingMode;
use shodo::limits::Limits;
use shodo::node::{NodeId, TextSource};
use shodo::style::{FontFamily, InlineStyle, LineHeight, ParagraphStyle};
use shodo::{
    AtomicSize, AtomicSizes, Fragment, LayoutContext, Line, LineConstraint, LineResult,
    ParagraphBuilder, Ruby, RubyAlign, RubyAnnotation, RubyBase, RubyContent, RubyLevel,
    RubyOverhang, RubyPosition, RubySpan, RubyStyle, RubyVisibility,
};
use shodo_fixtures::load_fonts;

/// Normal line height of an upright 12px reading in the CJK fixture: its
/// hhea height, 1.448em, in 1/64px. Chromium 158 gives the same reading a
/// 17px line with whole-pixel metrics.
const READING: f32 = 17.390625;

fn style(size: f32) -> InlineStyle {
    InlineStyle {
        font_size: size,
        font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
        ..Default::default()
    }
}
fn content(node: u64, text: &str, size: f32) -> RubyContent {
    RubyContent::text(
        TextSource::Dom {
            node: NodeId(node),
            offset: 40,
        },
        text,
        &style(size),
        &Limits::default(),
    )
}
fn pair(base: &str, reading: &str, base_align: RubyAlign, ruby_style: RubyStyle) -> Ruby {
    Ruby::new(
        vec![RubyBase {
            node: NodeId(10),
            content: content(10, base, 24.0),
            align: base_align,
        }],
        vec![RubyLevel {
            annotations: vec![RubyAnnotation {
                node: NodeId(20),
                content: content(20, reading, 12.0),
                span: RubySpan::All,
                visibility: RubyVisibility::Visible,
            }],
            style: ruby_style,
        }],
    )
    .unwrap()
}
fn layout(builder: ParagraphBuilder, atomics: &AtomicSizes) -> Line {
    let fonts = load_fonts(&Limits::default()).unwrap();
    let p = builder
        .build(&mut LayoutContext::new(), &fonts.collection)
        .unwrap();
    let LineResult::Line(line) = p.next_line(
        &mut LayoutContext::new(),
        p.start_token(),
        &Default::default(),
        &LineConstraint::new(1000.0),
        atomics,
    ) else {
        panic!("real ruby line")
    };
    line
}
fn glyph_positions(line: &Line) -> Vec<f32> {
    line.fragments()
        .filter_map(|f| match f {
            Fragment::GlyphRun(r) => Some(r),
            _ => None,
        })
        .flat_map(|r| r.glyphs().map(|g| g.inline_position))
        .collect()
}

#[test]
fn all_ruby_alignments_keep_actual_base_and_reading_advances() {
    for (align, base_positions, reading_positions) in [
        (RubyAlign::Start, vec![0.0, 24.0], vec![0.0, 12.0]),
        (RubyAlign::Center, vec![12.0, 36.0], vec![24.0, 36.0]),
        (RubyAlign::SpaceBetween, vec![0.0, 48.0], vec![0.0, 60.0]),
        (RubyAlign::SpaceAround, vec![6.0, 42.0], vec![12.0, 48.0]),
    ] {
        let ruby_style = RubyStyle {
            align,
            overhang: RubyOverhang::None,
            ..Default::default()
        };
        // Six12px reading glyphs reserve72px for two24px base glyphs.
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            pair("日本", "にほんにほん", align, ruby_style),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(line.inline_size(), 72.0);
        assert_eq!(glyph_positions(&line), base_positions);
        let carets = shodo::hit::LineLayout::new(std::slice::from_ref(&line));
        let source = line.text().find("日本").unwrap() as u32;
        for (offset, want) in [source, source + 3].into_iter().zip(&base_positions) {
            let caret = carets
                .caret(shodo::hit::TextPosition {
                    line: 0,
                    offset,
                    affinity: shodo::mapping::Affinity::Downstream,
                })
                .unwrap();
            assert_eq!(
                caret.rect.inline_start, *want,
                "{align:?} actual base caret"
            );
        }

        let end_caret = carets
            .caret(shodo::hit::TextPosition {
                line: 0,
                offset: source + 6,
                affinity: shodo::mapping::Affinity::Upstream,
            })
            .unwrap();
        assert_eq!(
            end_caret.rect.inline_start,
            base_positions[1] + 24.0,
            "{align:?} base end"
        );

        for run in line.fragments().filter_map(|f| match f {
            Fragment::GlyphRun(r) => Some(r),
            _ => None,
        }) {
            assert!(run.clusters().all(|c| c.shaping_advance == 24.0));
            assert_eq!(run.font_size(), 24.0);
        }
        // Three24px base glyphs reserve72px for two12px reading glyphs.
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            pair("日本語", "にほ", align, ruby_style),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        let reading = line.ruby_annotations().next().unwrap();
        assert_eq!(reading.line().inline_size(), 72.0);
        assert_eq!(glyph_positions(reading.line()), reading_positions);
        let carets = shodo::hit::LineLayout::new(std::slice::from_ref(reading.line()));
        let source = reading.line().text().find("にほ").unwrap() as u32;
        for (offset, affinity, want) in [
            (
                source,
                shodo::mapping::Affinity::Downstream,
                reading_positions[0],
            ),
            (
                source + 3,
                shodo::mapping::Affinity::Downstream,
                reading_positions[1],
            ),
            (
                source + 6,
                shodo::mapping::Affinity::Upstream,
                reading_positions[1] + 12.0,
            ),
        ] {
            let caret = carets
                .caret(shodo::hit::TextPosition {
                    line: 0,
                    offset,
                    affinity,
                })
                .unwrap();
            assert_eq!(
                caret.rect.inline_start, want,
                "{align:?} retained reading caret"
            );
        }
        for run in reading.line().fragments().filter_map(|f| match f {
            Fragment::GlyphRun(r) => Some(r),
            _ => None,
        }) {
            assert!(run.clusters().all(|c| c.shaping_advance == 12.0));
            assert_eq!(run.font_size(), 12.0);
        }
    }
}

#[test]
fn vertical_ruby_positions_use_line_over_and_line_under() {
    // The reading's 12px em box stacks against the base's 24px em box; the
    // base keeps its normal leading (10.75px around its em box) and the
    // reading line's own leading lies outside the line, as in Chromium,
    // which gives this line 41.5px with whole-pixel metrics.
    for (mode, position, block, baseline, block_origin) in [
        (
            WritingMode::VerticalRl,
            RubyPosition::Over,
            41.390625,
            24.0,
            -2.6875,
        ),
        (
            WritingMode::VerticalRl,
            RubyPosition::Under,
            41.375,
            17.375,
            26.6875,
        ),
        (
            WritingMode::VerticalRl,
            RubyPosition::InterCharacter,
            41.390625,
            24.0,
            -2.6875,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Over,
            41.390625,
            17.390625,
            26.6875,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Under,
            41.390625,
            24.0,
            -2.703125,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::InterCharacter,
            41.390625,
            17.390625,
            26.6875,
        ),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            pair(
                "日",
                "に",
                RubyAlign::default(),
                RubyStyle {
                    position,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            ),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(line.block_size(), block, "{mode:?}/{position:?}");
        assert_eq!(line.metrics().baseline, baseline, "{mode:?}/{position:?}");
        let reading = line.ruby_annotations().next().unwrap();
        assert_eq!(reading.origin().1, block_origin, "{mode:?}/{position:?}");
        let t = reading.transform();
        assert_eq!(
            (
                t.inline_inline,
                t.inline_block,
                t.block_inline,
                t.block_block
            ),
            (1.0, 0.0, 0.0, 1.0)
        );
        assert_eq!(reading.line().block_size(), READING);
    }
}

#[test]
fn over_and_under_stacks_fit_in_the_leading_without_overlap_on_repeat() {
    let base_style = style(20.0);
    let container_style = InlineStyle {
        line_height: LineHeight::Px(50.0),
        ..base_style.clone()
    };
    let ruby = Ruby::new(
        vec![RubyBase {
            node: NodeId(10),
            content: content(10, "日", 20.0),
            align: RubyAlign::default(),
        }],
        [RubyPosition::Over, RubyPosition::Under]
            .into_iter()
            .enumerate()
            .map(|(i, position)| RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(20 + i as u64),
                    content: content(20 + i as u64, "に", 10.0),
                    span: RubySpan::All,
                    visibility: RubyVisibility::Visible,
                }],
                style: RubyStyle {
                    position,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            })
            .collect(),
    )
    .unwrap();
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: container_style.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    b.push_ruby(NodeId(8), &container_style, ruby);
    let line = layout(b, &AtomicSizes::EMPTY);
    // Both readings' em boxes stay inside the 50px leaded box (29px over
    // and 14px under the baseline against 33.69px and 16.28px of room), so
    // the line keeps its line-height.
    assert_eq!(line.block_size(), 50.0);
    let over = line.ruby_annotations().find(|a| a.level() == 0).unwrap();
    let under = line.ruby_annotations().find(|a| a.level() == 1).unwrap();
    // The readings' baselines sit 18+2px over and 3+9px under the 33.71875px
    // baseline; their 11.59375px ascents place the line boxes.
    assert_eq!(line.metrics().baseline, 33.71875);
    assert_eq!(over.origin().1, 2.125);
    assert_eq!(under.origin().1, 34.125);
    assert!(
        under.origin().1 + under.line().block_size() <= line.block_size() + over.origin().1,
        "identical repeated line stacks do not overlap"
    );
}

#[test]
fn safe_overhang_uses_plain_neighbors_and_rejects_blockers_and_line_edges() {
    for (neighbor, overhang, want) in [
        ("plain", RubyOverhang::None, 84.0),
        ("atomic", RubyOverhang::Auto, 84.0),
        ("ruby", RubyOverhang::Auto, 84.0),
        ("tall", RubyOverhang::Auto, 132.0),
        ("edge", RubyOverhang::Auto, 36.0),
        ("plain", RubyOverhang::Auto, 72.0),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        let mut atomics = AtomicSizes::new();
        let neighbor_ruby = pair(
            "本",
            "ほ",
            RubyAlign::default(),
            RubyStyle {
                overhang: RubyOverhang::None,
                ..Default::default()
            },
        );
        for (index, node) in [(0, 1), (1, 2)] {
            match neighbor {
                "plain" => {
                    b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
                }
                "atomic" => {
                    b.push_atomic(NodeId(node), &style(24.0), Default::default());
                    atomics.insert(
                        NodeId(node),
                        AtomicSize {
                            inline_size: 24.0,
                            block_size: 24.0,
                            ..Default::default()
                        },
                    );
                }
                "ruby" => {
                    b.push_ruby(NodeId(100 + node), &style(24.0), neighbor_ruby.clone());
                }
                "tall" => {
                    b.open_inline(NodeId(200 + node), &style(48.0), Default::default());
                    b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
                    b.close_inline();
                }
                "edge" => {}
                _ => unreachable!(),
            }
            if index == 0 {
                b.push_ruby(
                    NodeId(8),
                    &style(24.0),
                    pair(
                        "日",
                        "にほん",
                        RubyAlign::default(),
                        RubyStyle {
                            overhang,
                            ..Default::default()
                        },
                    ),
                );
            }
        }
        let line = layout(b, &atomics);
        assert_eq!(line.inline_size(), want, "{neighbor}/{overhang:?}");
        if neighbor == "plain" && overhang == RubyOverhang::Auto {
            let reading = line
                .ruby_annotations()
                .find(|a| a.container() == NodeId(8))
                .unwrap();
            assert_eq!(
                reading.origin().0,
                18.0,
                "half-ic6px may hang over each24px plain neighbor"
            );
            assert_eq!(reading.line().inline_size(), 36.0);
            assert_eq!(glyph_positions(&line), [0.0, 24.0, 48.0]);
        }
    }
}

#[test]
fn overhang_agrees_with_intrinsics_plans_and_width_retries_on_the_actual_line() {
    let fonts = load_fonts(&Limits::default()).unwrap();
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: style(24.0),
            ..Default::default()
        },
        &Limits::default(),
    );
    b.push_text(TextSource::Generated { node: NodeId(1) }, "日");
    b.push_ruby(
        NodeId(8),
        &style(24.0),
        pair("日", "にほん", RubyAlign::default(), RubyStyle::default()),
    );
    b.push_text(TextSource::Generated { node: NodeId(2) }, "日");
    let p = b
        .build(&mut LayoutContext::new(), &fonts.collection)
        .unwrap();
    let intrinsic = p.intrinsic_sizes(
        &mut LayoutContext::new(),
        &Default::default(),
        &Default::default(),
    );
    assert_eq!(intrinsic.max_content, 72.0);
    assert_eq!(
        intrinsic.min_content, 36.0,
        "an isolated ruby has no neighboring text to overhang"
    );
    let mut cx = LayoutContext::new();
    for (width, want, count, reading_origin) in [
        (70.0, 54.0, 2, 18.0),
        (72.0, 72.0, 3, 18.0),
        (70.0, 54.0, 2, 18.0),
    ] {
        let LineResult::Line(line) = p.next_line(
            &mut cx,
            p.start_token(),
            &Default::default(),
            &LineConstraint::new(width),
            &AtomicSizes::EMPTY,
        ) else {
            panic!("retry actual ruby edge")
        };
        assert_eq!(line.inline_size(), want);
        assert_eq!(glyph_positions(&line).len(), count);
        let reading = line.ruby_annotations().next().unwrap();
        assert_eq!(reading.origin().0, reading_origin);
        assert_eq!(reading.line().inline_size(), 36.0);
    }
    for wrap in [
        shodo::style::TextWrapStyle::Balance,
        shodo::style::TextWrapStyle::Pretty,
    ] {
        let options = shodo::style::LineOptions {
            text_wrap_style: wrap,
            ..Default::default()
        };
        let plan = p.plan_breaks(&mut cx, &options, 72.0, &AtomicSizes::EMPTY);
        let mut constraint = LineConstraint::new(72.0);
        constraint.break_plan = Some(&plan);
        let LineResult::Line(line) = p.next_line(
            &mut cx,
            p.start_token(),
            &options,
            &constraint,
            &AtomicSizes::EMPTY,
        ) else {
            panic!("planned actual neighbors")
        };
        assert_eq!(line.inline_size(), 72.0);
        assert_eq!(glyph_positions(&line), [0.0, 24.0, 48.0]);
        assert!(matches!(
            p.next_line(
                &mut cx,
                line.break_token(),
                &options,
                &constraint,
                &AtomicSizes::EMPTY
            ),
            LineResult::Done
        ));
    }
}

#[test]
fn overhang_clearance_uses_the_annotation_side_after_neighbor_displacement() {
    for (position, shift, want) in [
        (RubyPosition::Over, 24.0, 84.0),
        (RubyPosition::Under, -24.0, 84.0),
        (RubyPosition::Over, -24.0, 72.0),
        (RubyPosition::Under, 24.0, 72.0),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        for (i, node) in [(0, 1), (1, 2)] {
            b.open_inline(
                NodeId(100 + node),
                &InlineStyle {
                    vertical_align: shodo::style::VerticalAlign::Length(shift),
                    ..style(24.0)
                },
                Default::default(),
            );
            b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
            b.close_inline();
            if i == 0 {
                b.push_ruby(
                    NodeId(8),
                    &style(24.0),
                    pair(
                        "日",
                        "にほん",
                        RubyAlign::default(),
                        RubyStyle {
                            position,
                            ..Default::default()
                        },
                    ),
                );
            }
        }
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(
            line.inline_size(),
            want,
            "{position:?}, displaced neighbor {shift}"
        );
    }
}

#[test]
fn overhang_clearance_includes_neighbor_block_padding_and_borders() {
    for (position, start, end, want) in [
        (RubyPosition::Over, 20.0, 0.0, 84.0),
        (RubyPosition::Under, 0.0, 20.0, 84.0),
        (RubyPosition::Over, 0.0, 20.0, 72.0),
        (RubyPosition::Under, 20.0, 0.0, 72.0),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        for (i, node) in [(0, 1), (1, 2)] {
            // The outer box has no inline edge. Its block edge still occupies
            // the annotation track, even through a transparent inner box.
            b.open_inline(
                NodeId(100 + node),
                &style(24.0),
                shodo::node::InlineEdges {
                    padding: shodo::node::Sides {
                        block_start: start,
                        ..Default::default()
                    },
                    border: shodo::node::Sides {
                        block_end: end,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            b.open_inline(NodeId(200 + node), &style(24.0), Default::default());
            b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
            b.close_inline();
            b.close_inline();
            if i == 0 {
                b.push_ruby(
                    NodeId(8),
                    &style(24.0),
                    pair(
                        "日",
                        "にほん",
                        RubyAlign::default(),
                        RubyStyle {
                            position,
                            ..Default::default()
                        },
                    ),
                );
            }
        }
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(
            line.inline_size(),
            want,
            "{position:?}, block edges {start}/{end}"
        );
    }
}

#[test]
fn alternate_levels_stack_on_literal_physical_sides_in_both_vertical_modes() {
    for (mode, position, origins, physical_x) in [
        (
            WritingMode::VerticalRl,
            RubyPosition::Alternate,
            [12.0, 48.0, 0.0],
            [36.0, 0.0, 48.0],
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Alternate,
            [36.0, 0.0, 48.0],
            [36.0, 0.0, 48.0],
        ),
        (
            WritingMode::VerticalRl,
            RubyPosition::AlternateUnder,
            [36.0, 0.0, 48.0],
            [12.0, 48.0, 0.0],
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::AlternateUnder,
            [12.0, 48.0, 0.0],
            [12.0, 48.0, 0.0],
        ),
    ] {
        let ruby = Ruby::new(
            vec![RubyBase {
                node: NodeId(10),
                content: content(10, "日", 24.0),
                align: RubyAlign::default(),
            }],
            ["に", "ほ", "ん"]
                .into_iter()
                .enumerate()
                .map(|(i, reading)| RubyLevel {
                    annotations: vec![RubyAnnotation {
                        node: NodeId(20 + i as u64),
                        content: content(20 + i as u64, reading, 12.0),
                        span: RubySpan::All,
                        visibility: RubyVisibility::Visible,
                    }],
                    style: RubyStyle {
                        position,
                        overhang: RubyOverhang::None,
                        ..Default::default()
                    },
                })
                .collect(),
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(NodeId(8), &style(24.0), ruby);
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(line.block_size(), 60.0);
        let converter = shodo::geometry::PhysicalConverter::new(
            mode,
            shodo::geometry::Direction::Ltr,
            shodo::geometry::PhysicalSize {
                width: 60.0,
                height: line.inline_size(),
            },
        );
        for (i, annotation) in line.ruby_annotations().enumerate() {
            // Each reading's 12px em box stacks; its line's leading, half of
            // `READING - 12` on each side, lies outside the em box.
            assert_eq!(annotation.line().block_size(), READING);
            let em_start = annotation.origin().1 + (READING - 12.0) / 2.0;
            assert!(
                (em_start - origins[i]).abs() <= 1.0 / 64.0,
                "{mode:?}/{position:?}/level{i}: {em_start}"
            );
            let rect = converter.rect(shodo::geometry::LogicalRect {
                inline_start: annotation.origin().0,
                block_start: em_start,
                inline_size: annotation.line().inline_size(),
                block_size: 12.0,
            });
            assert!(
                (rect.x - physical_x[i]).abs() <= 1.0 / 64.0,
                "physical {mode:?}/{position:?}/level{i}: {}",
                rect.x
            );
        }
    }
}

#[test]
fn overhang_checks_the_visual_neighbor_inside_an_opposing_bidi_box() {
    for (bidi, origin) in [
        (shodo::style::UnicodeBidi::BidiOverride, 72.0),
        (shodo::style::UnicodeBidi::IsolateOverride, 72.0),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.open_inline(
            NodeId(100),
            &InlineStyle {
                direction: shodo::geometry::Direction::Rtl,
                unicode_bidi: bidi,
                ..style(24.0)
            },
            Default::default(),
        );
        b.open_inline(NodeId(101), &style(48.0), Default::default());
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日");
        b.close_inline();
        b.push_text(TextSource::Generated { node: NodeId(2) }, "本");
        b.close_inline();
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            pair("語", "にほん", RubyAlign::default(), RubyStyle::default()),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(
            line.inline_size(),
            108.0,
            "{bidi:?}: the48px glyph is the actual visual neighbor, so no6px hang is safe"
        );
        let reading = line.ruby_annotations().next().unwrap();
        // The ruby is an isolate, a neutral at the paragraph level after the
        // override (or isolate-override) box ends, so it stays after that
        // box in both cases (as in Chromium).
        assert_eq!(reading.origin().0, origin, "{bidi:?}");
    }
}

#[test]
fn nested_vertical_ruby_metrics_and_block_size_retries_use_all_annotation_levels() {
    let fonts = load_fonts(&Limits::default()).unwrap();
    for (mode, inner_origin, outer_origin) in [
        // The base's normal leading (5.375px each side of its 24px em box)
        // lies under it: on the left in vertical-lr.
        (WritingMode::VerticalRl, 12.0, 0.0),
        (WritingMode::VerticalLr, 29.375, 41.375),
    ] {
        let mut base = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        base.push_ruby(
            NodeId(81),
            &style(24.0),
            pair(
                "日",
                "に",
                RubyAlign::default(),
                RubyStyle {
                    position: RubyPosition::Over,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            ),
        );
        let ruby = Ruby::new(
            vec![RubyBase {
                node: NodeId(10),
                content: RubyContent::from_builder(base),
                align: RubyAlign::default(),
            }],
            vec![RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(30),
                    content: content(30, "ほ", 12.0),
                    span: RubySpan::All,
                    visibility: RubyVisibility::Visible,
                }],
                style: RubyStyle {
                    position: RubyPosition::Over,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(NodeId(8), &style(24.0), ruby);
        let p = b
            .build(&mut LayoutContext::new(), &fonts.collection)
            .unwrap();
        let mut cx = LayoutContext::new();
        let mut constraint = LineConstraint::new(1000.0);
        constraint.max_block_size = Some(53.375);
        for _ in 0..2 {
            let LineResult::BlockSizeExceeded { needed_block_size } = p.next_line(
                &mut cx,
                p.start_token(),
                &Default::default(),
                &constraint,
                &AtomicSizes::EMPTY,
            ) else {
                panic!("both levels must fit before accepting")
            };
            assert_eq!(needed_block_size, 53.390625);
        }
        constraint.max_block_size = Some(53.390625);
        let LineResult::Line(line) = p.next_line(
            &mut cx,
            p.start_token(),
            &Default::default(),
            &constraint,
            &AtomicSizes::EMPTY,
        ) else {
            panic!("retry exact nested height")
        };
        assert_eq!(line.block_size(), 53.390625);
        assert_eq!(line.ruby_annotations().len(), 2);
        let inner = line
            .ruby_annotations()
            .find(|a| a.container() == NodeId(81))
            .unwrap();
        let outer = line
            .ruby_annotations()
            .find(|a| a.container() == NodeId(8))
            .unwrap();
        // Compare the readings' 12px em boxes; their lines' leading lies
        // outside them.
        let em_start =
            |a: &shodo::RubyAnnotationView<'_>| a.origin().1 + (a.line().block_size() - 12.0) / 2.0;
        assert!((em_start(&inner) - inner_origin).abs() <= 1.0 / 64.0);
        assert!((em_start(&outer) - outer_origin).abs() <= 1.0 / 64.0);
        assert_eq!(inner.line().block_size(), READING);
        assert_eq!(outer.line().block_size(), READING);
        let overflow = line.overflow_rect();
        for annotation in [inner, outer] {
            let child = annotation.line().overflow_rect();
            assert!(overflow.block_start <= annotation.origin().1 + child.block_start);
            assert!(
                overflow.block_start + overflow.block_size
                    >= annotation.origin().1 + child.block_start + child.block_size
            );
        }
        assert!(matches!(
            p.next_line(
                &mut cx,
                line.break_token(),
                &Default::default(),
                &constraint,
                &AtomicSizes::EMPTY
            ),
            LineResult::Done
        ));
    }
}

#[test]
fn nested_overhang_clearance_uses_the_complete_inner_ruby_area() {
    for (mode, position, want) in [
        (WritingMode::VerticalRl, RubyPosition::Under, 144.0),
        (WritingMode::VerticalLr, RubyPosition::Under, 144.0),
        (WritingMode::VerticalRl, RubyPosition::Over, 132.0),
        (WritingMode::VerticalLr, RubyPosition::Over, 132.0),
    ] {
        let mut base = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        base.push_ruby(
            NodeId(81),
            &style(24.0),
            pair(
                "日",
                "に",
                RubyAlign::default(),
                RubyStyle {
                    position: RubyPosition::Over,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            ),
        );
        let ruby = Ruby::new(
            vec![RubyBase {
                node: NodeId(10),
                content: RubyContent::from_builder(base),
                align: RubyAlign::default(),
            }],
            vec![RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(30),
                    content: content(30, "ほほほほほほ", 12.0),
                    span: RubySpan::All,
                    visibility: RubyVisibility::Visible,
                }],
                style: RubyStyle {
                    position,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        for (i, node) in [(0, 1), (1, 2)] {
            b.open_inline(NodeId(100 + node), &style(36.0), Default::default());
            b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
            b.close_inline();
            if i == 0 {
                b.push_ruby(NodeId(8), &style(24.0), ruby.clone());
            }
        }
        let line = layout(b, &AtomicSizes::EMPTY);
        // The inner12px Over track clears the36px neighboring font content
        // for an outer Over annotation. It provides no extra Under clearance.
        assert_eq!(line.inline_size(), want, "{mode:?}/{position:?}");
        assert_eq!(line.ruby_annotations().len(), 2);
    }
}

#[test]
fn top_bottom_neighbors_use_the_selected_line_clearance_for_auto_overhang() {
    use shodo::style::VerticalAlign;
    // A60px strut moves a24px Top neighbor toward line-over and a Bottom
    // neighbor toward line-under. Only the opposite annotation side clears.
    for mode in [
        WritingMode::HorizontalTb,
        WritingMode::VerticalRl,
        WritingMode::VerticalLr,
    ] {
        for (alignment, position, want) in [
            (VerticalAlign::Top, RubyPosition::Over, 84.0),
            (VerticalAlign::Top, RubyPosition::Under, 72.0),
            (VerticalAlign::Bottom, RubyPosition::Over, 72.0),
            (VerticalAlign::Bottom, RubyPosition::Under, 84.0),
        ] {
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    writing_mode: mode,
                    root: InlineStyle {
                        line_height: LineHeight::Px(60.0),
                        ..style(24.0)
                    },
                    ..Default::default()
                },
                &Limits::default(),
            );
            for (i, node) in [(0, 1), (1, 2)] {
                b.open_inline(
                    NodeId(100 + node),
                    &InlineStyle {
                        vertical_align: alignment,
                        ..style(24.0)
                    },
                    Default::default(),
                );
                b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
                b.close_inline();
                if i == 0 {
                    b.push_ruby(
                        NodeId(8),
                        &style(24.0),
                        pair(
                            "日",
                            "にほん",
                            RubyAlign::default(),
                            RubyStyle {
                                position,
                                ..Default::default()
                            },
                        ),
                    );
                }
            }
            let line = layout(b, &AtomicSizes::EMPTY);
            assert_eq!(
                line.inline_size(),
                want,
                "{mode:?}/{alignment:?}/{position:?}"
            );
            if want == 72.0 {
                let reading = line.ruby_annotations().next().unwrap();
                assert_eq!(reading.origin().0, 18.0);
                assert_eq!(reading.line().inline_size(), 36.0);
            }
        }
    }
}

fn rtl_content(node: u64, text: &str, size: f32, override_rtl: bool) -> RubyContent {
    RubyContent::text(
        TextSource::Dom {
            node: NodeId(node),
            offset: 40,
        },
        text,
        &InlineStyle {
            direction: shodo::geometry::Direction::Rtl,
            unicode_bidi: if override_rtl {
                shodo::style::UnicodeBidi::BidiOverride
            } else {
                shodo::style::UnicodeBidi::Normal
            },
            ..style(size)
        },
        &Limits::default(),
    )
}

#[test]
fn rtl_columns_hang_only_over_the_neighbor_at_their_actual_visual_edge() {
    use shodo::geometry::Direction;
    // Each base is an isolate, so a right-to-left ruby orders its bases from
    // the right even when their text is left-to-right (as in Chromium): the
    // first base is the visual right column with or without the override.
    for (override_rtl, plain_on_right, want, origin) in [
        (false, false, 108.0, 48.0),
        (false, true, 102.0, 48.0),
        (true, false, 108.0, 48.0),
        (true, true, 102.0, 48.0),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        let mut atomics = AtomicSizes::new();
        for (side, node) in [(0, 1), (1, 2)] {
            let plain = if side == 0 {
                !plain_on_right
            } else {
                plain_on_right
            };
            if plain {
                b.push_text(TextSource::Generated { node: NodeId(node) }, "日");
            } else {
                b.push_atomic(NodeId(node), &style(24.0), Default::default());
                atomics.insert(
                    NodeId(node),
                    AtomicSize {
                        inline_size: 24.0,
                        block_size: 24.0,
                        ..Default::default()
                    },
                );
            }
            if side == 0 {
                let ruby = Ruby::new(
                    vec![
                        RubyBase {
                            node: NodeId(10),
                            content: rtl_content(10, "日", 24.0, override_rtl),
                            align: RubyAlign::default(),
                        },
                        RubyBase {
                            node: NodeId(11),
                            content: rtl_content(11, "本", 24.0, override_rtl),
                            align: RubyAlign::default(),
                        },
                    ],
                    vec![RubyLevel {
                        annotations: vec![
                            RubyAnnotation {
                                node: NodeId(20),
                                content: content(20, "にほん", 12.0),
                                span: RubySpan::Auto,
                                visibility: RubyVisibility::Visible,
                            },
                            RubyAnnotation {
                                node: NodeId(21),
                                content: content(21, "ほ", 12.0),
                                span: RubySpan::Auto,
                                visibility: RubyVisibility::Visible,
                            },
                        ],
                        style: RubyStyle::default(),
                    }],
                )
                .unwrap();
                b.push_ruby(
                    NodeId(8),
                    &InlineStyle {
                        direction: Direction::Rtl,
                        unicode_bidi: if override_rtl {
                            shodo::style::UnicodeBidi::BidiOverride
                        } else {
                            shodo::style::UnicodeBidi::Normal
                        },
                        ..style(24.0)
                    },
                    ruby,
                );
            }
        }
        let line = layout(b, &atomics);
        assert_eq!(line.inline_size(), want, "plain_on_right={plain_on_right}");
        let reading = line
            .ruby_annotations()
            .find(|a| a.node() == Some(NodeId(20)))
            .unwrap();
        assert_eq!(
            reading.origin().0,
            origin,
            "annotation must start at its actual visual column edge"
        );
        assert_eq!(reading.line().inline_size(), 36.0);
    }
}

#[test]
fn rtl_spanning_and_merged_readings_follow_actual_column_geometry() {
    for (override_rtl, merge, first_origin, second_origin) in [
        (false, shodo::RubyMerge::Separate, 24.0, 0.0),
        (false, shodo::RubyMerge::Merge, 60.0, 24.0),
        (true, shodo::RubyMerge::Separate, 24.0, 0.0),
        (true, shodo::RubyMerge::Merge, 60.0, 24.0),
    ] {
        let annotations = if merge == shodo::RubyMerge::Separate {
            vec![RubyAnnotation {
                node: NodeId(20),
                content: content(20, "にほんにほん", 12.0),
                span: RubySpan::All,
                visibility: RubyVisibility::Visible,
            }]
        } else {
            vec![
                RubyAnnotation {
                    node: NodeId(20),
                    content: content(20, "にほん", 12.0),
                    span: RubySpan::Auto,
                    visibility: RubyVisibility::Visible,
                },
                RubyAnnotation {
                    node: NodeId(21),
                    content: content(21, "ほにん", 12.0),
                    span: RubySpan::Auto,
                    visibility: RubyVisibility::Visible,
                },
            ]
        };
        let ruby = Ruby::new(
            vec![
                RubyBase {
                    node: NodeId(10),
                    content: rtl_content(10, "日", 24.0, override_rtl),
                    align: RubyAlign::default(),
                },
                RubyBase {
                    node: NodeId(11),
                    content: rtl_content(11, "本", 24.0, override_rtl),
                    align: RubyAlign::default(),
                },
            ],
            vec![RubyLevel {
                annotations,
                style: RubyStyle {
                    merge,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日");
        b.push_ruby(
            NodeId(8),
            &InlineStyle {
                direction: shodo::geometry::Direction::Rtl,
                unicode_bidi: if override_rtl {
                    shodo::style::UnicodeBidi::BidiOverride
                } else {
                    shodo::style::UnicodeBidi::Normal
                },
                ..style(24.0)
            },
            ruby,
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(line.inline_size(), 96.0);
        let first = line
            .ruby_annotations()
            .find(|a| a.node() == Some(NodeId(20)))
            .unwrap();
        assert_eq!(first.origin().0, first_origin, "{merge:?}");
        if merge == shodo::RubyMerge::Merge {
            let second = line
                .ruby_annotations()
                .find(|a| a.node() == Some(NodeId(21)))
                .unwrap();
            assert_eq!(second.origin().0, second_origin);
            assert_eq!(first.base_nodes(), [NodeId(10)]);
            assert_eq!(second.base_nodes(), [NodeId(11)]);
        }
    }
}

#[test]
fn single_typographic_unit_centers_for_space_between_without_changing_advances() {
    for (base, reading, parent_positions, reading_positions) in [
        ("日", "にほん", vec![6.0], vec![0.0, 12.0, 24.0]),
        ("日本語", "に", vec![0.0, 24.0, 48.0], vec![30.0]),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            pair(
                base,
                reading,
                RubyAlign::SpaceBetween,
                RubyStyle {
                    align: RubyAlign::SpaceBetween,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            ),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(glyph_positions(&line), parent_positions);
        assert_eq!(
            glyph_positions(line.ruby_annotations().next().unwrap().line()),
            reading_positions
        );
        assert!(
            line.fragments()
                .filter_map(|f| if let Fragment::GlyphRun(r) = f {
                    Some(r)
                } else {
                    None
                })
                .all(|r| r.clusters().all(|c| c.shaping_advance == 24.0))
        );
    }
}

#[test]
fn vertical_align_displaces_base_and_reading_together_with_actual_line_advances() {
    use shodo::style::VerticalAlign;
    // Base and reading move together; the base keeps its normal leading
    // and the reading line's leading lies outside its em box.
    for (mode, position, shift, advance, origin, baseline, displacement) in [
        (
            WritingMode::VerticalRl,
            RubyPosition::Over,
            8.0,
            49.390625,
            -2.6875,
            32.0,
            -8.0,
        ),
        (
            WritingMode::VerticalRl,
            RubyPosition::Over,
            -8.0,
            42.765625,
            -1.3125,
            17.375,
            8.0,
        ),
        (
            WritingMode::VerticalRl,
            RubyPosition::Under,
            8.0,
            42.765625,
            26.6875,
            25.375,
            -8.0,
        ),
        (
            WritingMode::VerticalRl,
            RubyPosition::Under,
            -8.0,
            49.375,
            34.6875,
            17.375,
            8.0,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Over,
            8.0,
            49.390625,
            34.6875,
            17.390625,
            8.0,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Over,
            -8.0,
            42.765625,
            26.6875,
            25.390625,
            -8.0,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Under,
            8.0,
            42.78125,
            -1.3125,
            17.390625,
            8.0,
        ),
        (
            WritingMode::VerticalLr,
            RubyPosition::Under,
            -8.0,
            49.375,
            -2.703125,
            32.0,
            -8.0,
        ),
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &InlineStyle {
                vertical_align: VerticalAlign::Length(shift),
                ..style(24.0)
            },
            pair(
                "日",
                "に",
                RubyAlign::default(),
                RubyStyle {
                    position,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            ),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(line.block_size(), advance, "{mode:?}/{position:?}/{shift}");
        assert_eq!(line.metrics().baseline, baseline);
        assert_eq!(line.ruby_annotations().next().unwrap().origin().1, origin);
        let run = line
            .fragments()
            .find_map(|f| {
                if let Fragment::GlyphRun(r) = f {
                    Some(r)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(run.baseline() - line.metrics().baseline, displacement);
    }
}

#[test]
fn hidden_readings_keep_size_and_trim_takes_the_annotation_clearance() {
    use shodo::style::{LineOptions, TextBoxTrim};
    let fonts = load_fonts(&Limits::default()).unwrap();
    // The base line alone is its normal upright line height, 1.448em of
    // 24px; a reading adds its 12px em box outside the base's em box.
    for (visibility, width, height, count) in [
        (RubyVisibility::Visible, 36.0, 41.390625, 1),
        (RubyVisibility::Hidden, 36.0, 41.390625, 1),
        (RubyVisibility::Collapse, 24.0, 34.765625, 0),
    ] {
        let ruby = Ruby::new(
            vec![RubyBase {
                node: NodeId(10),
                content: content(10, "日", 24.0),
                align: RubyAlign::default(),
            }],
            vec![RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(20),
                    content: content(20, "にほん", 12.0),
                    span: RubySpan::All,
                    visibility,
                }],
                style: RubyStyle {
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: WritingMode::VerticalRl,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(NodeId(8), &style(24.0), ruby);
        let p = b
            .build(&mut LayoutContext::new(), &fonts.collection)
            .unwrap();
        for trim in [
            TextBoxTrim::None,
            TextBoxTrim::TrimStart,
            TextBoxTrim::TrimEnd,
            TextBoxTrim::TrimBoth,
        ] {
            let options = LineOptions {
                text_box_trim: trim,
                ..Default::default()
            };
            let mut cx = LayoutContext::new();
            let LineResult::Line(line) = p.next_line(
                &mut cx,
                p.start_token(),
                &options,
                &LineConstraint::new(1000.0),
                &AtomicSizes::EMPTY,
            ) else {
                panic!("visibility/trim ruby")
            };
            assert_eq!(line.inline_size(), width, "{visibility:?}/{trim:?}");
            // Trimming to the root text edge takes the over annotation's
            // clearance on the block-start side (WPT text-box-trim-ruby-*).
            let expected = match trim {
                TextBoxTrim::None => height,
                TextBoxTrim::TrimStart => 34.765625,
                TextBoxTrim::TrimEnd if count == 0 => 34.75,
                TextBoxTrim::TrimEnd => 41.375,
                TextBoxTrim::TrimBoth => 34.75,
            };
            assert_eq!(line.block_size(), expected, "{visibility:?}/{trim:?}");
            assert_eq!(line.ruby_annotations().count(), count);
            if count != 0 {
                assert_eq!(
                    line.ruby_annotations().next().unwrap().visibility(),
                    visibility
                );
            }
        }
    }
}

#[test]
fn opposite_annotation_direction_maps_its_actual_inline_axis_into_the_parent() {
    use shodo::geometry::{Direction, PhysicalConverter, PhysicalSize};
    for mode in [
        WritingMode::HorizontalTb,
        WritingMode::VerticalRl,
        WritingMode::VerticalLr,
    ] {
        for (parent_direction, child_direction, scale, physical_step) in [
            (Direction::Ltr, Direction::Ltr, 1.0, 12.0),
            (Direction::Rtl, Direction::Rtl, 1.0, -12.0),
            (Direction::Rtl, Direction::Ltr, -1.0, 12.0),
            (Direction::Ltr, Direction::Rtl, -1.0, -12.0),
        ] {
            let mut reading = ParagraphBuilder::new(
                &ParagraphStyle {
                    direction: child_direction,
                    root: InlineStyle {
                        direction: child_direction,
                        ..style(12.0)
                    },
                    ..Default::default()
                },
                &Limits::default(),
            );
            reading.push_text(
                TextSource::Dom {
                    node: NodeId(20),
                    offset: 40,
                },
                "にほん",
            );
            let ruby = Ruby::new(
                vec![RubyBase {
                    node: NodeId(10),
                    content: content(10, "日", 24.0),
                    align: RubyAlign::default(),
                }],
                vec![RubyLevel {
                    annotations: vec![RubyAnnotation {
                        node: NodeId(20),
                        content: RubyContent::from_builder(reading),
                        span: RubySpan::All,
                        visibility: RubyVisibility::Visible,
                    }],
                    style: RubyStyle {
                        overhang: RubyOverhang::None,
                        ..Default::default()
                    },
                }],
            )
            .unwrap();
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    direction: parent_direction,
                    writing_mode: mode,
                    root: InlineStyle {
                        direction: parent_direction,
                        ..style(24.0)
                    },
                    ..Default::default()
                },
                &Limits::default(),
            );
            b.push_ruby(
                NodeId(8),
                &InlineStyle {
                    direction: parent_direction,
                    ..style(24.0)
                },
                ruby,
            );
            let line = layout(b, &AtomicSizes::EMPTY);
            let reading = line.ruby_annotations().next().unwrap();
            assert_eq!(reading.line().used_direction(), child_direction);
            let t = reading.transform();
            assert_eq!(
                t.inline_inline, scale,
                "{mode:?}/{parent_direction:?}/{child_direction:?}"
            );
            assert_eq!(
                (t.inline_block, t.block_inline, t.block_block),
                (0.0, 0.0, 1.0)
            );
            let converter = PhysicalConverter::new(
                mode,
                parent_direction,
                PhysicalSize {
                    width: 100.0,
                    height: 100.0,
                },
            );
            let (x, y) = converter.vector(t.inline_inline * 12.0, t.block_inline * 12.0);
            if mode == WritingMode::HorizontalTb {
                assert_eq!((x, y), (physical_step, 0.0));
            } else {
                assert_eq!((x, y), (0.0, physical_step));
            }
            let edge0 = t.inline_offset;
            let edge1 = t.inline_offset + t.inline_inline * reading.line().inline_size();
            assert_eq!(edge0.min(edge1), 0.0);
            assert_eq!(edge0.max(edge1), 36.0);
        }
    }
}

#[test]
fn annotation_line_height_is_ignored_while_actual_descendant_font_size_is_retained() {
    // Horizontally the 18px reading's em box (16px ascent, 3px descent)
    // rests on the base's 22px em ascent and passes the 27.84px base
    // ascent by 13.16px; the reading's own line box is not reserved.
    for (mode, advance, child_height) in [
        (WritingMode::HorizontalTb, 47.921875, 26.078125),
        // Upright readings take the same normal line height as horizontal
        // ones: the 18px reading line is 1.448em thick in every mode.
        (WritingMode::VerticalRl, 47.390625, 26.078125),
        (WritingMode::VerticalLr, 47.390625, 26.078125),
    ] {
        let mut reading = ParagraphBuilder::new(
            &ParagraphStyle {
                root: InlineStyle {
                    line_height: LineHeight::Px(120.0),
                    ..style(12.0)
                },
                ..Default::default()
            },
            &Limits::default(),
        );
        reading.open_inline(
            NodeId(22),
            &InlineStyle {
                line_height: LineHeight::Px(400.0),
                ..style(18.0)
            },
            Default::default(),
        );
        reading.push_text(
            TextSource::Dom {
                node: NodeId(20),
                offset: 40,
            },
            "に",
        );
        reading.close_inline();
        let ruby = Ruby::new(
            vec![RubyBase {
                node: NodeId(10),
                content: content(10, "日", 24.0),
                align: RubyAlign::default(),
            }],
            vec![RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(20),
                    content: RubyContent::from_builder(reading),
                    span: RubySpan::All,
                    visibility: RubyVisibility::Visible,
                }],
                style: RubyStyle {
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(NodeId(8), &style(24.0), ruby);
        let line = layout(b, &AtomicSizes::EMPTY);
        let reading = line.ruby_annotations().next().unwrap();
        assert_eq!(line.block_size(), advance, "{mode:?}");
        assert_eq!(reading.line().block_size(), child_height);
        let run = reading
            .line()
            .fragments()
            .find_map(|f| {
                if let Fragment::GlyphRun(r) = f {
                    Some(r)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(run.font_size(), 18.0);
        assert!(run.clusters().all(|c| c.shaping_advance == 18.0));
    }
}

#[test]
fn inter_character_spanning_reading_uses_the_actual_rightmost_bidi_column() {
    for (override_rtl, first, second) in [(false, 48.0, 0.0), (true, 48.0, 0.0)] {
        let ruby = Ruby::new(
            vec![
                RubyBase {
                    node: NodeId(10),
                    content: rtl_content(10, "日", 24.0, override_rtl),
                    align: RubyAlign::Start,
                },
                RubyBase {
                    node: NodeId(11),
                    content: rtl_content(11, "本", 48.0, override_rtl),
                    align: RubyAlign::Start,
                },
            ],
            vec![RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(20),
                    content: content(20, "にほん", 12.0),
                    span: RubySpan::All,
                    visibility: RubyVisibility::Visible,
                }],
                style: RubyStyle {
                    align: RubyAlign::Start,
                    position: RubyPosition::InterCharacter,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            }],
        )
        .unwrap();
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &InlineStyle {
                direction: shodo::geometry::Direction::Rtl,
                unicode_bidi: if override_rtl {
                    shodo::style::UnicodeBidi::BidiOverride
                } else {
                    shodo::style::UnicodeBidi::Normal
                },
                ..style(24.0)
            },
            ruby,
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(line.inline_size(), 72.0 + READING);
        let positions: Vec<_> = line
            .fragments()
            .filter_map(|f| match f {
                Fragment::GlyphRun(run) => Some((
                    run.text_range(),
                    run.glyphs().next().unwrap().inline_position,
                )),
                _ => None,
            })
            .collect();
        for (text, expected) in [("日", first), ("本", second)] {
            let offset = line.text().find(text).unwrap();
            let actual = positions
                .iter()
                .find(|(range, _)| range.contains(&offset))
                .unwrap()
                .1;
            assert_eq!(
                actual, expected,
                "override={override_rtl} base={text}: cross slot belongs after the visual right edge"
            );
        }
        let reading = line.ruby_annotations().next().unwrap();
        assert_eq!(
            reading.origin().0,
            72.0 + READING,
            "override={override_rtl}: reading lies right of x72 beside both bases"
        );
        assert_eq!(reading.line().block_size(), READING);
        assert_eq!(reading.transform().inline_block, -1.0);
    }
}

#[test]
fn sideways_modes_retain_actual_alphabetic_font_content_metrics() {
    for mode in [
        WritingMode::HorizontalTb,
        WritingMode::SidewaysRl,
        WritingMode::SidewaysLr,
    ] {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                writing_mode: mode,
                root: style(24.0),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            pair(
                "日",
                "にほん",
                RubyAlign::Start,
                RubyStyle {
                    position: RubyPosition::Over,
                    overhang: RubyOverhang::None,
                    ..Default::default()
                },
            ),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        // The reading's em box (11px ascent on a 2px descent) rests on the
        // base's 22px em ascent and passes the 27.84px hhea ascent by 7.16px.
        assert_eq!(
            line.block_size(),
            41.921875,
            "{mode:?} actual hhea content at24px/12px"
        );
        assert_eq!(
            line.ruby_annotations().next().unwrap().line().block_size(),
            17.390625
        );
    }
}

#[test]
fn emphasis_stacks_outside_same_side_ruby_without_doubling_line_height() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    for mode in [
        WritingMode::HorizontalTb,
        WritingMode::VerticalRl,
        WritingMode::VerticalLr,
    ] {
        for (position, mark_position, same_side) in [
            (RubyPosition::Over, TextEmphasisPosition::OverRight, true),
            (RubyPosition::Under, TextEmphasisPosition::UnderLeft, true),
            (RubyPosition::Under, TextEmphasisPosition::OverRight, false),
        ] {
            // Vertical emphasis uses the left/right keyword.
            let mut marked = style(24.0);
            marked.line_height = LineHeight::Px(24.0);
            marked.text_emphasis = Some(TextEmphasis {
                shape: TextEmphasisShape::Dot,
                filled: true,
                position: mark_position,
            });
            let root = ParagraphStyle {
                root: style(24.0),
                writing_mode: mode,
                ..Default::default()
            };
            let mut b = ParagraphBuilder::new(&root, &Limits::default());
            let ruby = Ruby::new(
                vec![RubyBase {
                    node: NodeId(10),
                    content: RubyContent::text(
                        TextSource::Generated { node: NodeId(10) },
                        "日",
                        &marked,
                        &Limits::default(),
                    ),
                    align: RubyAlign::Start,
                }],
                vec![RubyLevel {
                    annotations: vec![RubyAnnotation {
                        node: NodeId(20),
                        content: content(20, "に", 12.0),
                        span: RubySpan::All,
                        visibility: RubyVisibility::Visible,
                    }],
                    style: RubyStyle {
                        position,
                        overhang: RubyOverhang::None,
                        ..Default::default()
                    },
                }],
            )
            .unwrap();
            b.push_ruby(NodeId(8), &style(24.0), ruby);
            let line = layout(b, &AtomicSizes::EMPTY);
            let run = line
                .fragments()
                .find_map(|f| match f {
                    Fragment::GlyphRun(r) => Some(r),
                    _ => None,
                })
                .unwrap();
            let mark = run.emphasis_mark().unwrap();
            let mut plain = ParagraphBuilder::new(&root, &Limits::default());
            plain.push_text(TextSource::Generated { node: NodeId(10) }, "日");
            let plain = layout(plain, &AtomicSizes::EMPTY);
            let run_plain = plain
                .fragments()
                .find_map(|f| match f {
                    Fragment::GlyphRun(r) => Some(r),
                    _ => None,
                })
                .unwrap();
            let primary_edge = if mode == WritingMode::HorizontalTb {
                if mark.line_over {
                    run_plain.metrics().ascent
                } else {
                    run_plain.metrics().descent
                }
            } else {
                12.0
            };
            // Ruby stacks on em boxes, so a same-side mark rests on the
            // reading's em edge. The fixture's 880/120 typo metrics give the
            // 24px base a 22/3px em and the 12px reading an 11/2px em, both
            // rounded up; vertical em boxes are centered.
            let expected = match (same_side, mode, position) {
                (false, ..) => primary_edge,
                (true, WritingMode::HorizontalTb, RubyPosition::Over) => 22.0 + 2.0 + 11.0,
                (true, WritingMode::HorizontalTb, _) => 3.0 + 11.0 + 2.0,
                (true, ..) => 12.0 + 12.0,
            };
            assert!(
                (mark.offset - expected).abs() < 0.02,
                "{mode:?}/{position:?}: {mark:?}"
            );
            if mode != WritingMode::HorizontalTb {
                // Reading and mark stack on one side past the 24px em box;
                // the root strut's leading (5.375px) remains on the other.
                // On opposite sides each takes 12px past the em box.
                let expected = if same_side { 24.0 + 24.0 + 5.375 } else { 48.0 };
                assert!(
                    (line.block_size() - expected).abs() <= 1.0 / 64.0,
                    "{mode:?}/{position:?}: {}",
                    line.block_size()
                );
            }
        }
    }
}

fn marked_base_ruby(base: RubyContent, reading_node: u64) -> Ruby {
    Ruby::new(
        vec![RubyBase {
            node: NodeId(10),
            content: base,
            align: RubyAlign::Start,
        }],
        vec![RubyLevel {
            annotations: vec![RubyAnnotation {
                node: NodeId(reading_node),
                content: content(reading_node, "に", 12.0),
                span: RubySpan::All,
                visibility: RubyVisibility::Visible,
            }],
            style: RubyStyle {
                position: RubyPosition::Over,
                overhang: RubyOverhang::None,
                ..Default::default()
            },
        }],
    )
    .unwrap()
}

#[test]
fn nested_emphasis_offsets_are_local_and_marks_are_reserved_once() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        let mut marked = style(24.0);
        marked.text_emphasis = Some(TextEmphasis {
            shape: TextEmphasisShape::Circle,
            filled: true,
            position: TextEmphasisPosition::OverRight,
        });
        let root = ParagraphStyle {
            root: style(24.0),
            writing_mode: mode,
            ..Default::default()
        };
        let mut inner = ParagraphBuilder::new(&root, &Limits::default());
        inner.push_ruby(
            NodeId(81),
            &style(24.0),
            marked_base_ruby(
                RubyContent::text(
                    TextSource::Generated { node: NodeId(10) },
                    "日",
                    &marked,
                    &Limits::default(),
                ),
                20,
            ),
        );
        let mut b = ParagraphBuilder::new(&root, &Limits::default());
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            marked_base_ruby(RubyContent::from_builder(inner), 30),
        );
        b.open_inline(NodeId(40), &marked, Default::default())
            .push_text(TextSource::Generated { node: NodeId(41) }, "本")
            .close_inline();
        let line = layout(b, &AtomicSizes::EMPTY);
        // The base's leading (5.375px) remains on the unmarked side.
        assert_eq!(
            line.block_size(),
            60.0 + 5.390625,
            "{mode:?}: marks occupy one 12px extent outside two 12px ruby levels"
        );
        let runs: Vec<_> = line
            .fragments()
            .filter_map(|f| match f {
                Fragment::GlyphRun(r) => Some(r),
                _ => None,
            })
            .collect();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].emphasis_mark().unwrap().offset, 36.0);
        assert_eq!(
            runs[1].emphasis_mark().unwrap().offset,
            12.0,
            "plain sibling must not inherit ruby extent"
        );
        let bounds = line.overflow_rect();
        for run in runs {
            let mark = run.emphasis_mark().unwrap();
            let before = mark.line_over != (mode == WritingMode::VerticalLr);
            let start = if before {
                run.baseline() - mark.offset - mark.font_size
            } else {
                run.baseline() + mark.offset
            };
            assert!(bounds.block_start <= start);
            assert!(bounds.block_start + bounds.block_size >= start + mark.font_size);
        }
    }
}

#[test]
fn first_line_emphasis_reserves_ruby_clearance_and_block_retries_match() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    let fonts = load_fonts(&Limits::default()).unwrap();
    let mut first = style(24.0);
    first.text_emphasis = Some(TextEmphasis {
        shape: TextEmphasisShape::Dot,
        filled: true,
        position: TextEmphasisPosition::OverRight,
    });
    let root = ParagraphStyle {
        root: style(24.0),
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    let mut base = ParagraphBuilder::new(
        &ParagraphStyle {
            first_line: Some(first),
            ..root.clone()
        },
        &Limits::default(),
    );
    base.push_text(TextSource::Generated { node: NodeId(10) }, "日");
    let mut b = ParagraphBuilder::new(&root, &Limits::default());
    b.push_ruby(
        NodeId(8),
        &style(24.0),
        marked_base_ruby(RubyContent::from_builder(base), 20),
    );
    b.push_forced_break(NodeId(50));
    b.push_ruby(
        NodeId(9),
        &style(24.0),
        marked_base_ruby(content(11, "本", 24.0), 21),
    );
    let p = b
        .build(&mut LayoutContext::new(), &fonts.collection)
        .unwrap();
    let mut constraint = LineConstraint::new(1000.0);
    // Reading and mark take 24px past the 24px em box; the base's leading
    // (5.375px) remains under it.
    constraint.max_block_size = Some(53.375);
    let mut cx = LayoutContext::new();
    for _ in 0..2 {
        let result = p.next_line(
            &mut cx,
            p.start_token(),
            &Default::default(),
            &constraint,
            &AtomicSizes::EMPTY,
        );
        let LineResult::BlockSizeExceeded { needed_block_size } = result else {
            panic!("first-line emphasis must reserve its marks")
        };
        assert_eq!(needed_block_size, 53.390625);
    }
    constraint.max_block_size = Some(53.390625);
    let LineResult::Line(first) = p.next_line(
        &mut cx,
        p.start_token(),
        &Default::default(),
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("the needed size fits")
    };
    assert_eq!(first.block_size(), 53.390625);
    assert!(
        first
            .fragments()
            .filter_map(|f| match f {
                Fragment::GlyphRun(r) => Some(r),
                _ => None,
            })
            .all(|r| r.emphasis_mark().unwrap().offset == 24.0)
    );
    let LineResult::Line(next) = p.next_line(
        &mut cx,
        first.break_token(),
        &Default::default(),
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("normal continuation")
    };
    assert_eq!(next.block_size(), 41.390625);
    assert!(
        next.fragments()
            .filter_map(|f| match f {
                Fragment::GlyphRun(r) => Some(r),
                _ => None,
            })
            .all(|r| r.emphasis_mark().is_none())
    );
}

#[test]
fn ruby_and_emphasis_share_container_leading() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    for mode in [
        WritingMode::HorizontalTb,
        WritingMode::VerticalRl,
        WritingMode::VerticalLr,
    ] {
        let mut container = style(24.0);
        container.line_height = LineHeight::Px(100.0);
        let mut marked = container.clone();
        marked.text_emphasis = Some(TextEmphasis {
            shape: TextEmphasisShape::Dot,
            filled: true,
            position: TextEmphasisPosition::OverRight,
        });
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: container.clone(),
                writing_mode: mode,
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_ruby(
            NodeId(8),
            &container,
            marked_base_ruby(
                RubyContent::text(
                    TextSource::Generated { node: NodeId(10) },
                    "日",
                    &marked,
                    &Limits::default(),
                ),
                20,
            ),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        assert_eq!(
            line.block_size(),
            100.0,
            "{mode:?}: shared leading must absorb ruby and marks"
        );
    }
}

#[test]
fn small_marked_base_clears_annotations_of_a_larger_base_column() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        let mut marked = style(24.0);
        marked.text_emphasis = Some(TextEmphasis {
            shape: TextEmphasisShape::Dot,
            filled: true,
            position: TextEmphasisPosition::OverRight,
        });
        let root = ParagraphStyle {
            root: style(48.0),
            writing_mode: mode,
            ..Default::default()
        };
        let mut base = ParagraphBuilder::new(&root, &Limits::default());
        base.open_inline(NodeId(10), &marked, Default::default())
            .push_text(TextSource::Generated { node: NodeId(11) }, "日")
            .close_inline();
        base.push_text(TextSource::Generated { node: NodeId(12) }, "本");
        let mut b = ParagraphBuilder::new(&root, &Limits::default());
        b.push_ruby(
            NodeId(8),
            &style(48.0),
            marked_base_ruby(RubyContent::from_builder(base), 20),
        );
        let line = layout(b, &AtomicSizes::EMPTY);
        let run = line
            .fragments()
            .find_map(|f| match f {
                Fragment::GlyphRun(r) if r.emphasis_mark().is_some() => Some(r),
                _ => None,
            })
            .unwrap();
        let mark = run.emphasis_mark().unwrap();
        let annotation = line.ruby_annotations().next().unwrap();
        let mark_edge = if mode == WritingMode::VerticalRl {
            run.baseline() - mark.offset
        } else {
            run.baseline() + mark.offset
        };
        // The reading's em box edge; its line's leading lies outside it.
        let lead = (annotation.line().block_size() - 12.0) / 2.0;
        let reading_edge = if mode == WritingMode::VerticalRl {
            annotation.origin().1 + lead
        } else {
            annotation.origin().1 + annotation.line().block_size() - lead
        };
        assert!(
            (mark_edge - reading_edge).abs() < 0.02,
            "{mode:?}: mark's inner edge {mark_edge} must touch reading's outer edge {reading_edge}"
        );
        assert_eq!(mark.offset, 36.0);
        // 24px of reading and mark over the 48px em box, and the 48px base's
        // normal leading (10.75px) under it.
        assert_eq!(line.block_size(), 72.0 + 10.765625);
    }
}

#[test]
fn outer_reading_rests_on_a_nested_ruby_base_em_like_a_plain_base() {
    let over = RubyStyle {
        position: RubyPosition::Over,
        overhang: RubyOverhang::None,
        ..Default::default()
    };
    let root = ParagraphStyle {
        root: style(24.0),
        ..Default::default()
    };
    let mut nested = ParagraphBuilder::new(&root, &Limits::default());
    nested.push_ruby(
        NodeId(30),
        &style(24.0),
        pair(
            "日",
            "に",
            RubyAlign::default(),
            RubyStyle {
                position: RubyPosition::Under,
                ..over
            },
        ),
    );
    let mut b = ParagraphBuilder::new(&root, &Limits::default());
    b.push_ruby(
        NodeId(8),
        &style(24.0),
        Ruby::new(
            vec![RubyBase {
                node: NodeId(40),
                content: RubyContent::from_builder(nested),
                align: RubyAlign::default(),
            }],
            vec![RubyLevel {
                annotations: vec![RubyAnnotation {
                    node: NodeId(41),
                    content: content(41, "ほ", 12.0),
                    span: RubySpan::All,
                    visibility: RubyVisibility::Visible,
                }],
                style: over,
            }],
        )
        .unwrap(),
    );
    let mut plain = ParagraphBuilder::new(&root, &Limits::default());
    plain.push_ruby(
        NodeId(8),
        &style(24.0),
        pair("日", "ほ", RubyAlign::default(), over),
    );
    // The outer reading's baseline above the line's, in each line.
    let rise = |line: &Line| {
        let reading = line
            .ruby_annotations()
            .min_by(|a, b| a.origin().1.total_cmp(&b.origin().1))
            .unwrap();
        line.metrics().baseline
            - (reading.origin().1
                + reading
                    .line()
                    .baseline(shodo::geometry::BaselineKind::Alphabetic))
    };
    let (nested, plain) = (
        layout(b, &AtomicSizes::EMPTY),
        layout(plain, &AtomicSizes::EMPTY),
    );
    // A nested under reading does not lift the outer over reading off the
    // base's 22px em ascent (plus the reading's 2px em descent).
    assert_eq!(rise(&plain), 24.0);
    assert_eq!(rise(&nested), rise(&plain));
}

#[test]
fn reading_emphasis_marks_widen_the_line_and_lift_outer_levels() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    let root = ParagraphStyle {
        root: style(24.0),
        ..Default::default()
    };
    let over = RubyStyle {
        position: RubyPosition::Over,
        overhang: RubyOverhang::None,
        ..Default::default()
    };
    let build = |marked: bool| {
        let mut reading = style(12.0);
        if marked {
            reading.text_emphasis = Some(TextEmphasis {
                shape: TextEmphasisShape::Dot,
                filled: true,
                position: TextEmphasisPosition::OverRight,
            });
        }
        let level = |node: u64, style: &InlineStyle| RubyLevel {
            annotations: vec![RubyAnnotation {
                node: NodeId(node),
                content: RubyContent::text(
                    TextSource::Generated { node: NodeId(node) },
                    "に",
                    style,
                    &Limits::default(),
                ),
                span: RubySpan::All,
                visibility: RubyVisibility::Visible,
            }],
            style: over,
        };
        let mut b = ParagraphBuilder::new(&root, &Limits::default());
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            Ruby::new(
                vec![RubyBase {
                    node: NodeId(10),
                    content: content(10, "日", 24.0),
                    align: RubyAlign::default(),
                }],
                vec![level(20, &reading), level(21, &style(12.0))],
            )
            .unwrap(),
        );
        layout(b, &AtomicSizes::EMPTY)
    };
    let (plain, marked) = (build(false), build(true));
    // The first reading's 6px marks (half its font size) sit on its em box,
    // so the second level rests 6px further out and the line grows by 6px.
    assert_eq!(marked.block_size(), plain.block_size() + 6.0);
    let outer = |line: &Line| {
        let a = line.ruby_annotations().find(|a| a.level() == 1).unwrap();
        line.metrics().baseline - a.origin().1
    };
    assert_eq!(outer(&marked), outer(&plain) + 6.0);
}

#[test]
fn outer_levels_rest_outside_a_nested_rubys_moved_emphasis_marks() {
    use shodo::style::{TextEmphasis, TextEmphasisPosition, TextEmphasisShape};
    let root = ParagraphStyle {
        root: style(24.0),
        ..Default::default()
    };
    let over = RubyStyle {
        position: RubyPosition::Over,
        overhang: RubyOverhang::None,
        ..Default::default()
    };
    let build = |marked: bool| {
        let reading_root = ParagraphStyle {
            root: style(12.0),
            ..Default::default()
        };
        let mut nested_base = style(12.0);
        if marked {
            nested_base.text_emphasis = Some(TextEmphasis {
                shape: TextEmphasisShape::Dot,
                filled: true,
                position: TextEmphasisPosition::OverRight,
            });
        }
        let mut reading = ParagraphBuilder::new(&reading_root, &Limits::default());
        reading.push_ruby(
            NodeId(30),
            &style(12.0),
            Ruby::new(
                vec![RubyBase {
                    node: NodeId(31),
                    content: RubyContent::text(
                        TextSource::Generated { node: NodeId(31) },
                        "に",
                        &nested_base,
                        &Limits::default(),
                    ),
                    align: RubyAlign::default(),
                }],
                vec![RubyLevel {
                    annotations: vec![RubyAnnotation {
                        node: NodeId(32),
                        content: content(32, "い", 6.0),
                        span: RubySpan::All,
                        visibility: RubyVisibility::Visible,
                    }],
                    style: over,
                }],
            )
            .unwrap(),
        );
        let mut b = ParagraphBuilder::new(&root, &Limits::default());
        b.push_ruby(
            NodeId(8),
            &style(24.0),
            Ruby::new(
                vec![RubyBase {
                    node: NodeId(10),
                    content: content(10, "日", 24.0),
                    align: RubyAlign::default(),
                }],
                vec![
                    RubyLevel {
                        annotations: vec![RubyAnnotation {
                            node: NodeId(20),
                            content: RubyContent::from_builder(reading),
                            span: RubySpan::All,
                            visibility: RubyVisibility::Visible,
                        }],
                        style: over,
                    },
                    RubyLevel {
                        annotations: vec![RubyAnnotation {
                            node: NodeId(21),
                            content: content(21, "ほ", 12.0),
                            span: RubySpan::All,
                            visibility: RubyVisibility::Visible,
                        }],
                        style: over,
                    },
                ],
            )
            .unwrap(),
        );
        layout(b, &AtomicSizes::EMPTY)
    };
    let outer = |line: &Line| {
        let a = line.ruby_annotations().find(|a| a.level() == 1).unwrap();
        line.metrics().baseline - a.origin().1
    };
    let (plain, marked) = (build(false), build(true));
    // The nested base's 6px marks move outside its 6px reading, so the
    // second outer level rests 6px further out.
    assert_eq!(outer(&marked), outer(&plain) + 6.0);
    assert_eq!(marked.block_size(), plain.block_size() + 6.0);
}

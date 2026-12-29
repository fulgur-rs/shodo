use super::*;
use crate::font::{FontCollection, FontFaceDescriptor};
use crate::limits::Limits;
use crate::node::{InlineEdges, NodeId, Sides, TextSource};
use crate::style::{
    BoxDecorationBreak, FontFamily, InlineStyle, ParagraphStyle, UnicodeBidi, WhiteSpaceCollapse,
};
use crate::{Paragraph, ParagraphBuilder};

fn fonts() -> FontCollection {
    let fonts = crate::test_support::fonts::collection(&Limits::default());
    fonts
        .register_face(
            crate::test_support::fonts::CJK.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture CJK".into(),
                ..Default::default()
            },
        )
        .unwrap();
    fonts
}

#[test]
fn normal_lines_share_indexed_tab_and_atomic_widths() {
    let root = InlineStyle {
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size: crate::style::TabSize::Px(40.0),
        ..Default::default()
    };
    let mut builder = ParagraphBuilder::new(
        &ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    builder.push_atomic(NodeId(1), &root, InlineEdges::default());
    builder.push_text(TextSource::Generated { node: NodeId(2) }, "\t");
    builder.push_atomic(NodeId(3), &root, InlineEdges::default());
    let p = builder.build(&mut LayoutContext::new(), &fonts()).unwrap();
    let mut cx = LayoutContext::new();
    let mut atomics = AtomicSizes::new();
    atomics.insert(
        NodeId(1),
        crate::AtomicSize {
            inline_size: 17.0,
            ..Default::default()
        },
    );
    for (last, expected) in [(13.0, 43.0), (23.0, 53.0)] {
        atomics.insert(
            NodeId(3),
            crate::AtomicSize {
                inline_size: last,
                ..Default::default()
            },
        );
        let before = cx.ruby_range_build_units;
        let mut constraint = crate::LineConstraint::new(1000.0);
        constraint.inline_start_offset = 10.0;
        let crate::LineResult::Line(line) = p.next_line(
            &mut cx,
            p.start_token(),
            &Default::default(),
            &constraint,
            &atomics,
        ) else {
            panic!("expected a line")
        };
        assert_eq!(line.inline_size(), expected);
        assert_eq!(cx.ruby_range_build_units - before, 0);
        // Ruby uses a zero tab origin: the same prefix table stays valid,
        // but the tab steps must be recomputed for that origin.
        assert_eq!(
            width(
                &p.data,
                0..p.data.units.len(),
                &atomics,
                &mut cx,
                &mut Saturation::default()
            )
            .to_f32(),
            40.0 + last
        );
        assert_eq!(cx.ruby_range_build_units - before, 0);
    }
}

#[test]
fn selected_normal_line_reports_a_missing_atomic_once() {
    let mut builder = ParagraphBuilder::new(&Default::default(), &Limits::default());
    builder.push_atomic(NodeId(99), &Default::default(), InlineEdges::default());
    let p = builder.build(&mut LayoutContext::new(), &fonts()).unwrap();
    let mut cx = LayoutContext::new();
    let crate::LineResult::Line(line) = p.next_line(
        &mut cx,
        p.start_token(),
        &Default::default(),
        &crate::LineConstraint::new(100.0),
        &AtomicSizes::EMPTY,
    ) else {
        panic!("expected a line")
    };
    assert_eq!(line.inline_size(), 0.0);
    let warnings = cx.take_warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0].kind,
        crate::limits::WarningKind::MissingAtomicSize
    );
}

#[test]
fn indexed_discretionary_hyphens_match_actual_bidi_spacing_and_edge_windows() {
    let fonts = fonts();
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture Latin".into(),
                ..Default::default()
            },
        )
        .unwrap();
    for direction in [
        crate::geometry::Direction::Ltr,
        crate::geometry::Direction::Rtl,
    ] {
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
            font_size: 12.0,
            letter_spacing: 1.5,
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                direction,
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "ab\u{ad}");
        b.open_inline(
            NodeId(2),
            &InlineStyle {
                unicode_bidi: UnicodeBidi::Isolate,
                letter_spacing: 2.5,
                box_decoration_break: BoxDecorationBreak::Clone,
                ..root
            },
            InlineEdges {
                padding: Sides {
                    inline_start: 3.0,
                    inline_end: 5.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        b.push_text(TextSource::Generated { node: NodeId(3) }, "cd\u{ad}");
        b.close_inline();
        b.push_text(TextSource::Generated { node: NodeId(4) }, "ef");
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts).unwrap();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        for start in 0..p.data.units.len() {
            for end in start + 1..=p.data.units.len() {
                let actual = width(
                    &p.data,
                    start..end,
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let expected = super::super::plan::reference_selected_raw(
                    &p.data,
                    start,
                    end,
                    LayoutUnit::ZERO,
                    LayoutUnit::ZERO,
                    0,
                    None,
                    LayoutUnit::MAX,
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                )
                .content;
                assert_eq!(actual, expected, "{direction:?}: {start}..{end}");
            }
        }
    }
}

#[test]
fn selected_hyphen_finish_preserves_saturated_spacing_across_query_history() {
    let fonts = fonts();
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture Latin".into(),
                ..Default::default()
            },
        )
        .unwrap();
    for tracking in [-1.5, 1.5] {
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
            font_size: 12.0,
            letter_spacing: tracking,
            ..Default::default()
        };
        let mut builder = ParagraphBuilder::new(
            &ParagraphStyle {
                root,
                ..Default::default()
            },
            &Limits::default(),
        );
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "AVab\u{ad}cd");
        let mut p = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
        let data = std::sync::Arc::get_mut(&mut p.data).unwrap();
        // A single fixed-point advance at the boundary exercises signed
        // spacing and an actual discretionary edge replacement together.
        data.unit_spacing[0].word = LayoutUnit::MAX;
        prepare(data, &mut LayoutContext::new());
        let end = data
            .units
            .iter()
            .position(|u| u.break_after == crate::analysis::units::BreakClass::Hyphen)
            .unwrap()
            + 1;
        let measure = |cx: &mut LayoutContext| {
            cx.begin_reshape_operation();
            let mut sat = Saturation::default();
            let line = selected(
                data,
                0,
                end,
                LayoutUnit::ZERO,
                LayoutUnit::ZERO,
                0,
                None,
                LayoutUnit::MAX,
                Some(end),
                &AtomicSizes::EMPTY,
                cx,
                &mut sat,
            );
            assert!(line.overlays.iter().any(|w| w.hyphen.is_some()));
            (line.content, sat, cx.edge_reshape_spent, cx.take_warnings())
        };
        let mut cx = LayoutContext::new();
        let cold = measure(&mut cx);
        assert!(cold.1.saturated > 0);
        assert!(cold.2 > 0);
        let mut scalar_cx = LayoutContext::new();
        scalar_cx.begin_reshape_operation();
        let mut scalar_sat = Saturation::default();
        let scalar = width(
            data,
            0..end,
            &AtomicSizes::EMPTY,
            &mut scalar_cx,
            &mut scalar_sat,
        );
        assert_eq!(
            (
                scalar,
                scalar_sat,
                scalar_cx.edge_reshape_spent,
                scalar_cx.take_warnings()
            ),
            cold,
            "scalar tracking={tracking}",
        );
        assert_eq!(measure(&mut cx), cold, "warm tracking={tracking}");
        let mut other_sat = Saturation::default();
        let _ = selected(
            data,
            1,
            data.units.len(),
            LayoutUnit::ZERO,
            LayoutUnit::ZERO,
            0,
            None,
            LayoutUnit::MAX,
            None,
            &AtomicSizes::EMPTY,
            &mut cx,
            &mut other_sat,
        );
        cx.take_warnings();
        assert_eq!(measure(&mut cx), cold, "interleaved tracking={tracking}");
        cx.ruby_ranges.vacate_slots();
        assert_eq!(measure(&mut cx), cold, "vacated tracking={tracking}");
    }
}

#[test]
fn indexed_source_clipped_shared_cluster_keeps_actual_remaining_glyph_width() {
    let fonts = fonts();
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture Latin".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let root = InlineStyle {
        font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
        font_size: 12.0,
        overflow_wrap: crate::style::OverflowWrap::Anywhere,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size: crate::style::TabSize::Px(40.0),
        ..Default::default()
    };
    for direction in [
        crate::geometry::Direction::Ltr,
        crate::geometry::Direction::Rtl,
    ] {
        for suffix in ["WWWW", "\tWWWW "] {
            let mut b = ParagraphBuilder::new(
                &ParagraphStyle {
                    root: root.clone(),
                    direction,
                    ..Default::default()
                },
                &Limits::default(),
            );
            for (node, text) in [(1, "f"), (2, "f"), (3, "i"), (4, suffix)] {
                b.push_text(
                    TextSource::Dom {
                        node: NodeId(node),
                        offset: 40,
                    },
                    text,
                );
            }
            let mut cx = LayoutContext::new();
            let p = b.build(&mut cx, &fonts).unwrap();
            assert!(p.data.units.iter().any(|u| {
                u.shared_cluster
                    .as_ref()
                    .is_some_and(|c| c.slices.len() == 3)
            }));
            cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            for start in 0..p.data.units.len() {
                for end in start + 1..=p.data.units.len() {
                    let actual = width(
                        &p.data,
                        start..end,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    );
                    let expected = super::super::plan::reference_selected_raw(
                        &p.data,
                        start,
                        end,
                        LayoutUnit::ZERO,
                        LayoutUnit::ZERO,
                        0,
                        None,
                        LayoutUnit::MAX,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    )
                    .content;
                    assert_eq!(
                        actual, expected,
                        "{direction:?}, {suffix:?}: source clipped {start}..{end}"
                    );
                }
            }
        }
    }
}

#[test]
fn indexed_tabs_and_atomic_ranges_match_actual_selected_windows_after_revision() {
    let root = InlineStyle {
        font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
        font_size: 24.0,
        letter_spacing: 1.5,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size: crate::style::TabSize::Px(40.0),
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    b.push_text(TextSource::Generated { node: NodeId(1) }, "日\t");
    b.push_atomic(NodeId(9), &root, InlineEdges::default());
    b.push_text(TextSource::Generated { node: NodeId(2) }, "本\t語 ");
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &fonts()).unwrap();
    let mut atomics = AtomicSizes::new();
    for size in [17.0, 31.0] {
        atomics.insert(
            NodeId(9),
            crate::AtomicSize {
                inline_size: size,
                margins: Sides {
                    inline_start: 2.0,
                    inline_end: 3.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cx.ruby_ranges.begin(&p.data, &atomics);
        for start in 0..p.data.units.len() {
            for end in start + 1..=p.data.units.len() {
                let actual = width(
                    &p.data,
                    start..end,
                    &atomics,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let expected = super::super::plan::reference_selected_raw(
                    &p.data,
                    start,
                    end,
                    LayoutUnit::ZERO,
                    LayoutUnit::ZERO,
                    0,
                    None,
                    LayoutUnit::MAX,
                    &atomics,
                    &mut cx,
                    &mut Saturation::default(),
                )
                .content;
                assert_eq!(actual, expected, "atomic{size}: {start}..{end}");
            }
        }
    }
}

#[test]
fn indexing_a_missing_atomic_warns_only_when_its_range_is_selected() {
    let root = InlineStyle {
        font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
        font_size: 24.0,
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    b.push_text(TextSource::Generated { node: NodeId(1) }, "日");
    b.push_atomic(NodeId(9), &root, InlineEdges::default());
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &fonts()).unwrap();
    cx.take_warnings();
    cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
    assert_eq!(
        width(
            &p.data,
            0..1,
            &AtomicSizes::EMPTY,
            &mut cx,
            &mut Saturation::default()
        )
        .to_f32(),
        24.0
    );
    assert!(cx.take_warnings().is_empty());
    width(
        &p.data,
        0..p.data.units.len(),
        &AtomicSizes::EMPTY,
        &mut cx,
        &mut Saturation::default(),
    );
    assert!(
        cx.take_warnings()
            .iter()
            .any(|w| w.kind == crate::limits::WarningKind::MissingAtomicSize)
    );
}

#[test]
fn indexed_actual_ranges_match_selected_edge_spacing_and_cloned_boxes() {
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register_face(
            crate::test_support::fonts::CJK.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture CJK".into(),
                ..Default::default()
            },
        )
        .unwrap();
    for direction in [
        crate::geometry::Direction::Ltr,
        crate::geometry::Direction::Rtl,
    ] {
        let root = InlineStyle {
            font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
            font_size: 24.0,
            letter_spacing: 1.5,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..Default::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                direction,
                root: root.clone(),
                ..Default::default()
            },
            &limits,
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日本 ");
        b.open_inline(
            NodeId(2),
            &InlineStyle {
                font_size: 12.0,
                unicode_bidi: UnicodeBidi::Isolate,
                box_decoration_break: BoxDecorationBreak::Clone,
                ..root
            },
            InlineEdges {
                padding: Sides {
                    inline_start: 3.0,
                    inline_end: 5.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        b.push_text(TextSource::Generated { node: NodeId(3) }, "にほん ");
        b.close_inline();
        b.push_text(TextSource::Generated { node: NodeId(4) }, "語ご ");
        let mut cx = LayoutContext::new();
        let p = b.build(&mut cx, &fonts).unwrap();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        for start in 0..p.data.units.len() {
            for end in start + 1..=p.data.units.len() {
                let actual = width(
                    &p.data,
                    start..end,
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let expected = super::super::plan::reference_selected_raw(
                    &p.data,
                    start,
                    end,
                    LayoutUnit::ZERO,
                    LayoutUnit::ZERO,
                    0,
                    None,
                    LayoutUnit::MAX,
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                )
                .content;
                assert_eq!(actual, expected, "{direction:?}: units{start}..{end}");
            }
        }
    }
}

/// Only clearing the caches moves the epoch: building costs, tab
/// prefixes (extended, covered or replaced) and block measurements do
/// not.
#[test]
fn only_cleared_caches_move_the_epoch() {
    let root = InlineStyle {
        font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
        font_size: 24.0,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size: crate::style::TabSize::Px(1.0e12),
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    b.push_text(TextSource::Generated { node: NodeId(1) }, "日\t本\t語");
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &fonts()).unwrap();
    let n = p.data.units.len();
    assert!(n >= 4, "{n}");
    let query = |cx: &mut LayoutContext, range: Range<usize>| {
        width(
            &p.data,
            range,
            &AtomicSizes::EMPTY,
            cx,
            &mut Saturation::default(),
        );
    };
    cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
    let e = cx.ruby_ranges.epoch();
    // Build, extend, cover and replace saturating tab prefixes.
    for range in [0..2, 0..n, 0..3, 1..n, 0..n, 2..n] {
        query(&mut cx, range);
    }
    block_size(
        &p.data,
        0..2,
        &Default::default(),
        &AtomicSizes::EMPTY,
        &mut cx,
        &mut Saturation::default(),
    );
    assert_eq!(cx.ruby_ranges.epoch(), e);
    // A new atomic revision clears every cache.
    let mut atomics = AtomicSizes::new();
    atomics.insert(NodeId(9), crate::AtomicSize::default());
    cx.ruby_ranges.begin(&p.data, &atomics);
    assert_eq!(cx.ruby_ranges.epoch(), e + 1);
    // Vacating the slots invalidates.
    cx.ruby_ranges.vacate_slots();
    assert_eq!(cx.ruby_ranges.epoch(), e + 2);
}

/// A prefix whose early tab steps are clean and a later one saturates:
/// a query charges exactly the saturating steps before its end, whether
/// the prefix computed them now, earlier, or for another start first.
#[test]
fn covered_tab_steps_charge_like_computed_ones() {
    let clean = InlineStyle {
        font_families: vec![FontFamily::Named("Shodo Fixture CJK".into())],
        font_size: 24.0,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size: crate::style::TabSize::Px(40.0),
        ..Default::default()
    };
    let huge = InlineStyle {
        tab_size: crate::style::TabSize::Px(1.0e12),
        ..clean.clone()
    };
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: clean.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    b.push_text(TextSource::Generated { node: NodeId(1) }, "日\t本");
    b.open_inline(NodeId(2), &huge, InlineEdges::default());
    b.push_text(TextSource::Generated { node: NodeId(3) }, "\t語");
    b.close_inline();
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &fonts()).unwrap();
    let tabs: Vec<usize> = p
        .data
        .units
        .iter()
        .enumerate()
        .filter(|(_, u)| matches!(u.kind, UnitKind::Tab))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
    let (first, second) = (tabs[0], tabs[1]);
    let n = p.data.units.len();
    let query = |cx: &mut LayoutContext, range: Range<usize>| {
        let mut sat = Saturation::default();
        width(&p.data, range, &AtomicSizes::EMPTY, cx, &mut sat);
        sat
    };
    cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
    // Clean steps charge nothing, computed or covered.
    assert!(query(&mut cx, 0..first + 1).is_clean());
    assert!(query(&mut cx, 0..second).is_clean());
    // The saturating step charges when computed and again when covered.
    let full = query(&mut cx, 0..n);
    assert!(!full.is_clean());
    assert_eq!(query(&mut cx, 0..n), full);
    // Still charged after the prefix was replaced for another start.
    assert!(!query(&mut cx, 1..n).is_clean());
    assert_eq!(query(&mut cx, 0..n), full);
    // Covered prefix ends before the saturating tab: clean again.
    assert!(query(&mut cx, 0..second).is_clean());
}

/// A Latin paragraph whose ligature and kerning edges need reshape
/// windows (charging the budget) for some ranges, with preserved tabs
/// and optionally one unit whose width saturates.
fn charging_paragraph(tab_size: crate::style::TabSize, saturating_unit: bool) -> Paragraph {
    let fonts = fonts();
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture Latin".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let root = InlineStyle {
        font_families: vec![FontFamily::Named("Shodo Fixture Latin".into())],
        font_size: 12.0,
        overflow_wrap: crate::style::OverflowWrap::Anywhere,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size,
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: root.clone(),
            ..Default::default()
        },
        &Limits::default(),
    );
    for (node, text) in [(1, "f"), (2, "f"), (3, "i"), (4, "\tAVAW\tWAy fi")] {
        b.push_text(
            TextSource::Dom {
                node: NodeId(node),
                offset: 40,
            },
            text,
        );
    }
    let mut p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
    if saturating_unit {
        // Sanitized styles keep every single unit below `LayoutUnit::MAX`;
        // force one so building the range costs saturates.
        let data = std::sync::Arc::get_mut(&mut p.data).unwrap();
        let unit = data
            .units
            .iter()
            .position(|u| matches!(u.kind, UnitKind::Cluster { .. }) && u.text.start > 3)
            .unwrap();
        data.unit_spacing[unit].word = LayoutUnit::MAX;
        let mut build_cx = LayoutContext::new();
        prepare(data, &mut build_cx);
        assert!(
            build_cx.take_warnings().is_empty(),
            "index preparation must defer saturation"
        );
    }
    p
}

/// A block-cache hit charges the reshape budget and saturation exactly as
/// the cold measurement that filled it, and so does a cold measurement
/// after the caches are vacated.
#[test]
fn block_size_charges_the_same_cold_and_warm() {
    let p = charging_paragraph(crate::style::TabSize::Px(40.0), false);
    let n = p.data.units.len();
    let mut cx = LayoutContext::new();
    cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
    let measure = |cx: &mut LayoutContext, range: Range<usize>| {
        cx.begin_reshape_operation();
        let mut sat = Saturation::default();
        let height = block_size(
            &p.data,
            range,
            &Default::default(),
            &AtomicSizes::EMPTY,
            cx,
            &mut sat,
        );
        (height, sat, cx.edge_reshape_spent)
    };
    let mut charged = 0;
    for start in 0..n {
        for end in start + 1..=n {
            let cold = measure(&mut cx, start..end);
            let warm = measure(&mut cx, start..end);
            assert_eq!(cold, warm, "warm {start}..{end}");
            charged += usize::from(cold.2 > 0);
        }
    }
    cx.ruby_ranges.vacate_slots();
    for start in 0..n {
        for end in start + 1..=n {
            let again = measure(&mut cx, start..end);
            let mut fresh = LayoutContext::new();
            fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            assert_eq!(again, measure(&mut fresh, start..end), "{start}..{end}");
        }
    }
    assert!(charged > 0, "some range must charge the reshape budget");
}

/// The block caches stay within their cap. Crossing it clears them before
/// insertion and leaves each query's height, saturation, spent bytes and
/// warnings equal to a context that never cached.
#[test]
fn block_cap_crossing_matches_a_fresh_context() {
    let p = charging_paragraph(crate::style::TabSize::Px(40.0), false);
    let n = p.data.units.len();
    let measure = |cx: &mut LayoutContext, range: Range<usize>| {
        cx.begin_reshape_operation();
        let mut sat = Saturation::default();
        let height = block_size(
            &p.data,
            range,
            &Default::default(),
            &AtomicSizes::EMPTY,
            cx,
            &mut sat,
        );
        (height, sat, cx.edge_reshape_spent, cx.take_warnings())
    };
    let mut capped = LayoutContext::new();
    capped.ruby_ranges.block_cap = Some(2);
    capped.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
    let mut clears = 0;
    for _ in 0..2 {
        for start in 0..n {
            for end in start + 1..=n {
                let before = capped.ruby_ranges.block_entries();
                let got = measure(&mut capped, start..end);
                let after = capped.ruby_ranges.block_entries();
                clears += usize::from(after < before);
                assert!(after <= 2, "{after} entries");
                let mut fresh = LayoutContext::new();
                fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                assert_eq!(got, measure(&mut fresh, start..end), "{start}..{end}");
            }
        }
    }
    assert!(clears > 0, "the cap must be crossed");
}

/// A block-cache entry is measured again when the replay gate refuses its
/// effects, such as when the budget is nearly spent or warning suppression
/// changes. Results, saturation, spent bytes and warnings match a context
/// that never cached the entry, including the next query after a warning.
#[test]
fn refused_block_replays_measure_like_a_fresh_context() {
    let p = charging_paragraph(crate::style::TabSize::Px(40.0), false);
    let n = p.data.units.len();
    let limit = p.data.limits.max_reshape_window_bytes.unwrap() * 64;
    let measure = |cx: &mut LayoutContext, range: Range<usize>| {
        let mut sat = Saturation::default();
        let height = block_size(
            &p.data,
            range,
            &Default::default(),
            &AtomicSizes::EMPTY,
            cx,
            &mut sat,
        );
        (height, sat, cx.edge_reshape_spent, cx.take_warnings())
    };
    // Bring a context to the preset state: spent bytes and suppression.
    let preset = |cx: &mut LayoutContext, spent: u64, suppress: bool| {
        cx.begin_reshape_operation();
        cx.take_warnings();
        cx.warnings.set_max(None);
        cx.edge_reshape_spent = spent;
        if suppress {
            cx.warnings.set_max(Some(0));
            cx.warnings
                .push(crate::limits::WarningKind::Unsupported, "suppress");
            assert!(cx.warnings.is_suppressed());
        }
    };
    let mut refused = 0;
    let mut warned = 0;
    for start in 0..n {
        for end in start + 1..=n {
            let mut warm = LayoutContext::new();
            warm.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            preset(&mut warm, 0, false);
            if measure(&mut warm, start..end).2 == 0 {
                continue;
            }
            for (spent, suppress) in [(limit - 1, false), (0, true)] {
                let mut fresh = LayoutContext::new();
                fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
                preset(&mut warm, spent, suppress);
                preset(&mut fresh, spent, suppress);
                let before = warm.ruby_replay_refusals;
                // Twice: the second query follows a measurement that
                // may have warned (and so was not stored).
                for _ in 0..2 {
                    let got = measure(&mut warm, start..end);
                    let want = measure(&mut fresh, start..end);
                    warned += usize::from(!want.3.is_empty());
                    assert_eq!(got, want, "{start}..{end} {spent} {suppress}");
                }
                refused += warm.ruby_replay_refusals - before;
            }
        }
    }
    assert!(refused > 0, "some replay must be refused");
    assert!(warned > 0, "some refused measurement must warn");
}

/// Width charges depend only on the queried range. Querying ranges
/// forward, backward or repeatedly produces the same value and saturation
/// as measuring each range in a fresh context.
#[test]
fn width_charges_do_not_depend_on_query_order() {
    for (tab_size, saturating_unit) in [
        (crate::style::TabSize::Px(40.0), false),
        (crate::style::TabSize::Px(40.0), true),
        (crate::style::TabSize::Px(1.0e12), false),
    ] {
        let p = charging_paragraph(tab_size, saturating_unit);
        let n = p.data.units.len();
        let mut history = Vec::new();
        for start in 0..n {
            for end in start + 1..=n {
                history.push(start..end);
            }
        }
        let run = |cx: &mut LayoutContext, range: Range<usize>| {
            cx.begin_reshape_operation();
            let mut sat = Saturation::default();
            let value = width(&p.data, range, &AtomicSizes::EMPTY, cx, &mut sat);
            (value, sat, cx.edge_reshape_spent)
        };
        let mut forwards = LayoutContext::new();
        forwards.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let mut backwards = LayoutContext::new();
        backwards.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        let ahead: Vec<_> = history
            .iter()
            .map(|r| run(&mut forwards, r.clone()))
            .collect();
        let mut behind: Vec<_> = history
            .iter()
            .rev()
            .map(|r| run(&mut backwards, r.clone()))
            .collect();
        behind.reverse();
        let mut saturated = false;
        for ((range, a), b) in history.iter().zip(&ahead).zip(&behind) {
            let mut fresh = LayoutContext::new();
            fresh.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
            let alone = run(&mut fresh, range.clone());
            assert_eq!(
                a, &alone,
                "{tab_size:?} {saturating_unit} forwards {range:?}"
            );
            assert_eq!(
                b, &alone,
                "{tab_size:?} {saturating_unit} backwards {range:?}"
            );
            saturated |= !alone.1.is_clean();
        }
        if saturating_unit || tab_size == crate::style::TabSize::Px(1.0e12) {
            assert!(saturated, "{tab_size:?} {saturating_unit}: must saturate");
        }
        if tab_size == crate::style::TabSize::Px(1.0e12) {
            // The first tab's own step saturates, also when the tab is
            // the computed prefix's first step and hangs at the end.
            let tab = p
                .data
                .units
                .iter()
                .position(|u| matches!(u.kind, UnitKind::Tab))
                .unwrap();
            let i = history.iter().position(|r| *r == (0..tab + 1)).unwrap();
            assert!(!ahead[i].1.is_clean(), "{:?}", ahead[i]);
        }
    }
}

/// One paragraph per golden fixture: preserved tabs under different
/// tab sizes, a ligature clipped by the range start, hanging trailing
/// tabs and a tab interval that saturates.
fn tab_golden_paragraphs() -> Vec<(&'static str, Paragraph)> {
    let fonts = fonts();
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Shodo Fixture Latin".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let style = |family: &str, tab_size: crate::style::TabSize| InlineStyle {
        font_families: vec![FontFamily::Named(family.into())],
        font_size: 24.0,
        letter_spacing: 1.5,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        tab_size,
        ..Default::default()
    };
    let build = |root: InlineStyle, texts: &[(u64, &str)]| {
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: root.clone(),
                ..Default::default()
            },
            &Limits::default(),
        );
        for (node, text) in texts {
            b.push_text(
                TextSource::Dom {
                    node: NodeId(*node),
                    offset: 40,
                },
                text,
            );
        }
        b.build(&mut LayoutContext::new(), &fonts).unwrap()
    };
    use crate::style::TabSize;
    vec![
        (
            "cjk",
            build(
                style("Shodo Fixture CJK", TabSize::Px(40.0)),
                &[(1, "日\t本\t\t語\t \t")],
            ),
        ),
        (
            "spaces",
            build(
                style("Shodo Fixture CJK", TabSize::Spaces(3.0)),
                &[(1, "日本\t語\t日")],
            ),
        ),
        (
            "ligature",
            build(
                InlineStyle {
                    font_size: 12.0,
                    letter_spacing: 0.0,
                    overflow_wrap: crate::style::OverflowWrap::Anywhere,
                    ..style("Shodo Fixture Latin", TabSize::Px(40.0))
                },
                &[(1, "f"), (2, "f"), (3, "i"), (4, "\tWW\tW ")],
            ),
        ),
        (
            "huge",
            build(
                style("Shodo Fixture CJK", TabSize::Px(1.0e12)),
                &[(1, "日\t本\t語\t")],
            ),
        ),
    ]
}

/// Value and saturation of every query of a fixed history, one context
/// per fixture (see `tab_golden_paragraphs`).
fn tab_golden() -> String {
    let mut out = String::new();
    for (name, p) in tab_golden_paragraphs() {
        if name == "ligature" {
            assert!(p.data.units.iter().any(|u| {
                u.shared_cluster
                    .as_ref()
                    .is_some_and(|c| c.slices.len() == 3)
            }));
        }
        let n = p.data.units.len();
        let mut history = vec![0..2, 0..n, 0..3, 1..n, 0..n, 2..n, n - 2..n, 1..3, 0..n];
        for start in 0..n {
            for end in start + 1..=n {
                history.push(start..end);
            }
        }
        for end in (1..=n).rev() {
            history.push(0..end);
        }
        let mut cx = LayoutContext::new();
        cx.ruby_ranges.begin(&p.data, &AtomicSizes::EMPTY);
        for range in history {
            let mut sat = Saturation::default();
            let value = Some(
                width(
                    &p.data,
                    range.clone(),
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut sat,
                )
                .raw(),
            );
            out.push_str(&format!(
                "{name} {range:?} {value:?} {} {}\n",
                sat.saturated, sat.non_finite
            ));
        }
    }
    out
}

/// The golden file preserves the previous tab-prefix output. Regenerate it
/// only on purpose with `SHODO_UPDATE_GOLDEN=1`.
#[test]
fn tab_width_queries_match_the_golden_record() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/line/testdata/b7d_tab_golden.txt"
    );
    let got = tab_golden();
    if std::env::var_os("SHODO_UPDATE_GOLDEN").is_some() {
        std::fs::write(path, &got).unwrap();
        panic!("golden updated; rerun without SHODO_UPDATE_GOLDEN");
    }
    let want = std::fs::read_to_string(path).expect("golden file");
    assert_eq!(got, want);
    // A repeated query charges the same as it did the first time,
    // regardless of the queries in between.
    let mut seen = std::collections::HashMap::new();
    for line in want.lines() {
        let mut words = line.splitn(3, ' ');
        let key = (words.next(), words.next());
        let rest = words.next();
        assert_eq!(*seen.entry(key).or_insert(rest), rest, "{line}");
    }
    // The record must exercise saturation, a clipped ligature and tabs.
    assert!(
        want.lines()
            .any(|l| l.starts_with("huge ") && !l.ends_with(" 0 0")),
        "the huge tab size must saturate"
    );
}

#[test]
fn hanging_stops_match_backward_scans_with_and_without_end_edges() {
    use crate::line::whitespace::{scan_obstruction, trailing};

    let fonts = fonts();
    for mode in [BoxDecorationBreak::Slice, BoxDecorationBreak::Clone] {
        for inline_end in [0.0, 2.0] {
            let style = ParagraphStyle {
                root: InlineStyle {
                    white_space_collapse: WhiteSpaceCollapse::Preserve,
                    box_decoration_break: mode,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut b = ParagraphBuilder::new(&style, &Limits::default());
            let mut edges = InlineEdges::default();
            edges.padding.inline_start = 1.0;
            edges.border.inline_end = inline_end;
            b.open_inline(NodeId(1), &style.root, edges);
            b.open_inline(NodeId(2), &style.root, InlineEdges::default());
            b.push_text(
                TextSource::Generated { node: NodeId(3) },
                "中 \t文 \u{200b}",
            );
            b.close_inline();
            b.close_inline();
            b.push_text(TextSource::Generated { node: NodeId(4) }, "  中 ");
            let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
            let data = &p.data;
            let index = data.width_index.as_ref().unwrap();
            assert_eq!(index.obstructed.is_some(), inline_end != 0.0);
            assert_eq!(index.hanging_stop.len(), data.units.len() + 1);
            let mut cx = LayoutContext::new();
            // The suffix's start is independent of the advances supplied to trailing.
            let widths = vec![LayoutUnit::ZERO; data.units.len()];
            for end in 0..=data.units.len() {
                assert_eq!(index.obstructed(end), scan_obstruction(data, end));
                for start in 0..end {
                    let (measured, _) = natural(
                        data,
                        start..end,
                        &AtomicSizes::EMPTY,
                        &mut cx,
                        &mut Saturation::default(),
                    );
                    let (expected, _) = trailing(
                        data,
                        start,
                        end,
                        &widths[start..end],
                        &mut Saturation::default(),
                    );
                    assert_eq!(
                        measured.hang_start, expected,
                        "{mode:?} {inline_end} at {start}..{end}"
                    );
                }
            }
        }
    }
}

#[test]
fn hanging_tables_start_at_the_first_hangable_unit() {
    let fonts = fonts();
    let limits = Limits::default();
    let mut style = ParagraphStyle::default();
    style.root.white_space_collapse = WhiteSpaceCollapse::Preserve;
    for text in ["明細", "明細 数量 ", " 明細"] {
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.push_text(TextSource::Generated { node: NodeId(1) }, text);
        let p = b.build(&mut LayoutContext::new(), &fonts).unwrap();
        let data = &p.data;
        let index = data.width_index.as_ref().unwrap();
        if !text.contains(' ') {
            assert_eq!(index.hanging_advances.capacity(), 0);
            assert_eq!(index.hanging_stop.capacity(), 0);
            continue;
        }
        assert!(!index.hanging_units.is_empty());
        let widths = vec![LayoutUnit::ZERO; data.units.len()];
        let mut cx = LayoutContext::new();
        for end in 1..=data.units.len() {
            for start in 0..end {
                let (measured, _) = natural(
                    data,
                    start..end,
                    &AtomicSizes::EMPTY,
                    &mut cx,
                    &mut Saturation::default(),
                );
                let (expected, _) = super::super::whitespace::trailing(
                    data,
                    start,
                    end,
                    &widths[start..end],
                    &mut Saturation::default(),
                );
                assert_eq!(measured.hang_start, expected);
            }
        }
    }
}

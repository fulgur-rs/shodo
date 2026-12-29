use super::*;
use crate::font::FontFaceDescriptor;
use crate::node::{NodeId, TextSource};
use crate::style::{FontFamily, FontVariation, InlineStyle, ParagraphStyle};
use crate::{AtomicSizes, LayoutContext, ParagraphBuilder};
std::thread_local! {
    pub(super) static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COMBINE_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}
pub(super) fn span_visit() {
    COMBINE_WORK.with(|work| {
        let (searches, spans) = work.get();
        work.set((searches, spans + 1));
    });
}
pub(super) fn range_visit() {
    COMBINE_WORK.with(|work| {
        let (searches, spans) = work.get();
        work.set((searches + 1, spans));
    });
}
fn take_combine_work() -> (usize, usize) {
    COMBINE_WORK.with(|work| work.replace((0, 0)))
}
#[test]
fn empty_combined_cluster_uses_text_start_for_paint_lookup() {
    let source_clusters = [0, 4, 4, 9];
    assert_eq!(
        super::combined_cluster_glyph_index(&(0..0), &(4..8), &source_clusters),
        1
    );
    assert_eq!(
        super::combined_cluster_glyph_index(&(12..13), &(4..8), &source_clusters),
        12
    );
}
fn assert_geometry_clusters_match_public(run: GlyphRunView<'_>) {
    let public = run.clusters().collect::<Vec<_>>();
    let glyphs = run.glyphs().collect::<Vec<_>>();
    let geometry = run.geometry_clusters().collect::<Vec<_>>();
    assert_eq!(geometry.len(), public.len());
    for (geometry, public) in geometry.iter().zip(public) {
        assert_eq!(
            geometry.text.start as usize..geometry.text.end as usize,
            public.text_range
        );
        assert_eq!(geometry.advance.to_bits(), public.advance.to_bits());
        assert_eq!(
            geometry.shaping_advance.to_bits(),
            public.shaping_advance.to_bits()
        );
        let begin = glyphs.partition_point(|g| g.cluster < geometry.text.start);
        let end = glyphs.partition_point(|g| g.cluster < geometry.text.end);
        assert_eq!(
            geometry.glyphs.end - geometry.glyphs.start,
            (end - begin) as u32
        );
        assert_eq!(
            geometry.first_glyph_id,
            glyphs.get(begin).map(|g| g.id).filter(|_| begin < end)
        );
    }
}
fn tcy_lines(
    count: usize,
    mode: crate::geometry::WritingMode,
    direction: crate::geometry::Direction,
) -> Vec<Line> {
    use crate::style::{TextCombineUpright, WordBreak};
    let limits = Default::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "TCY".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let style = ParagraphStyle {
        writing_mode: mode,
        direction,
        root: InlineStyle {
            direction,
            font_families: vec![FontFamily::Named("TCY".into())],
            font_size: 16.0,
            word_break: WordBreak::BreakAll,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut builder = ParagraphBuilder::new(&style, &limits);
    for i in 0..count {
        let combined = InlineStyle {
            font_size: if i % 2 == 0 { 16.0 } else { 20.0 },
            text_combine_upright: TextCombineUpright::All,
            ..style.root.clone()
        };
        builder
            .open_inline(NodeId(10_000 + i as u64), &combined, Default::default())
            .push_text(
                TextSource::Dom {
                    node: NodeId(i as u64 + 1),
                    offset: 0,
                },
                "12",
            )
            .close_inline();
    }
    let paragraph = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
    assert_eq!(paragraph.data.combine_spans.len(), count);
    let lines = paragraph.break_all(
        &mut LayoutContext::new(),
        &Default::default(),
        20.0,
        &AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), count, "one real TCY box must fit per line");
    assert!(lines.iter().all(|line| line.text_combinations().len() == 1));
    lines
}
#[test]
fn paint_geometry_matches_hit_without_building_navigation_indexes() {
    use crate::geometry::{Direction, WritingMode};
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        for direction in [Direction::Ltr, Direction::Rtl] {
            for line in tcy_lines(3, mode, direction) {
                INDEX_BUILDS.with(|count| count.set(0));
                let index = LineIndex::new(0, &line);
                assert_eq!(INDEX_BUILDS.with(|count| count.get()), 1);
                let expected: Vec<_> = index
                    .segments
                    .into_iter()
                    .map(|s| (s.text, s.rect))
                    .collect();
                INDEX_BUILDS.with(|count| count.set(0));
                let actual: Vec<_> = crate::hit::paint_segments(&line).collect();
                assert_eq!(actual, expected);
                assert!(!actual.is_empty());
                assert_eq!(
                    INDEX_BUILDS.with(|count| count.get()),
                    0,
                    "paint constructed a navigation index only to discard it"
                );
            }
        }
    }
}
#[test]
fn cuts_borrow_finalized_line_data() {
    use crate::geometry::{Direction, WritingMode};
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        for direction in [Direction::Ltr, Direction::Rtl] {
            let lines = tcy_lines(3, mode, direction);
            let line = &lines[1];
            let all = line.data.breaks.caret_cuts();
            let original = (all.as_ptr(), all.len());
            for (text, expected) in [
                (2..4, vec![2, 3, 4]),
                (3..4, vec![3, 4]),
                (3..3, vec![3]),
                (u32::MAX..u32::MAX, vec![]),
            ] {
                let cuts = caret_cuts(line, &text);
                assert_eq!(cuts, expected);
                let begin = all.partition_point(|c| *c < text.start);
                assert_eq!(
                    cuts.as_ptr(),
                    all[begin..].as_ptr(),
                    "selected caret cuts must borrow finalized line data"
                );
            }
            assert_eq!((all.as_ptr(), all.len()), original);
        }
    }
}
#[test]
fn tcy_hit_index_work_tracks_line_spans_instead_of_paragraph_spans() {
    use crate::geometry::{Direction, WritingMode};
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        for direction in [Direction::Ltr, Direction::Rtl] {
            for count in [64, 128, 256] {
                let lines = tcy_lines(count, mode, direction);
                take_combine_work();
                let layout = super::super::LineLayout::new(&lines);
                let (searches, spans) = take_combine_work();
                println!(
                    "TCY {mode:?}/{direction:?}: {count} lines, {searches} span-range comparisons, {spans} spans"
                );
                // At most the own span and its two touching neighbors.
                assert!(spans >= count, "work counter must observe real spans");
                assert!(spans <= 3 * count, "{count} lines examined {spans} spans");
                // Two binary searches into at most 256 spans plus visits.
                assert!(searches > 0, "work counter must observe range searches");
                assert!(searches + spans <= 32 * count);
                assert_eq!(layout.index.len(), count);
            }
        }
    }
}
#[test]
fn tcy_hit_groups_keep_closed_caret_endpoints_at_line_boundaries() {
    use crate::geometry::{Direction, WritingMode};
    let expected = [
        vec![(16.0, vec![0, 1, 2]), (20.0, vec![2])],
        vec![(16.0, vec![2]), (20.0, vec![2, 3, 4]), (16.0, vec![4])],
        vec![(20.0, vec![4]), (16.0, vec![4, 5, 6])],
    ];
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        for direction in [Direction::Ltr, Direction::Rtl] {
            let lines = tcy_lines(3, mode, direction);
            let layout = super::super::LineLayout::new(&lines);
            for (line, want) in expected.iter().enumerate() {
                let index = &layout.index[line];
                let actual: Vec<_> = index
                    .combined
                    .iter()
                    .map(|group| {
                        let mut offsets: Vec<_> = group
                            .stops
                            .iter()
                            .map(|i| index.stops[*i].position.offset)
                            .collect();
                        offsets.sort_unstable();
                        (group.rect.block_size, offsets)
                    })
                    .collect();
                assert_eq!(&actual, want, "{mode:?}/{direction:?} line {line}");
            }
        }
    }
}

#[test]
fn line_geometry_bypasses_public_cluster_iterator() {
    let limits = Default::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Geometry".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let style = ParagraphStyle {
        root: InlineStyle {
            font_families: vec![FontFamily::Named("Geometry".into())],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut builder = ParagraphBuilder::new(&style, &limits);
    let text = format!("a\u{301} ffi {}", "a".repeat(64));
    builder.push_text(TextSource::Generated { node: NodeId(1) }, &text);
    let paragraph = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
    let lines = paragraph.break_all(
        &mut LayoutContext::new(),
        &Default::default(),
        10000.0,
        &AtomicSizes::EMPTY,
    );
    for run in lines
        .iter()
        .flat_map(Line::fragments)
        .filter_map(|fragment| match fragment {
            Fragment::GlyphRun(run) => Some(run),
            _ => None,
        })
    {
        assert_geometry_clusters_match_public(run);
    }

    paragraph
        .data
        .cluster_queries
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let layout = super::super::LineLayout::new(&lines);

    assert!(!layout.index[0].segments.is_empty());
    assert_eq!(
        paragraph
            .data
            .cluster_queries
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "hit geometry must not construct public Cluster values"
    );

    let mut builder = ParagraphBuilder::new(&style, &limits);
    builder.push_text(TextSource::Generated { node: NodeId(2) }, "of\u{ad}fice");
    let paragraph = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
    let lines = paragraph.break_all(
        &mut LayoutContext::new(),
        &Default::default(),
        24.0,
        &AtomicSizes::EMPTY,
    );
    assert!(lines.iter().any(|line| line.overlay.is_some()));
    for run in lines
        .iter()
        .flat_map(Line::fragments)
        .filter_map(|fragment| match fragment {
            Fragment::GlyphRun(run) => Some(run),
            _ => None,
        })
    {
        assert_geometry_clusters_match_public(run);
    }
    paragraph
        .data
        .cluster_queries
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let layout = super::super::LineLayout::new(&lines);
    assert_eq!(
        paragraph
            .data
            .cluster_queries
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "overlay hit geometry must also use raw cluster ranges"
    );
    assert!(!layout.index.is_empty());

    let reading = InlineStyle {
        font_size: 24.0,
        ..style.root.clone()
    };
    let ruby = crate::Ruby::new(
        vec![crate::RubyBase {
            node: NodeId(10),
            content: crate::RubyContent::text(
                TextSource::Generated { node: NodeId(10) },
                "A",
                &style.root,
                &limits,
            ),
            align: crate::RubyAlign::SpaceAround,
        }],
        vec![crate::RubyLevel {
            annotations: vec![crate::RubyAnnotation {
                node: NodeId(11),
                content: crate::RubyContent::text(
                    TextSource::Generated { node: NodeId(11) },
                    "MMMM",
                    &reading,
                    &limits,
                ),
                span: crate::RubySpan::All,
                visibility: crate::RubyVisibility::Visible,
            }],
            style: crate::RubyStyle {
                overhang: crate::RubyOverhang::None,
                ..Default::default()
            },
        }],
    )
    .unwrap();
    let mut builder = ParagraphBuilder::new(&style, &limits);
    builder.push_ruby(NodeId(12), &style.root, ruby);
    let paragraph = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
    let lines = paragraph.break_all(
        &mut LayoutContext::new(),
        &Default::default(),
        10000.0,
        &AtomicSizes::EMPTY,
    );
    let range = lines[0].text_range();
    let padding = lines[0].ruby_caret_padding(&(range.start as u32..range.end as u32));
    assert!(
        padding.0 > 0.0 || padding.1 > 0.0,
        "fixture must create ruby padding: {padding:?}, {:?}",
        lines[0].extras.ruby_caret_gaps
    );
    for run in lines
        .iter()
        .flat_map(Line::fragments)
        .filter_map(|fragment| match fragment {
            Fragment::GlyphRun(run) => Some(run),
            _ => None,
        })
    {
        assert_geometry_clusters_match_public(run);
    }
    paragraph
        .data
        .cluster_queries
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let layout = super::super::LineLayout::new(&lines);
    assert_eq!(
        paragraph
            .data
            .cluster_queries
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "ruby hit geometry must use raw cluster ranges"
    );
    assert_eq!(layout.index.len(), 1);

    for mode in [
        crate::geometry::WritingMode::VerticalRl,
        crate::geometry::WritingMode::VerticalLr,
    ] {
        for direction in [
            crate::geometry::Direction::Ltr,
            crate::geometry::Direction::Rtl,
        ] {
            let lines = tcy_lines(3, mode, direction);
            for run in
                lines
                    .iter()
                    .flat_map(Line::fragments)
                    .filter_map(|fragment| match fragment {
                        Fragment::GlyphRun(run) => Some(run),
                        _ => None,
                    })
            {
                assert_geometry_clusters_match_public(run);
            }
            let data = &lines[0].data;
            data.cluster_queries
                .store(0, std::sync::atomic::Ordering::Relaxed);
            let layout = super::super::LineLayout::new(&lines);
            assert_eq!(
                data.cluster_queries
                    .load(std::sync::atomic::Ordering::Relaxed),
                0,
                "combined hit geometry must use raw cluster ranges"
            );
            assert_eq!(layout.index.len(), 3);
        }
    }
}

fn synthetic_font(format: u16, bad: bool) -> Vec<u8> {
    let bytes = crate::test_support::fonts::LATIN;
    let glyph = 367u16;
    let mut gdef = Vec::new();
    for word in [1u16, 3, 0, 0, 18, 0, 0] {
        gdef.extend(word.to_be_bytes());
    }
    let coverage = if format == 3 { 28u16 } else { 20 };
    gdef.extend((18u32 + coverage as u32 + 6).to_be_bytes());
    for word in [
        coverage,
        1,
        6,
        2,
        6,
        10,
        1,
        200,
        format,
        if bad { 30000 } else { 400 },
    ] {
        gdef.extend(word.to_be_bytes());
    }
    if format == 3 {
        for word in [6u16, 0, 0, 0x8000] {
            gdef.extend(word.to_be_bytes());
        }
    }
    for word in [1u16, 1, glyph] {
        gdef.extend(word.to_be_bytes());
    }
    gdef.extend(1u16.to_be_bytes());
    gdef.extend(12u32.to_be_bytes());
    gdef.extend(1u16.to_be_bytes());
    gdef.extend(22u32.to_be_bytes());
    for word in [1u16, 1, 0, 16384, 16384, 1, 1, 1, 0, 50] {
        gdef.extend(word.to_be_bytes());
    }
    let fvar = crate::font::sfnt::fvar_table(&[(*b"wght", [100, 400, 900])]);
    let mut tables: Vec<_> = crate::font::sfnt::read_sfnt_tables(bytes)
        .into_iter()
        .filter(|(tag, _)| !matches!(tag, b"GDEF" | b"fvar"))
        .collect();
    tables.push((*b"GDEF", gdef));
    tables.push((*b"fvar", fvar));
    tables.sort_by_key(|v| v.0);
    crate::font::sfnt::build_sfnt(&tables)
}
#[test]
fn combined_ligature_carets_follow_gdef_under_horizontal_compression() {
    use crate::geometry::{Direction, WritingMode};
    use crate::style::TextCombineUpright;
    for mode in [WritingMode::VerticalRl, WritingMode::VerticalLr] {
        for direction in [Direction::Ltr, Direction::Rtl] {
            let limits = Default::default();
            let fonts = crate::test_support::fonts::collection(&limits);
            fonts
                .register_face(
                    synthetic_font(1, false),
                    0,
                    FontFaceDescriptor {
                        family: "Caret".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            let style = ParagraphStyle {
                writing_mode: mode,
                direction,
                root: InlineStyle {
                    direction,
                    font_families: vec![FontFamily::Named("Caret".into())],
                    font_size: 20.0,
                    text_combine_upright: TextCombineUpright::All,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut builder = ParagraphBuilder::new(&style, &limits);
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "ffiMMMM");
            let p = builder.build(&mut LayoutContext::new(), &fonts).unwrap();
            let lines = p.break_all(
                &mut LayoutContext::new(),
                &Default::default(),
                100.0,
                &AtomicSizes::EMPTY,
            );
            let run = lines[0]
                .fragments()
                .find_map(|f| match f {
                    Fragment::GlyphRun(run) => Some(run),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                run.glyphs().next().unwrap().id,
                367,
                "fixture must form the actual ffi ligature"
            );
            let scale = run.glyph_transform().block_x.abs();
            assert!(scale < 1.0, "remaining M characters force real compression");
            let layout = super::super::LineLayout::new(&lines);
            let at = |offset| {
                layout
                    .caret(TextPosition {
                        line: 0,
                        offset,
                        affinity: Affinity::Downstream,
                    })
                    .unwrap()
                    .rect
                    .block_start
            };
            // The synthetic font declares 200/400-unit caret positions,
            // unlike a proportional third of the ffi advance.
            assert!(((at(1) - at(0)).abs() - 4.0 * scale).abs() < 0.032);
            assert!(((at(2) - at(0)).abs() - 8.0 * scale).abs() < 0.032);
            let spans = layout.paint_spans(0).unwrap();
            assert_eq!(spans[0].text_range, 0..1);
            assert_eq!(spans[1].text_range, 1..2);
            assert!((spans[0].rect.block_size - 4.0 * scale).abs() < 0.032);
            assert!((spans[1].rect.block_size - 4.0 * scale).abs() < 0.032);
        }
    }
}

#[test]
fn gdef_carets_scale_and_apply_actual_variation_with_safe_fallbacks() {
    for format in [1u16, 2, 3] {
        for bad in [false, true] {
            for size in [20.0, 40.0] {
                let limits = Default::default();
                let fonts = crate::test_support::fonts::collection(&limits);
                fonts
                    .register_face(
                        synthetic_font(format, bad),
                        0,
                        FontFaceDescriptor {
                            family: "Caret".into(),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                let root = InlineStyle {
                    font_families: vec![FontFamily::Named("Caret".into())],
                    font_size: size,
                    font_variations: vec![FontVariation {
                        tag: *b"wght",
                        value: 900.0,
                    }],
                    ..Default::default()
                };
                let mut b = ParagraphBuilder::new(
                    &ParagraphStyle {
                        root,
                        ..Default::default()
                    },
                    &limits,
                );
                b.push_text(TextSource::Generated { node: NodeId(1) }, "ffi");
                let lines = b
                    .build(&mut LayoutContext::new(), &fonts)
                    .unwrap()
                    .break_all(
                        &mut LayoutContext::new(),
                        &Default::default(),
                        1000.0,
                        &AtomicSizes::EMPTY,
                    );
                let layout = super::super::LineLayout::new(&lines);
                let at = |offset| {
                    layout
                        .caret(TextPosition {
                            line: 0,
                            offset,
                            affinity: Affinity::Downstream,
                        })
                        .unwrap()
                        .rect
                        .inline_start
                };
                let (first, second) = if format == 2 || bad {
                    (
                        lines[0].inline_size() / 3.0,
                        lines[0].inline_size() * 2.0 / 3.0,
                    )
                } else {
                    (size * 0.2, size * if format == 3 { 0.45 } else { 0.4 })
                };
                assert!(
                    (at(1) - first).abs() < 0.032,
                    "format {format},bad {bad},size {size}:{} vs {first}",
                    at(1)
                );
                assert!(
                    (at(2) - second).abs() < 0.032,
                    "format {format},bad {bad},size {size}:{} vs {second}",
                    at(2)
                );
                let spans = layout.paint_spans(0).unwrap();
                assert_eq!(spans.len(), 3);
                assert_eq!(spans[0].text_range, 0..1);
                assert_eq!(spans[1].text_range, 1..2);
                assert!((spans[0].rect.inline_size - first).abs() < 0.032);
                assert!((spans[1].rect.inline_size - (second - first)).abs() < 0.032);
            }
        }
    }
}

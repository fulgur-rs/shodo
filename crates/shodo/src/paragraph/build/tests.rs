use super::*;
use crate::AtomicSizes;
use crate::font::{FontFaceDescriptor, FontId};
use crate::geometry::LogicalRect;
use crate::hit::{LineLayout, TextPosition};
use crate::limits::{Limits, WarningSink};
use crate::mapping::Affinity;
use crate::node::{NodeId, TextSource};
use crate::style::{
    FontFamily, FontMetricKind, FontSizeAdjust, FontVariation, InlineStyle, LineOptions,
    ParagraphStyle, TextCombineUpright,
};

fn fonts() -> (FontCollection, FontId) {
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let latin = fonts
        .register_face(
            crate::test_support::fonts::LATIN.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Latin".into(),
                ..Default::default()
            },
        )
        .unwrap();
    (fonts, latin)
}

fn font_style(family: &str) -> InlineStyle {
    InlineStyle {
        font_families: vec![FontFamily::Named(family.into())],
        ..Default::default()
    }
}

fn build_paint_variants(count: usize, fonts: &FontCollection) -> crate::Paragraph {
    let limits = Limits::default();
    let mut root = font_style("Latin");
    root.paint.color = [255, 0, 255, 255];
    let paragraph_style = ParagraphStyle {
        root: root.clone(),
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&paragraph_style, &limits);
    for i in 0..count {
        let mut paint = root.clone();
        paint.paint.color = [i as u8, (i >> 8) as u8, 17, 255];
        let node = NodeId(i as u64 + 1);
        builder
            .open_inline(node, &paint, Default::default())
            .push_text(TextSource::Generated { node }, "a")
            .close_inline();
    }
    builder
        .build(&mut crate::LayoutContext::new(), fonts)
        .unwrap()
}

fn assert_metrics_equal(
    actual: crate::line::font_metrics::StyleMetrics,
    expected: crate::line::font_metrics::StyleMetrics,
) {
    assert_eq!(actual.font, expected.font);
    assert_eq!(actual.size, expected.size);
    assert_eq!(actual.metrics, expected.metrics);
    assert_eq!(actual.vertical_metrics, expected.vertical_metrics);
    assert_eq!(actual.space, expected.space);
    assert_eq!(actual.ch, expected.ch);
    assert_eq!(actual.ic, expected.ic);
}

fn assert_data_metrics_match(data: &crate::paragraph::ParagraphData, fonts: &FontCollection) {
    assert_eq!(data.style_metrics.len(), data.styles.len());
    let mut warnings = WarningSink::default();
    for (style, actual) in data.styles.iter().zip(&data.style_metrics) {
        let expected = crate::line::font_metrics::resolve(fonts, style, &mut warnings);
        assert_metrics_equal(*actual, expected);
    }
    assert!(warnings.as_slice().is_empty());
}

fn pos(offset: u32) -> TextPosition {
    TextPosition {
        line: 0,
        offset,
        affinity: Affinity::Downstream,
    }
}

#[test]
fn combine_free_paragraphs_have_no_combine_spans() {
    let (fonts, _) = fonts();
    let root = font_style("Latin");
    let paragraph_style = ParagraphStyle {
        root,
        ..Default::default()
    };

    for (text, has_first_line) in [("a b c".to_owned(), false), ("a b c ".repeat(128), true)] {
        let mut style = paragraph_style.clone();
        if has_first_line {
            style.first_line = Some(style.root.clone());
        }
        let mut builder = crate::ParagraphBuilder::new(&style, &Limits::default());
        builder.push_text(TextSource::Generated { node: NodeId(1) }, &text);

        let paragraph = builder
            .build(&mut crate::LayoutContext::new(), &fonts)
            .unwrap();

        assert!(paragraph.data.combine_spans.is_empty());
        assert!(!paragraph.data.breaks.opportunities.is_empty());
        assert!(!paragraph.data.units.is_empty());
        if has_first_line {
            let alternate = paragraph.data.first_line.as_ref().unwrap();
            assert!(alternate.data.combine_spans.is_empty());
        }
        assert!(
            paragraph
                .data
                .units
                .iter()
                .all(|unit| unit.combine.is_none()),
            "len={}",
            text.len()
        );
    }
}

#[test]
fn empty_and_horizontal_disabled_tcy_have_no_combine_spans() {
    let (fonts, _) = fonts();
    let limits = Limits::default();
    let empty_style = ParagraphStyle {
        root: font_style("Latin"),
        ..Default::default()
    };
    let empty = crate::ParagraphBuilder::new(&empty_style, &limits);

    let empty = empty
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    assert!(empty.data.combine_spans.is_empty());

    let mut root = font_style("Latin");
    root.text_combine_upright = TextCombineUpright::All;
    let horizontal_style = ParagraphStyle {
        root,
        writing_mode: WritingMode::HorizontalTb,
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&horizontal_style, &limits);
    builder.push_text(TextSource::Generated { node: NodeId(1) }, "12");

    let horizontal = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    assert!(horizontal.data.combine_spans.is_empty());
    assert!(
        horizontal
            .data
            .units
            .iter()
            .all(|unit| unit.combine.is_none())
    );
    assert!(horizontal.warnings().is_empty());
}

#[test]
fn tcy_spans_mark_member_units_and_breaks() {
    let (fonts, _) = fonts();
    let root = font_style("Latin");
    let mut paragraph_style = ParagraphStyle {
        root: root.clone(),
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    paragraph_style.root.text_combine_upright = TextCombineUpright::None;
    let mut combined = root;
    combined.text_combine_upright = TextCombineUpright::All;
    let mut builder = crate::ParagraphBuilder::new(&paragraph_style, &Limits::default());
    builder.push_text(TextSource::Generated { node: NodeId(1) }, "a");
    for (node, text) in [(NodeId(2), "12"), (NodeId(4), "34")] {
        builder
            .open_inline(node, &combined, Default::default())
            .push_text(TextSource::Generated { node }, text)
            .close_inline();
        if node == NodeId(2) {
            builder.push_text(TextSource::Generated { node: NodeId(3) }, "b");
        }
    }
    builder.push_text(TextSource::Generated { node: NodeId(5) }, "c");

    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();

    assert_eq!(paragraph.data.combine_spans.len(), 2);
    let mut interior_opportunities = 0;
    for opportunity in &paragraph.data.breaks.opportunities {
        if paragraph
            .data
            .combine_spans
            .iter()
            .any(|span| span.text.start < opportunity.offset && opportunity.offset < span.text.end)
        {
            interior_opportunities += 1;
            assert_eq!(
                opportunity.class,
                crate::analysis::units::BreakClass::Prohibited
            );
            assert!(!opportunity.min_content);
        }
    }
    assert_eq!(interior_opportunities, 2);
    let mut saturation = crate::geometry::Saturation::default();
    for (span_index, span) in paragraph.data.combine_spans.iter().enumerate() {
        let span_units = &paragraph.data.units[span.units.clone()];
        assert!(!span_units.is_empty());
        for unit in span_units {
            assert_eq!(unit.combine, Some(span_index as u32));
            assert_eq!(unit.level, 0);
            if unit.text.end < span.text.end {
                assert_eq!(
                    unit.break_after,
                    crate::analysis::units::BreakClass::Prohibited
                );
                assert!(!unit.emergency_min_content);
                assert_eq!(unit.slice_advance, crate::geometry::LayoutUnit::ZERO);
            }
        }
        assert_eq!(
            span_units.last().unwrap().slice_advance,
            crate::geometry::LayoutUnit::from_f32_round(span.em, &mut saturation)
        );
    }
}

#[test]
fn combine_free_build_keeps_rejection_warnings_and_override_callback() {
    use std::sync::{Arc, Mutex};

    let (fonts, _) = fonts();
    let mut root = font_style("Latin");
    root.text_combine_upright = TextCombineUpright::All;
    let paragraph_style = ParagraphStyle {
        root: root.clone(),
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&paragraph_style, &Limits::default());
    builder.push_text(TextSource::Generated { node: NodeId(1) }, "12");
    builder.open_inline(NodeId(2), &root, Default::default());
    builder.push_text(TextSource::Generated { node: NodeId(3) }, "34");
    builder.close_inline();
    let visited = Arc::new(Mutex::new(Vec::new()));
    let callback_visits = Arc::clone(&visited);
    builder.with_line_break_override(move |context| {
        callback_visits.lock().unwrap().push(context.offset);
        crate::LineBreakOverride::Prohibit
    });

    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();

    assert!(paragraph.data.combine_spans.is_empty());
    assert_eq!(*visited.lock().unwrap(), vec![1, 2, 3]);
    assert_eq!(
        paragraph.data.breaks.at(1).class,
        crate::analysis::units::BreakClass::Prohibited
    );
    assert_eq!(
        paragraph
            .warnings()
            .iter()
            .filter(|warning| warning.message.contains("text-combine-upright"))
            .count(),
        2
    );
}

#[test]
fn paint_only_styles_resolve_once_and_keep_geometry_and_paint() {
    for count in [1, 64, 1024] {
        let (fonts, _) = fonts();
        crate::line::font_metrics::resolve_counts::reset();
        let painted = build_paint_variants(count, &fonts);
        let (resolves, _) = crate::line::font_metrics::resolve_counts::snapshot();
        assert_eq!(resolves, 1, "paint-only styles={count}");
        assert_data_metrics_match(&painted.data, &fonts);
        assert!(painted.warnings().is_empty());

        let text = "a".repeat(count);
        let plain_style = ParagraphStyle {
            root: font_style("Latin"),
            ..Default::default()
        };
        let mut plain_builder = crate::ParagraphBuilder::new(&plain_style, &Limits::default());
        plain_builder.push_text(
            TextSource::Generated {
                node: NodeId(99_999),
            },
            &text,
        );
        let plain = plain_builder
            .build(&mut crate::LayoutContext::new(), &fonts)
            .unwrap();
        let lines = painted.break_all(
            &mut crate::LayoutContext::new(),
            &LineOptions::default(),
            1_000_000.0,
            &AtomicSizes::EMPTY,
        );
        let plain_lines = plain.break_all(
            &mut crate::LayoutContext::new(),
            &LineOptions::default(),
            1_000_000.0,
            &AtomicSizes::EMPTY,
        );
        assert_eq!(lines.len(), 1, "paint-only styles={count}");
        assert_eq!(plain_lines.len(), 1, "plain reference styles={count}");
        let paint_spans = lines[0].paint_spans();
        assert_eq!(paint_spans.len(), count, "paint-only styles={count}");
        for (i, span) in paint_spans.iter().enumerate() {
            assert_eq!(span.text_range, i..i + 1, "paint-only styles={count}");
            assert_eq!(
                span.style.color,
                [i as u8, (i >> 8) as u8, 17, 255],
                "paint-only styles={count}"
            );
        }

        let layout = LineLayout::new(&lines);
        let plain_layout = LineLayout::new(&plain_lines);
        for offset in [0, 1, (count / 2) as u32, count as u32] {
            assert_eq!(layout.caret(pos(offset)), plain_layout.caret(pos(offset)));
        }
        for (i, span) in paint_spans.iter().enumerate() {
            assert_eq!(
                layout.selection_rects(pos(i as u32), pos(i as u32 + 1)),
                plain_layout.selection_rects(pos(i as u32), pos(i as u32 + 1)),
                "selection geometry at {i}, styles={count}"
            );
            assert_eq!(
                span.rect,
                plain_layout
                    .selection_rects(pos(i as u32), pos(i as u32 + 1))
                    .first()
                    .copied()
                    .unwrap_or(LogicalRect::default()),
                "paint geometry at {i}, styles={count}"
            );
        }
    }
}

#[test]
fn styles_with_distinct_font_sizes_resolve_once_per_metric_key() {
    let (fonts, _) = fonts();
    let root = font_style("Latin");
    let paragraph_style = ParagraphStyle {
        root: root.clone(),
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&paragraph_style, &Limits::default());
    for i in 0..32 {
        let mut style = root.clone();
        style.font_size = 17.0 + i as f32;
        let node = NodeId(i as u64 + 1);
        builder
            .open_inline(node, &style, Default::default())
            .push_text(TextSource::Generated { node }, "a")
            .close_inline();
    }
    crate::line::font_metrics::resolve_counts::reset();
    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    let (resolves, _) = crate::line::font_metrics::resolve_counts::snapshot();
    assert_eq!(resolves, paragraph.data.styles.len());
    assert_data_metrics_match(&paragraph.data, &fonts);
}

fn variable_font(bytes: &[u8]) -> Vec<u8> {
    let mut tables = crate::font::sfnt::read_sfnt_tables(bytes);
    let fvar =
        crate::font::sfnt::fvar_table(&[(*b"wght", [100, 400, 900]), (*b"opsz", [8, 12, 72])]);
    tables.push((*b"fvar", fvar));
    crate::font::sfnt::build_sfnt(&tables)
}

#[test]
fn first_line_ruby_variations_size_adjust_and_fallback_keep_metrics() {
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let variable_id = fonts
        .register_face(
            variable_font(crate::test_support::fonts::LATIN),
            0,
            FontFaceDescriptor {
                family: "Variable".into(),
                weight: (100.0, 900.0),
                ..Default::default()
            },
        )
        .unwrap();
    let cjk_id = fonts
        .register_face(
            crate::test_support::fonts::CJK.to_vec(),
            0,
            FontFaceDescriptor {
                family: "CJK".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let mut normal = InlineStyle {
        font_families: vec![
            FontFamily::Named("Variable".into()),
            FontFamily::Named("CJK".into()),
        ],
        font_weight: 400.0,
        font_optical_sizing: true,
        ..Default::default()
    };
    normal.font_size_adjust = Some(FontSizeAdjust {
        metric: FontMetricKind::ChWidth,
        value: 1.1,
    });
    let mut first_line = normal.clone();
    first_line.font_weight = 900.0;
    first_line.font_optical_sizing = false;
    first_line.font_variations = vec![
        FontVariation {
            tag: *b"wght",
            value: 900.0,
        },
        FontVariation {
            tag: *b"opsz",
            value: 48.0,
        },
    ];
    let paragraph_style = ParagraphStyle {
        root: normal.clone(),
        first_line: Some(first_line),
        ..Default::default()
    };

    let base_content = crate::RubyContent::text(
        TextSource::Generated { node: NodeId(10) },
        "a",
        &normal,
        &limits,
    );
    let mut annotation_style = font_style("CJK");
    annotation_style.font_size_adjust = Some(FontSizeAdjust {
        metric: FontMetricKind::IcWidth,
        value: 1.15,
    });
    let annotation_content = crate::RubyContent::text(
        TextSource::Generated { node: NodeId(11) },
        "水",
        &annotation_style,
        &limits,
    );
    let ruby = crate::Ruby::new(
        vec![crate::RubyBase {
            node: NodeId(10),
            content: base_content,
            align: Default::default(),
        }],
        vec![crate::RubyLevel {
            annotations: vec![crate::RubyAnnotation {
                node: NodeId(11),
                content: annotation_content,
                span: Default::default(),
                visibility: Default::default(),
            }],
            style: Default::default(),
        }],
    )
    .unwrap();

    let mut builder = crate::ParagraphBuilder::new(&paragraph_style, &limits);
    builder
        .push_text(TextSource::Generated { node: NodeId(1) }, "a水")
        .push_ruby(NodeId(12), &normal, ruby);
    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    assert_data_metrics_match(&paragraph.data, &fonts);
    let first_data = &paragraph.data.first_line.as_ref().unwrap().data;
    assert_data_metrics_match(first_data, &fonts);
    let lane = &paragraph.data.ruby.containers[0].lanes[0].paragraph;
    assert_data_metrics_match(&lane.data, &fonts);
    assert!(paragraph.data.runs.iter().any(|run| run.font == cjk_id));
    assert!(
        paragraph
            .data
            .runs
            .iter()
            .any(|run| run.font == variable_id)
    );
    assert!(paragraph.data.runs.iter().any(|run| {
        run.font == variable_id && run.instance.variations.iter().any(|v| v.tag == *b"opsz")
    }));
    assert!(first_data.runs.iter().any(|run| {
        run.font == variable_id
            && run
                .instance
                .variations
                .iter()
                .any(|v| v.tag == *b"opsz" && v.value == 48.0)
    }));
    assert!(lane.data.style_metrics[0].ic > 0.0);
    assert!(paragraph.data.style_metrics[0].ch > 0.0);
    assert!(paragraph.warnings().is_empty());
}

#[test]
fn warning_producing_empty_styles_match_uncached_warning_sequence() {
    let limits = Limits::default();
    let (fonts, _) = fonts();
    let mut root = font_style("Latin");
    root.font_size_adjust = Some(FontSizeAdjust {
        metric: FontMetricKind::IcHeight,
        value: 1.0,
    });
    let paragraph_style = ParagraphStyle {
        root: root.clone(),
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&paragraph_style, &limits);
    for (i, color) in [[1, 2, 3, 255], [4, 5, 6, 255]].into_iter().enumerate() {
        let mut style = root.clone();
        style.paint.color = color;
        builder
            .open_inline(NodeId(i as u64 + 1), &style, Default::default())
            .close_inline();
    }
    crate::line::font_metrics::resolve_counts::reset();
    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    let (resolves, _) = crate::line::font_metrics::resolve_counts::snapshot();
    assert_eq!(resolves, paragraph.data.styles.len());

    let mut uncached_warnings = WarningSink::new(limits.max_warnings);
    for style in paragraph.data.styles.iter() {
        crate::line::font_metrics::resolve(&fonts, style, &mut uncached_warnings);
    }
    assert_eq!(paragraph.warnings(), uncached_warnings.as_slice());
    assert!(paragraph.warnings().iter().any(|warning| {
        warning.kind == crate::limits::WarningKind::Unsupported
            && warning
                .message
                .contains("font-size-adjust metric unavailable")
    }));
}

fn first_line_ligature_paragraph(first: InlineStyle, fonts: &FontCollection) -> crate::Paragraph {
    let limits = Limits::default();
    let style = ParagraphStyle {
        root: font_style("Latin"),
        first_line: Some(first),
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    builder.push_text(TextSource::Generated { node: NodeId(1) }, "office office");
    builder
        .build(&mut crate::LayoutContext::new(), fonts)
        .unwrap()
}

#[test]
fn first_line_with_matching_ligatures_leaves_normal_ligatures_whole() {
    let (fonts, _) = fonts();
    let mut first = font_style("Latin");
    first.font_size = 32.;
    let p = first_line_ligature_paragraph(first, &fonts);
    let alternate = &p.data.first_line.as_ref().unwrap().data;
    let ligature = |data: &ParagraphData| {
        data.units.iter().any(|u| {
            matches!(u.kind, crate::analysis::units::UnitKind::Cluster { .. })
                && u.text.end - u.text.start > 1
        })
    };
    assert!(ligature(&p.data) && ligature(alternate));
    for data in [&p.data, alternate] {
        assert!(data.separate_clusters.is_empty());
        assert_eq!(data.shaping_clusters(), data.selectable_clusters);
    }
    // Neither set breaks inside "ffi", so no first line can end there.
    assert!(p.data.units.iter().all(|u| u.shared_cluster.is_none()));
}

#[test]
fn first_line_cluster_boundaries_still_slice_normal_ligatures() {
    let (fonts, _) = fonts();
    let mut first = font_style("Latin");
    first.text_transform = crate::style::TextTransform::Uppercase;
    let p = first_line_ligature_paragraph(first, &fonts);
    let cursors: Vec<_> = p
        .data
        .units
        .iter()
        .filter(|u| u.first_line_cursor)
        .map(|u| u.text.end)
        .collect();
    // The uppercase first line has no ligature, so each grapheme inside
    // the normal "ffi" (bytes 1..4) is a cursor for a grapheme limit.
    assert_eq!(cursors, [2, 3, 9, 10]);
    // Selection sees every slice, while glyphs still address whole ligatures.
    let starts = |indices: &[u32]| {
        indices
            .iter()
            .map(|&i| p.data.units[i as usize].text.start)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        starts(&p.data.selectable_clusters),
        (0..13).collect::<Vec<_>>()
    );
    assert_eq!(
        starts(p.data.shaping_clusters()),
        [0, 1, 4, 5, 6, 7, 8, 11, 12]
    );
    let lines = p.break_all_with_grapheme_limit(
        &mut crate::LayoutContext::new(),
        &LineOptions::default(),
        1000.,
        2,
        &AtomicSizes::EMPTY,
    );
    assert_eq!(lines[0].text_range(), 0..2);
    assert_eq!(lines[1].text_range().start, 2);
}

#[test]
fn first_line_dataset_preserves_block_fields_and_uses_the_resolved_root() {
    let (fonts, _) = fonts();
    let style = ParagraphStyle {
        root: font_style("Latin"),
        first_line: Some(InlineStyle {
            font_size: 24.,
            ..font_style("Latin")
        }),
        direction: crate::geometry::Direction::Rtl,
        line_height_quirk: true,
        force_root_strut: true,
        ..Default::default()
    };
    let mut b = crate::ParagraphBuilder::new(&style, &Limits::default());
    b.push_text(TextSource::Generated { node: NodeId(1) }, "office");
    let p = b.build(&mut crate::LayoutContext::new(), &fonts).unwrap();
    let alternate = &p.data.first_line.as_ref().unwrap().data;
    let mut expected = style.clone();
    expected.root = expected.first_line.take().unwrap();
    assert_eq!(*alternate.style, expected);
    assert_eq!(alternate.style.root, alternate.styles[0]);
    assert_eq!(*p.data.style, style);
}

#[test]
fn long_first_line_ligatures_size_both_cluster_indexes_exactly() {
    let (fonts, _) = fonts();
    let mut first = font_style("Latin");
    first.text_transform = crate::style::TextTransform::Uppercase;
    let style = ParagraphStyle {
        root: font_style("Latin"),
        first_line: Some(first),
        ..Default::default()
    };
    let mut builder = crate::ParagraphBuilder::new(&style, &Limits::default());
    builder.push_text(
        TextSource::Generated { node: NodeId(1) },
        &"office ".repeat(75),
    );
    let p = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    let data = &p.data;
    assert!(data.separate_clusters.len() > 256);
    assert!(data.selectable_clusters.len() > data.separate_clusters.len());
    for index in [&data.selectable_clusters, &data.separate_clusters] {
        assert_eq!(index.capacity(), index.len());
    }
    for (cluster, &index) in data.shaping_clusters().iter().enumerate() {
        let crate::analysis::units::UnitKind::Cluster { glyphs, .. } =
            &data.units[index as usize].kind
        else {
            panic!("expected a cluster");
        };
        assert!(
            glyphs
                .clone()
                .all(|g| data.glyph_clusters[g as usize] == cluster as u32)
        );
    }
}

#[test]
fn sanitized_root_stays_in_sync_when_warnings_are_suppressed() {
    let (fonts, _) = fonts();
    for max_warnings in [Some(0), Some(1), None] {
        let limits = Limits {
            max_warnings,
            ..Default::default()
        };
        let style = ParagraphStyle {
            root: InlineStyle {
                font_size: -1.0,
                letter_spacing: f32::INFINITY,
                word_spacing: -0.0,
                ..font_style("Latin")
            },
            ..Default::default()
        };
        let mut builder = crate::ParagraphBuilder::new(&style, &limits);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a");
        let p = builder
            .build(&mut crate::LayoutContext::new(), &fonts)
            .unwrap();
        let root = &p.data.style.root;
        assert_eq!(root, &p.data.styles[0]);
        assert_eq!(root.font_size, 0.0);
        assert_eq!(root.letter_spacing, 0.0);
        assert!(root.word_spacing.is_sign_negative());
    }
}

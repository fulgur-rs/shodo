mod ascii;
use super::{QueryKey, ShapeContext};
use crate::font::{FontCollection, FontOptions};
use crate::geometry::WritingMode;
use crate::limits::Limits;
use crate::node::{InlineEdges, NodeId, TextSource};
use crate::shape::orientation::RunOrientation;
use crate::style::{ParagraphStyle, TextOrientation};
use crate::{LayoutContext, Paragraph, ParagraphBuilder};

#[test]
fn shape_context_caps_five_scalars_in_normal_order() {
    assert_eq!(std::mem::size_of::<ShapeContext>(), 21);
    let emoji = ShapeContext::from_chars("😀😁😂😃😄😅".chars());
    assert_eq!(emoji.as_str(), "😀😁😂😃😄");
    assert_eq!(emoji.as_str().len(), 20);

    let combining = ShapeContext::from_chars("a\u{301}bcdef".chars());
    assert_eq!(combining.as_str(), "a\u{301}bcd");
    assert_eq!(combining.as_str().chars().count(), 5);
}

#[test]
fn borrowed_query_keys_preserve_normalization_and_collision_identity() {
    use crate::style::{FontFamily, FontStyle, GenericFamily, InlineStyle};
    use std::collections::HashMap;
    use std::hash::{BuildHasher, BuildHasherDefault, Hasher};

    #[derive(Default)]
    struct ConstantHasher;
    impl Hasher for ConstantHasher {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, _: &[u8]) {}
    }

    let normal = InlineStyle {
        lang: Some("EN-us".into()),
        ..Default::default()
    };
    let same = InlineStyle {
        font_weight: f32::NAN,
        font_width: f32::INFINITY,
        lang: Some("en-US".into()),
        ..normal.clone()
    };
    let clamped = InlineStyle {
        font_weight: 2000.0,
        font_width: 0.0,
        font_style: FontStyle::Oblique(100.0),
        ..normal.clone()
    };
    let clamped_same = InlineStyle {
        font_weight: 1000.0,
        font_width: 0.01,
        font_style: FontStyle::Oblique(90.0),
        ..normal.clone()
    };
    let zero = InlineStyle {
        font_style: FontStyle::Oblique(-0.0),
        ..normal.clone()
    };
    let zero_same = InlineStyle {
        font_style: FontStyle::Oblique(0.0),
        ..normal.clone()
    };
    let invalid_angle = InlineStyle {
        font_style: FontStyle::Oblique(f32::NAN),
        ..normal.clone()
    };
    let invalid_angle_same = InlineStyle {
        font_style: FontStyle::Oblique(14.0),
        ..normal.clone()
    };
    let long_language = InlineStyle {
        lang: Some(format!("EN-x-{}", "ABCD123-".repeat(16))),
        ..normal.clone()
    };
    let long_language_same = InlineStyle {
        lang: Some(format!("en-X-{}", "abcd123-".repeat(16))),
        ..normal.clone()
    };
    let state = std::collections::hash_map::RandomState::new();
    for (a, b) in [
        (&normal, &same),
        (&clamped, &clamped_same),
        (&zero, &zero_same),
        (&invalid_angle, &invalid_angle_same),
        (&long_language, &long_language_same),
    ] {
        assert!(QueryKey::new(a) == QueryKey::new(b));
        assert_eq!(
            state.hash_one(QueryKey::new(a)),
            state.hash_one(QueryKey::new(b))
        );
    }

    let unicode_upper = InlineStyle {
        lang: Some("en-É".into()),
        ..normal.clone()
    };
    let unicode_lower = InlineStyle {
        lang: Some("en-é".into()),
        ..normal.clone()
    };
    let absent = InlineStyle {
        lang: None,
        ..normal.clone()
    };
    let empty = InlineStyle {
        lang: Some(String::new()),
        ..normal.clone()
    };
    let named = InlineStyle {
        font_families: vec![FontFamily::Named("SansSerif".into())],
        ..normal.clone()
    };
    let ordered = InlineStyle {
        font_families: vec![
            FontFamily::Generic(GenericFamily::Serif),
            FontFamily::Named("A".into()),
        ],
        ..normal.clone()
    };
    let reversed = InlineStyle {
        font_families: vec![
            FontFamily::Named("A".into()),
            FontFamily::Generic(GenericFamily::Serif),
        ],
        ..normal.clone()
    };
    let mut synthesis = normal.clone();
    synthesis.font_synthesis.weight = false;
    let styles = [
        &normal,
        &same,
        &clamped,
        &unicode_upper,
        &unicode_lower,
        &absent,
        &empty,
        &named,
        &ordered,
        &reversed,
        &synthesis,
    ];
    let mut ids = HashMap::with_hasher(BuildHasherDefault::<ConstantHasher>::default());
    let actual: Vec<_> = styles
        .into_iter()
        .map(|s| {
            let next = ids.len();
            *ids.entry(QueryKey::new(s)).or_insert(next)
        })
        .collect();
    assert_eq!(actual, [0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    // Both the linear (few styles) and hashed (many styles) paths
    // assign the same first-appearance ids.
    assert_eq!(
        super::query_ids(styles.into_iter().map(QueryKey::new)),
        actual
    );
    assert_eq!(
        super::query_ids(styles[..8].iter().copied().map(QueryKey::new)),
        actual[..8]
    );
}

std::thread_local! {
    pub(super) static AFTER_CONTEXT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CLUSTERS: std::cell::RefCell<Option<Vec<String>>> = const {
        std::cell::RefCell::new(None)
    };
    static LOCAL_BOUNDARY_VISITS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
    static SHARED_CUT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SHARED_SCALAR_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PARAGRAPH_GRAPHEME_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REPAIRED_SCALARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn record_shared_cut() {
    SHARED_CUT_VISITS.with(|visits| visits.set(visits.get() + 1));
}

pub(super) fn record_shared_scalar_comparison() {
    SHARED_SCALAR_COMPARISONS.with(|count| count.set(count.get() + 1));
}

pub(super) fn reset_shared_scalar_comparisons() {
    SHARED_SCALAR_COMPARISONS.with(|count| count.set(0));
}

pub(super) fn shared_scalar_comparisons() -> usize {
    SHARED_SCALAR_COMPARISONS.with(std::cell::Cell::get)
}

pub(super) fn record_paragraph_grapheme_comparison() {
    PARAGRAPH_GRAPHEME_COMPARISONS.with(|count| count.set(count.get() + 1));
}

fn reset_paragraph_grapheme_comparisons() {
    PARAGRAPH_GRAPHEME_COMPARISONS.with(|count| count.set(0));
}

fn paragraph_grapheme_comparisons() -> usize {
    PARAGRAPH_GRAPHEME_COMPARISONS.with(std::cell::Cell::get)
}

pub(super) fn record_repaired_scalar() {
    REPAIRED_SCALARS.with(|visits| visits.set(visits.get() + 1));
}

pub(super) fn observe_local_boundaries(
    boundaries: impl Iterator<Item = usize>,
) -> impl Iterator<Item = usize> {
    boundaries.inspect(|_| {
        LOCAL_BOUNDARY_VISITS.with(|visits| visits.set(visits.get() + 1));
    })
}

pub(super) fn record_cluster(cluster: &str) {
    CLUSTERS.with_borrow_mut(|clusters| {
        if let Some(clusters) = clusters {
            clusters.push(cluster.to_owned());
        }
    });
}

fn observe_clusters(build: impl FnOnce() -> Paragraph) -> (Paragraph, Vec<String>) {
    CLUSTERS.with_borrow_mut(|clusters| *clusters = Some(Vec::new()));
    let paragraph = build();
    let clusters = CLUSTERS.with_borrow_mut(|clusters| clusters.take().unwrap());
    (paragraph, clusters)
}

fn paragraph(mode: WritingMode, text: &str) -> Paragraph {
    let style = ParagraphStyle {
        writing_mode: mode,
        ..Default::default()
    };
    build(&style, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, text);
    })
}

#[test]
fn paragraph_grapheme_start_matching_uses_linear_comparisons() {
    for scalar_count in [1_024, 4_096, 16_384] {
        let text = "a".repeat(scalar_count);
        reset_paragraph_grapheme_comparisons();

        let paragraph = paragraph(WritingMode::HorizontalTb, &text);

        assert_eq!(paragraph.text(), text);
        let grapheme_starts: Vec<_> = paragraph
            .data
            .shape_items
            .iter()
            .flat_map(|item| item.scalars.iter())
            .map(|scalar| scalar.grapheme_start)
            .collect();
        assert_eq!(grapheme_starts.len(), scalar_count);
        assert!(grapheme_starts.iter().all(|&is_start| is_start));
        let comparisons = paragraph_grapheme_comparisons();
        assert!(
            comparisons <= scalar_count * 3,
            "{scalar_count} scalars required {comparisons} paragraph-grapheme comparisons"
        );
    }
}

fn build(style: &ParagraphStyle, add: impl FnOnce(&mut ParagraphBuilder)) -> Paragraph {
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut builder = ParagraphBuilder::new(style, &limits);
    add(&mut builder);
    builder.build(&mut LayoutContext::new(), &fonts).unwrap()
}

fn build_with_limits(
    style: &ParagraphStyle,
    limits: &Limits,
    add: impl FnOnce(&mut ParagraphBuilder),
) -> Result<Paragraph, crate::limits::LimitExceeded> {
    let fonts = FontCollection::with_options(
        limits,
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    let mut builder = ParagraphBuilder::new(style, limits);
    add(&mut builder);
    builder.build(&mut LayoutContext::new(), &fonts)
}

#[test]
fn after_context_work_is_bounded_by_runs_for_long_text_and_first_line() {
    for text in ["abcdefgh".repeat(256), "مرحبا".repeat(256)] {
        AFTER_CONTEXT_CALLS.with(|calls| calls.set(0));
        let p = paragraph(WritingMode::HorizontalTb, &text);
        assert_eq!(p.data.shape_items.len(), 1);
        assert_eq!(p.data.shape_items[0].before.as_str(), "");
        assert_eq!(p.data.shape_items[0].after.as_str(), "");
        AFTER_CONTEXT_CALLS.with(|calls| assert_eq!(calls.get(), 1));
    }
    let mut style = ParagraphStyle::default();
    let mut first = style.root.clone();
    first.text_transform = crate::style::TextTransform::Uppercase;
    style.first_line = Some(first);
    AFTER_CONTEXT_CALLS.with(|calls| calls.set(0));
    let p = build(&style, |builder| {
        builder.push_text(
            TextSource::Generated { node: NodeId(1) },
            &"Straße".repeat(256),
        );
    });
    assert_eq!(p.data.shape_items.len(), 1);
    let alternate = &p.data.first_line.as_ref().unwrap().data;
    assert_eq!(alternate.shape_items.len(), 1);
    assert_eq!(alternate.text, "STRASSE".repeat(256));
    assert_eq!(alternate.shape_items[0].after.as_str(), "");
    AFTER_CONTEXT_CALLS.with(|calls| assert_eq!(calls.get(), 2));
}

#[test]
fn after_context_preserves_split_grapheme_style_and_hard_boundaries() {
    let style = ParagraphStyle::default();
    let mut mark_style = style.root.clone();
    mark_style.font_size += 2.0;
    let mut edges = InlineEdges::default();
    edges.padding.inline_start = 1.0;
    let p = build(&style, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
        builder.open_inline(NodeId(2), &mark_style, InlineEdges::default());
        builder.push_text(TextSource::Generated { node: NodeId(3) }, "\u{301}efghijk");
        builder.close_inline();
        builder.push_text(TextSource::Generated { node: NodeId(4) }, "lmnopqr");
        builder.open_inline(NodeId(5), &style.root, edges);
        builder.push_text(TextSource::Generated { node: NodeId(6) }, "stuvwxy");
        builder.close_inline();
    });
    let contexts: Vec<_> = p
        .data
        .shape_items
        .iter()
        .map(|item| {
            (
                item.scalars.iter().map(|s| s.c).collect::<String>(),
                item.before.as_str(),
                item.after.as_str(),
            )
        })
        .collect();
    assert_eq!(
        contexts,
        [
            ("abcd".into(), "", "\u{301}efgh"),
            ("\u{301}efghijk".into(), "abcd", "lmnop"),
            ("lmnopqr".into(), "ghijk", ""),
            ("stuvwxy".into(), "", ""),
        ]
    );
    let ranges: Vec<_> = p
        .data
        .shape_items
        .iter()
        .map(|item| item.scalars[0].offset..item.end)
        .collect();
    assert_eq!(ranges, [0..4, 4..13, 13..20, 20..27]);
    assert!(!p.data.shape_items[1].scalars[0].grapheme_start);
    assert_eq!(p.data.shape_items[0].segment, p.data.shape_items[2].segment);
    assert_ne!(p.data.shape_items[2].segment, p.data.shape_items[3].segment);
    assert!(p.data.shape_items.iter().all(|item| item.combine.is_none()));
}

#[test]
fn padding_boundary_restarts_regional_indicator_pairing() {
    let style = ParagraphStyle::default();
    let mut edges = InlineEdges::default();
    edges.padding.inline_start = 1.0;
    let (paragraph, clusters) = observe_clusters(|| {
        build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "🇦");
            builder.open_inline(NodeId(2), &style.root, edges);
            builder.push_text(TextSource::Generated { node: NodeId(3) }, "🇧🇨🇩");
            builder.close_inline();
        })
    });
    assert_eq!(paragraph.text(), "🇦🇧🇨🇩");
    assert_eq!(clusters, ["🇦", "🇧🇨", "🇩"]);
}

#[test]
fn padding_boundary_restarts_emoji_zwj_context() {
    let style = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    let mut edges = InlineEdges::default();
    edges.padding.inline_start = 1.0;
    let (paragraph, clusters) = observe_clusters(|| {
        build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "👩");
            builder.open_inline(NodeId(2), &style.root, edges);
            builder.push_text(TextSource::Generated { node: NodeId(3) }, "\u{200d}💻");
            builder.close_inline();
        })
    });
    assert_eq!(clusters, ["👩", "\u{200d}", "💻"]);
    let orientations: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .map(|item| (item.scalars[0].offset..item.end, item.orientation))
        .collect();
    assert_eq!(
        orientations,
        [
            (0..4, RunOrientation::Upright),
            (4..7, RunOrientation::SidewaysClockwise),
            (7..11, RunOrientation::Upright),
        ]
    );
}

#[test]
fn combined_width_reversion_preserves_font_clusters_and_source_ranges() {
    let mut style = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    style.root.text_combine_upright = crate::style::TextCombineUpright::All;
    let (paragraph, clusters) = observe_clusters(|| {
        build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "ガ12");
        })
    });
    assert_eq!(paragraph.text(), "ガ12");
    assert_eq!(clusters, ["ｶﾞ", "1", "2"]);
    let ranges: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .flat_map(|item| item.scalars.iter().map(|s| (s.offset, s.end)))
        .collect();
    assert_eq!(ranges, [(0, 3), (0, 3), (3, 4), (4, 5)]);
}

#[test]
fn padding_boundary_restarts_indic_linker_context() {
    let style = ParagraphStyle::default();
    let mut edges = InlineEdges::default();
    edges.padding.inline_start = 1.0;
    let (_, clusters) = observe_clusters(|| {
        build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "क");
            builder.open_inline(NodeId(2), &style.root, edges);
            builder.push_text(TextSource::Generated { node: NodeId(3) }, "्क");
            builder.close_inline();
        })
    });
    assert_eq!(clusters, ["क", "्", "क"]);
}

#[test]
fn authored_bidi_control_restarts_regional_indicator_pairing() {
    let (_, clusters) = observe_clusters(|| paragraph(WritingMode::HorizontalTb, "🇦\u{200e}🇧🇨🇩"));
    assert_eq!(clusters, ["🇦", "\u{200e}", "🇧🇨", "🇩"]);
}

#[test]
fn source_gap_preserves_the_full_cluster_query() {
    let style = ParagraphStyle::default();
    let (paragraph, clusters) = observe_clusters(|| {
        build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "a");
            builder.push_out_of_flow(NodeId(2), crate::node::OutOfFlowKind::Absolute);
            builder.push_text(TextSource::Generated { node: NodeId(3) }, "\u{301}b");
        })
    });
    assert_eq!(clusters, ["a\u{301}", "b"]);
    let scalars: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .flat_map(|item| {
            item.scalars
                .iter()
                .map(|s| (s.offset, s.end, s.grapheme_start))
        })
        .collect();
    assert_eq!(scalars, [(0, 1, true), (4, 6, false), (6, 7, true)]);
}

/// Paragraph cuts sit before transparent markers; the scalar that actually
/// starts the next grapheme must still be flagged after each kind of gap.
#[test]
fn grapheme_starts_follow_transparent_gaps() {
    let style = ParagraphStyle::default();
    let isolate = crate::style::InlineStyle {
        unicode_bidi: crate::style::UnicodeBidi::Isolate,
        ..style.root.clone()
    };
    let flags = |paragraph: &Paragraph| -> Vec<(char, bool)> {
        paragraph
            .data
            .shape_items
            .iter()
            .flat_map(|item| item.scalars.iter().map(|s| (s.c, s.grapheme_start)))
            .collect()
    };
    let gaps = build(&style, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a");
        builder.push_out_of_flow(NodeId(2), crate::node::OutOfFlowKind::Absolute);
        builder.push_text(TextSource::Generated { node: NodeId(3) }, "b");
        builder.open_inline(NodeId(4), &isolate, InlineEdges::default());
        builder.push_text(TextSource::Generated { node: NodeId(5) }, "c");
        builder.close_inline();
        builder.push_text(TextSource::Generated { node: NodeId(6) }, "\u{200e}d");
    });
    assert_eq!(gaps.text(), "a\u{fffc}b\u{2066}c\u{2069}\u{200e}d");
    // An authored control is outside the grapheme projection, so it is not a
    // grapheme start; the scalar after it is.
    assert_eq!(
        flags(&gaps),
        [
            ('a', true),
            ('b', true),
            ('c', true),
            ('\u{200e}', false),
            ('d', true)
        ]
    );
    // A control right after projected content: the cut before it used to
    // flag the control instead of the next character.
    let inner = paragraph(WritingMode::HorizontalTb, "x\u{200e}d");
    assert_eq!(
        flags(&inner),
        [('x', true), ('\u{200e}', false), ('d', true)]
    );
    // The same holds for a control at the paragraph start.
    let leading = paragraph(WritingMode::HorizontalTb, "\u{200e}a");
    assert_eq!(flags(&leading), [('\u{200e}', false), ('a', true)]);
}

#[test]
fn cluster_style_parts_use_the_same_full_font_query() {
    let style = ParagraphStyle::default();
    let mut mark_style = style.root.clone();
    mark_style.font_weight = 700.0;
    let (paragraph, clusters) = observe_clusters(|| {
        build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "a");
            builder.open_inline(NodeId(2), &mark_style, InlineEdges::default());
            builder.push_text(TextSource::Generated { node: NodeId(3) }, "\u{301}");
            builder.close_inline();
        })
    });
    assert_eq!(clusters, ["a\u{301}", "a\u{301}"]);
    let scalars: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .flat_map(|item| {
            item.scalars
                .iter()
                .map(|s| (s.offset, s.end, s.grapheme_start))
        })
        .collect();
    assert_eq!(scalars, [(0, 1, true), (1, 3, false)]);
}

#[test]
fn shared_cuts_remove_local_segmentation() {
    let mut visits = Vec::new();
    for decorated in [false, true] {
        LOCAL_BOUNDARY_VISITS.with(|visits| visits.set(0));
        SHARED_CUT_VISITS.with(|visits| visits.set(0));
        REPAIRED_SCALARS.with(|visits| visits.set(0));
        let style = ParagraphStyle::default();
        let mut edges = InlineEdges::default();
        edges.padding.inline_start = 1.0;
        edges.padding.inline_end = 1.0;
        let p = build(&style, |builder| {
            for i in 0..32 {
                if decorated {
                    builder.open_inline(NodeId(i * 2 + 1), &style.root, edges);
                }
                builder.push_text(
                    TextSource::Generated {
                        node: NodeId(i * 2 + 2),
                    },
                    "a§",
                );
                if decorated {
                    builder.close_inline();
                }
            }
        });
        assert_eq!(p.text(), "a§".repeat(32));
        assert!(!p.data.shape_items.is_empty());
        visits.push(LOCAL_BOUNDARY_VISITS.with(|visits| visits.get()));
        assert!(SHARED_CUT_VISITS.with(|visits| visits.get()) > 0);
        assert_eq!(REPAIRED_SCALARS.with(|visits| visits.get()), 0);
    }
    assert_eq!(
        visits,
        [0, 0],
        "plain and decorated runs must reuse paragraph cuts"
    );
}

#[test]
fn authored_combined_width_forms_keep_original_scalar_ranges() {
    use crate::style::TextCombineUpright;
    for (text, expected) in [
        ("ＡＢ", "AB"),
        ("Ａ\u{3000}Ｂ", "A B"),
        ("ガ12", "ｶﾞ12"),
        ("カ\u{3099}12", "ｶﾞ12"),
        ("パ12", "ﾊﾟ12"),
        ("￦￡", "₩£"),
        ("ㄱㄴ", "ﾡﾤ"),
    ] {
        let mut style = ParagraphStyle {
            writing_mode: WritingMode::VerticalRl,
            ..Default::default()
        };
        style.root.text_combine_upright = TextCombineUpright::All;
        let p = build(&style, |b| {
            b.push_text(TextSource::Generated { node: NodeId(1) }, text);
        });
        let actual: String = p
            .data
            .shape_items
            .iter()
            .flat_map(|item| item.scalars.iter().map(|s| s.c))
            .collect();
        assert_eq!(actual, expected, "{text}");
        assert_eq!(p.text(), text);
        let scalars: Vec<_> = p
            .data
            .shape_items
            .iter()
            .flat_map(|item| &item.scalars)
            .collect();
        assert!(
            scalars
                .iter()
                .all(|s| text.is_char_boundary(s.offset as usize)
                    && text.is_char_boundary(s.end as usize))
        );
        assert_eq!(scalars.first().unwrap().offset, 0);
        assert_eq!(scalars.last().unwrap().end as usize, text.len());
        if text == "ガ12" {
            assert_eq!(
                scalars
                    .iter()
                    .map(|s| (s.offset, s.end))
                    .collect::<Vec<_>>(),
                vec![(0, 3), (0, 3), (3, 4), (4, 5)]
            );
        }
    }
}

#[test]
fn word_space_transform_is_not_reverted_inside_text_combine_upright() {
    use crate::style::{TextCombineUpright, TextTransform, WordSpaceTransform};

    for (word_space_transform, expected_text, expected_shaped) in [
        (WordSpaceTransform::Space, "ａ ｂ", "a b"),
        (WordSpaceTransform::IdeographicSpace, "ａ\u{3000}ｂ", "a b"),
    ] {
        let mut style = ParagraphStyle {
            writing_mode: WritingMode::VerticalRl,
            ..Default::default()
        };
        style.root.text_transform = TextTransform::FullWidth;
        style.root.word_space_transform = word_space_transform;
        style.root.text_combine_upright = TextCombineUpright::All;
        let paragraph = build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "a\u{200b}b");
        });
        assert_eq!(paragraph.text(), expected_text, "{word_space_transform:?}");
        let shaped: String = paragraph
            .data
            .shape_items
            .iter()
            .flat_map(|item| item.scalars.iter().map(|scalar| scalar.c))
            .collect();
        assert_eq!(shaped, expected_shaped, "{word_space_transform:?}");
    }
}

#[test]
fn mixed_vertical_orientation_cuts_shaping_items() {
    // UAX50: section sign is upright, both Latin letters are rotated.
    // Their script and missing-font identity are equal, so only the
    // orientation boundary should prevent joining their shaping items.
    let horizontal = paragraph(WritingMode::HorizontalTb, "a§b");
    assert_eq!(horizontal.data.shape_items.len(), 1);
    let vertical = paragraph(WritingMode::VerticalRl, "a§b");
    assert_eq!(vertical.data.shape_items.len(), 3);
    let ranges: Vec<_> = vertical
        .data
        .shape_items
        .iter()
        .map(|item| item.scalars[0].offset..item.end)
        .collect();
    assert_eq!(ranges, vec![0..1, 1..3, 3..4]);
}

#[test]
fn shape_item_limit_stops_before_copying_the_overflowing_run() {
    use crate::limits::{LimitExceeded, LimitKind};

    let limits = Limits {
        max_items: Some(2),
        ..Limits::default()
    };
    let style = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    super::SCALAR_CLONES.with(|clones| clones.set(0));

    let error = match build_with_limits(&style, &limits, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a§b");
    }) {
        Err(error) => error,
        Ok(_) => panic!("itemization should reject the third shape item"),
    };

    assert_eq!(
        error,
        LimitExceeded {
            kind: LimitKind::Items,
            limit: 2,
            actual: 3,
        }
    );
    super::SCALAR_CLONES.with(|clones| assert_eq!(clones.get(), 2));
}

#[test]
fn shape_item_limit_allows_text_that_coalesces_into_one_run() {
    let limits = Limits {
        max_items: Some(2),
        ..Limits::default()
    };
    let paragraph = build_with_limits(&ParagraphStyle::default(), &limits, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a§b");
    })
    .expect("horizontal text should coalesce into one shape item");

    assert_eq!(paragraph.data.shape_items.len(), 1);
}

#[test]
fn shape_item_limit_covers_the_retained_first_line_set() {
    use crate::limits::{LimitExceeded, LimitKind};

    let limits = Limits {
        max_items: Some(5),
        ..Limits::default()
    };
    let mut style = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    style.first_line = Some(style.root.clone());
    super::SCALAR_CLONES.with(|clones| clones.set(0));

    let error = match build_with_limits(&style, &limits, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a§b");
    }) {
        Err(error) => error,
        Ok(_) => panic!("normal and first-line runs share the shaping-item cap"),
    };

    assert_eq!(
        error,
        LimitExceeded {
            kind: LimitKind::Items,
            limit: 5,
            actual: 6,
        }
    );
}

#[test]
fn writing_mode_and_text_orientation_item_matrix() {
    use RunOrientation::{
        Horizontal as H, SidewaysClockwise as C, SidewaysCounterClockwise as A, Upright as U,
    };
    use TextOrientation::{Mixed, Sideways, Upright};
    use WritingMode::{HorizontalTb, SidewaysLr, SidewaysRl, VerticalLr, VerticalRl};
    for (mode, orientation, expected) in [
        (HorizontalTb, Mixed, vec![H]),
        (HorizontalTb, Upright, vec![H]),
        (HorizontalTb, Sideways, vec![H]),
        (VerticalRl, Mixed, vec![C, U, C]),
        (VerticalRl, Upright, vec![U]),
        (VerticalRl, Sideways, vec![C]),
        (VerticalLr, Mixed, vec![C, U, C]),
        (VerticalLr, Upright, vec![U]),
        (VerticalLr, Sideways, vec![C]),
        (SidewaysRl, Mixed, vec![C]),
        (SidewaysRl, Upright, vec![C]),
        (SidewaysRl, Sideways, vec![C]),
        (SidewaysLr, Mixed, vec![A]),
        (SidewaysLr, Upright, vec![A]),
        (SidewaysLr, Sideways, vec![A]),
    ] {
        let mut style = ParagraphStyle {
            writing_mode: mode,
            ..Default::default()
        };
        style.root.text_orientation = orientation;
        let paragraph = build(&style, |builder| {
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "a§b");
        });
        let actual: Vec<_> = paragraph
            .data
            .shape_items
            .iter()
            .map(|item| item.orientation)
            .collect();
        assert_eq!(actual, expected, "{mode:?}/{orientation:?}");
    }
}

#[test]
fn mixed_orientation_keeps_marks_and_selectors_with_their_grapheme() {
    use RunOrientation::{SidewaysClockwise as C, Upright as U};
    // U+2329 is Tr and U+3001 is Tu; both use upright vertical shaping.
    let paragraph = paragraph(WritingMode::VerticalRl, "a\u{301}§\u{fe0f}〈、");
    let actual: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .flat_map(|item| {
            item.scalars
                .iter()
                .map(move |scalar| (scalar.c, item.orientation))
        })
        .collect();
    assert_eq!(
        actual,
        vec![
            ('a', C),
            ('\u{301}', C),
            ('§', U),
            ('\u{fe0f}', U),
            ('〈', U),
            ('、', U)
        ]
    );
}

#[test]
fn mixed_grapheme_orientation_survives_source_and_style_boundaries() {
    let style = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    let mut mark_style = style.root.clone();
    mark_style.font_size += 1.0;
    let paragraph = build(&style, |builder| {
        builder.push_text(
            TextSource::Dom {
                node: NodeId(1),
                offset: 0,
            },
            "§",
        );
        builder.open_inline(NodeId(2), &mark_style, InlineEdges::default());
        builder.push_text(
            TextSource::Dom {
                node: NodeId(3),
                offset: 0,
            },
            "\u{301}",
        );
        builder.close_inline();
        builder.push_text(
            TextSource::Dom {
                node: NodeId(4),
                offset: 0,
            },
            "ab",
        );
    });
    let actual: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .map(|item| (item.scalars[0].offset..item.end, item.orientation))
        .collect();
    assert_eq!(
        actual,
        vec![
            (0..2, RunOrientation::Upright),
            (2..4, RunOrientation::Upright),
            (4..6, RunOrientation::SidewaysClockwise),
        ]
    );
}

#[test]
fn different_text_orientation_styles_prevent_horizontal_script_joining() {
    let style = ParagraphStyle {
        writing_mode: WritingMode::VerticalRl,
        ..Default::default()
    };
    let mut upright = style.root.clone();
    upright.text_orientation = TextOrientation::Upright;
    let paragraph = build(&style, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a");
        builder.open_inline(NodeId(2), &upright, InlineEdges::default());
        builder.push_text(TextSource::Generated { node: NodeId(3) }, "b");
        builder.close_inline();
    });
    let actual: Vec<_> = paragraph
        .data
        .shape_items
        .iter()
        .map(|item| item.orientation)
        .collect();
    assert_eq!(
        actual,
        vec![RunOrientation::SidewaysClockwise, RunOrientation::Upright]
    );
}

#[test]
fn one_unicode_run_owns_the_resolver_scalars_and_preserves_graphemes() {
    super::SCALAR_CLONES.with(|count| count.set(0));
    let p = paragraph(WritingMode::HorizontalTb, "éx\u{301}z");
    let runs = &p.data.shape_items;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].end, 6);
    assert_eq!(runs[0].script, *b"Latn");
    let ranges: Vec<_> = runs[0]
        .scalars
        .iter()
        .map(|s| (s.offset, s.end, s.grapheme_start))
        .collect();
    assert_eq!(
        ranges,
        [(0, 2, true), (2, 3, true), (3, 5, false), (5, 6, true)]
    );
    super::SCALAR_CLONES.with(|count| assert_eq!(count.get(), 0));
}

#[test]
fn single_text_run_context_counts_scalars_across_script_changes() {
    let p = paragraph(WritingMode::HorizontalTb, "abcdeé日本語漢字列");
    let runs = &p.data.shape_items;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].after.as_str(), "日本語漢字");
    assert_eq!(runs[1].before.as_str(), "bcdeé");
    assert_eq!(runs[1].scalars[0].offset, 7);
    assert_eq!(runs[1].end, 25);
}

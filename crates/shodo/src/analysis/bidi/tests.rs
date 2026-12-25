#[test]
fn fast_paths_match_the_unicode_tables() {
    use super::*;
    for c in '\0'..=char::MAX {
        let class = bidi_class(c);
        assert_eq!(
            classify(c) == BidiPlan::SplitLtr,
            class == BidiClass::B || c == '\u{2028}',
            "separator {c:?}"
        );
        assert_eq!(
            classify(c) == BidiPlan::Resolve,
            matches!(
                class,
                BidiClass::R
                    | BidiClass::AL
                    | BidiClass::RLE
                    | BidiClass::RLO
                    | BidiClass::RLI
                    | BidiClass::LRE
                    | BidiClass::LRO
                    | BidiClass::LRI
                    | BidiClass::FSI
                    | BidiClass::PDF
                    | BidiClass::PDI
            ),
            "forces_bidi {c:?}"
        );
    }
    assert_eq!(strong_ltr_ascii('a'), Some(true));
    assert_eq!(strong_ltr_ascii('1'), Some(false));
    assert_eq!(strong_ltr_ascii('\u{5d0}'), None);
    for c in '\0'..='\u{7f}' {
        assert_eq!(
            strong_ltr_ascii(c),
            Some(bidi_class(c) == BidiClass::L),
            "strong ltr {c:?}"
        );
    }
}

use super::*;

use crate::geometry::Direction;
use crate::limits::Limits;
use crate::node::{NodeId, TextSource};
use crate::output::Fragment;
use crate::style::{InlineStyle, ParagraphStyle, UnicodeBidi, WhiteSpaceCollapse};
use crate::{AtomicSizes, LayoutContext, LineConstraint, LineResult, ParagraphBuilder};

#[test]
fn upright_and_combined_text_preserve_utf8_offsets_and_surrounding_text() {
    let input = Processed {
        mapping_cost: crate::mapping::MappingCost::default(),
        text: "אבaé水😀/bö火😁גד".into(),
        items: [(0..4, 0), (4..14, 1), (14..29, 0)]
            .into_iter()
            .map(|(text, style)| super::super::Item {
                kind: ItemKind::Text,
                text,
                style,
                node: None,
                own_break_style: false,
            })
            .collect(),
        mapping: None,
        indivisible: Vec::new(),
        source_spans: Vec::new(),
        width_origins: Vec::new(),
    };
    let styles = [
        InlineStyle::default(),
        InlineStyle {
            text_orientation: TextOrientation::Upright,
            ..Default::default()
        },
    ];
    let combined = [super::super::combine::CombineSpan {
        text: 15..25,
        item: 2,
        em: 16.0,
        units: 0..0,
    }];

    let text = upright_analysis_text(&input, &styles, WritingMode::VerticalRl, &combined)
        .expect("upright and combined text need an LTR analysis view");

    assert_eq!(text, "אבAÀअ𐐀/AÀअ𐐀גד");
    assert_eq!(text.len(), input.text.len());
    assert_eq!(
        text.char_indices().map(|(i, _)| i).collect::<Vec<_>>(),
        input
            .text
            .char_indices()
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    );
    assert_eq!(input.text, "אבaé水😀/bö火😁גד");
}

#[test]
fn bidi_analysis_text_borrows_without_preserved_line_separators() {
    let text = "אב 123 ".repeat(32);
    let normalized = normalized_bidi_text(&text);

    let std::borrow::Cow::Borrowed(normalized) = normalized else {
        panic!("text without U+2028 should be borrowed");
    };
    assert!(std::ptr::eq(normalized.as_ptr(), text.as_ptr()));
    assert_eq!(normalized, text);
}

#[test]
fn bidi_analysis_text_replaces_only_preserved_line_separators() {
    let text = "אב\u{2028}\u{2029}\r\nabc";
    let normalized = normalized_bidi_text(text);

    let std::borrow::Cow::Owned(normalized) = normalized else {
        panic!("text with U+2028 should own its replacement");
    };
    assert_eq!(normalized, "אב\u{2029}\u{2029}\r\nabc");
    assert_eq!(normalized.len(), text.len());
}

#[test]
fn plaintext_multiple_paragraph_directions() {
    let style = ParagraphStyle {
        unicode_bidi_plaintext: true,
        ..Default::default()
    };
    let a = analyze_text(
        "abc\nאב\n123\nxyz",
        &style,
        std::slice::from_ref(&style.root),
        style.direction,
    );
    assert_eq!(
        a.paragraphs
            .iter()
            .map(|p| (p.text.clone(), p.base_level, p.inline_level))
            .collect::<Vec<_>>(),
        vec![(0..4, 0, 0), (4..9, 1, 1), (9..13, 0, 1), (13..16, 0, 0)]
    );
    assert_eq!(&a.levels[4..8], &[1, 1, 1, 1]);
}

#[test]
fn line_separator_starts_new_plaintext_paragraph() {
    let style = ParagraphStyle {
        unicode_bidi_plaintext: true,
        ..Default::default()
    };
    let a = analyze_text(
        "אב\u{2028}abc",
        &style,
        std::slice::from_ref(&style.root),
        style.direction,
    );
    assert_eq!(
        a.paragraphs
            .iter()
            .map(|p| (p.text.clone(), p.base_level, p.inline_level))
            .collect::<Vec<_>>(),
        vec![(0..7, 1, 1), (7..10, 0, 0)]
    );
    assert_eq!(a.levels.len(), 10);
    assert_eq!(a.levels, vec![1, 1, 1, 1, 1, 1, 1, 0, 0, 0]);
}

#[test]
fn unicode_paragraph_separator_and_crlf_keep_plaintext_byte_ranges() {
    let style = ParagraphStyle {
        unicode_bidi_plaintext: true,
        ..Default::default()
    };
    let cases = [
        (
            "אב\u{2029}abc",
            vec![(0..7, 1, 1), (7..10, 0, 0)],
            vec![1, 1, 1, 1, 1, 1, 1, 0, 0, 0],
        ),
        (
            "אב\r\nabc",
            vec![(0..5, 1, 1), (5..6, 0, 1), (6..9, 0, 0)],
            vec![1, 1, 1, 1, 1, 0, 0, 0, 0],
        ),
    ];

    for (text, expected_paragraphs, expected_levels) in cases {
        let analysis = analyze_text(
            text,
            &style,
            std::slice::from_ref(&style.root),
            style.direction,
        );
        let paragraphs = analysis
            .paragraphs
            .iter()
            .map(|p| (p.text.clone(), p.base_level, p.inline_level))
            .collect::<Vec<_>>();

        assert_eq!(paragraphs, expected_paragraphs, "ranges for {text:?}");
        assert_eq!(analysis.levels, expected_levels, "levels for {text:?}");
    }
}

#[test]
fn isolated_strong_character_does_not_set_plaintext_line_direction() {
    let style = ParagraphStyle {
        direction: Direction::Rtl,
        unicode_bidi_plaintext: true,
        ..Default::default()
    };
    let a = analyze_text(
        "\u{2066}abc\u{2069} 123\nabc",
        &style,
        std::slice::from_ref(&style.root),
        style.direction,
    );
    assert_eq!(
        a.paragraphs
            .iter()
            .map(|p| (p.base_level, p.inline_level))
            .collect::<Vec<_>>(),
        vec![(0, 1), (0, 0)]
    );
}

#[test]
fn bidi_fast_path_conditions() {
    let style = ParagraphStyle::default();
    let mut inline = style.root.clone();
    assert!(!needs_bidi(
        "abc",
        &style,
        &[inline.clone()],
        style.direction
    ));
    for text in ["אב", "ع", "\u{2066}abc\u{2069}"] {
        assert!(needs_bidi(text, &style, &[inline.clone()], style.direction));
    }
    inline.direction = Direction::Rtl;
    assert!(needs_bidi(
        "abc",
        &style,
        &[inline.clone()],
        style.direction
    ));
    inline.direction = Direction::Ltr;
    inline.unicode_bidi = UnicodeBidi::Embed;
    assert!(needs_bidi("abc", &style, &[inline], style.direction));
    let plaintext = ParagraphStyle {
        unicode_bidi_plaintext: true,
        ..style.clone()
    };
    assert!(needs_bidi(
        "abc",
        &plaintext,
        std::slice::from_ref(&style.root),
        plaintext.direction,
    ));
    let rtl = ParagraphStyle {
        direction: Direction::Rtl,
        ..style.clone()
    };
    assert!(needs_bidi("abc", &rtl, &[style.root], rtl.direction));
}

#[test]
fn plaintext_start_alignment_preserves_block_coordinates_and_visual_order() {
    let limits = Limits::default();
    let style = ParagraphStyle {
        unicode_bidi_plaintext: true,
        root: InlineStyle {
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(&style, &limits);
    b.push_text(TextSource::Generated { node: NodeId(1) }, "אב\n123\nabc");
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &fonts).unwrap();
    let mut token = p.start_token();
    for (right, positions) in [
        (true, vec![2, 0]),
        (true, vec![5, 6, 7]),
        (false, vec![9, 10, 11]),
    ] {
        let LineResult::Line(line) = p.next_line(
            &mut cx,
            token,
            &Default::default(),
            &LineConstraint::new(100.0),
            &AtomicSizes::EMPTY,
        ) else {
            panic!()
        };
        token = line.break_token();
        let runs = line
            .fragments()
            .filter_map(|f| {
                if let Fragment::GlyphRun(r) = f {
                    Some(r)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let start = runs
            .iter()
            .map(|r| r.inline_start())
            .fold(f32::INFINITY, f32::min);
        assert_eq!(start > 0.0, right, "plaintext start alignment");
        let mut glyphs = runs.iter().flat_map(|r| r.glyphs()).collect::<Vec<_>>();
        glyphs.sort_by(|a, b| a.inline_position.total_cmp(&b.inline_position));
        assert_eq!(
            glyphs.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            positions
        );
    }
}
#[test]
fn plaintext_indent_is_on_resolved_inline_start() {
    let limits = Limits::default();
    let style = ParagraphStyle {
        unicode_bidi_plaintext: true,
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(&style, &limits);
    b.push_text(TextSource::Generated { node: NodeId(1) }, "אב");
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut cx = LayoutContext::new();
    let p = b.build(&mut cx, &fonts).unwrap();
    let options = crate::style::LineOptions {
        text_indent: crate::style::TextIndent {
            length: 12.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let LineResult::Line(line) = p.next_line(
        &mut cx,
        p.start_token(),
        &options,
        &LineConstraint::new(100.0),
        &AtomicSizes::EMPTY,
    ) else {
        panic!()
    };
    let end = line
        .fragments()
        .filter_map(|f| {
            if let Fragment::GlyphRun(r) = f {
                Some(r.inline_start() + r.inline_size())
            } else {
                None
            }
        })
        .fold(0.0, f32::max);
    assert_eq!(end, 88.0);
}

fn analyze_text(
    text: &str,
    style: &ParagraphStyle,
    styles: &[InlineStyle],
    direction: Direction,
) -> BidiAnalysis {
    analyze_bidi(text, style, plan(text, style, styles, direction), direction)
}

fn needs_bidi(
    text: &str,
    style: &ParagraphStyle,
    styles: &[InlineStyle],
    direction: Direction,
) -> bool {
    plan(text, style, styles, direction) == BidiPlan::Resolve
}

#[test]
fn separators_do_not_hide_a_later_rtl_run() {
    let style = ParagraphStyle::default();
    let choose = |text| {
        plan(
            text,
            &style,
            std::slice::from_ref(&style.root),
            style.direction,
        )
    };
    assert_eq!(choose("日本語abc"), BidiPlan::SingleLtr);
    assert_eq!(choose("a\u{2028}漢字"), BidiPlan::SplitLtr);
    assert_eq!(choose("a\nאב"), BidiPlan::Resolve);
}

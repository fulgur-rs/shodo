use super::{Scalar, boundaries};
use crate::analysis::breaks::{BreakAnalysis, analyze_breaks};
use crate::analysis::whitespace::Processed;
use crate::analysis::{Item, ItemKind};
use crate::limits::WarningSink;
use crate::style::InlineStyle;
use icu_segmenter::GraphemeClusterSegmenter;

fn prepared(text: &str) -> (Vec<Scalar>, BreakAnalysis) {
    let input = Processed {
        mapping_cost: crate::mapping::MappingCost::default(),
        text: text.to_owned(),
        items: vec![Item {
            kind: ItemKind::Text,
            text: 0..text.len() as u32,
            style: 0,
            node: None,
            own_break_style: false,
        }],
        mapping: None,
        indivisible: Vec::new(),
        source_spans: Vec::new(),
        width_origins: Vec::new(),
    };
    let breaks = analyze_breaks(
        &input,
        &[InlineStyle::default()],
        &mut WarningSink::default(),
    );
    let scalars = text
        .char_indices()
        .map(|(offset, c)| Scalar {
            c,
            offset: offset as u32,
            end: (offset + c.len_utf8()) as u32,
            item: 0,
            grapheme_start: false,
        })
        .collect();
    (scalars, breaks)
}

fn check_substrings(text: &str) {
    let (scalars, breaks) = prepared(text);
    let offsets: Vec<_> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain(std::iter::once(text.len()))
        .collect();
    for start in 0..offsets.len() {
        for end in start..offsets.len() {
            let local = &text[offsets[start]..offsets[end]];
            let local_offsets: Vec<_> = local.char_indices().map(|(at, _)| at).collect();
            let expected: Vec<_> = super::super::tests::observe_local_boundaries(
                GraphemeClusterSegmenter::new().segment_str(local),
            )
            .map(|at| local_offsets.partition_point(|offset| *offset < at))
            .collect();
            assert_eq!(
                boundaries(&scalars[start..end], &breaks),
                expected,
                "{text:?} scalar range {start}..{end} ({local:?})"
            );
        }
    }
}

#[test]
fn normative_grapheme_cases_and_every_substring_match_icu() {
    // Original Unicode17 test data, including copyright and license URL.
    // https://www.unicode.org/Public/17.0.0/ucd/auxiliary/GraphemeBreakTest.txt
    let corpus = include_str!("../../../../tests/data/GraphemeBreakTest-17.0.0.txt");
    let mut cases = 0;
    for line in corpus.lines() {
        let data = line.split('#').next().unwrap().trim();
        if data.is_empty() {
            continue;
        }
        let mut text = String::new();
        let mut expected = Vec::new();
        for token in data.split_whitespace() {
            match token {
                "÷" => expected.push(text.len()),
                "×" => {}
                scalar => {
                    text.push(char::from_u32(u32::from_str_radix(scalar, 16).unwrap()).unwrap())
                }
            }
        }
        assert_eq!(
            GraphemeClusterSegmenter::new()
                .segment_str(&text)
                .collect::<Vec<_>>(),
            expected,
            "normative input {text:?}"
        );
        check_substrings(&text);
        cases += 1;
    }
    assert_eq!(cases, 766);
}

#[test]
fn generated_context_combinations_match_local_icu() {
    // GB3–GB13 representatives, overlapping Indic/emoji properties,
    // and a control removed by paragraph projection but kept locally.
    let alphabet = [
        'a', '\r', '\n', '\u{301}', '\u{600}', '\u{903}', 'ᄀ', 'ᅡ', 'ᆨ', '가', '각', '🇦', '👩',
        '\u{200d}', 'क', '्', '\u{200e}',
    ];
    for &a in &alphabet {
        for &b in &alphabet {
            for &c in &alphabet {
                check_substrings(&[a, b, c].into_iter().collect::<String>());
            }
        }
    }
}

#[test]
fn long_restart_chains_match_local_icu() {
    for text in [
        "🇦".repeat(31),
        format!("👩{}", "\u{301}\u{200d}👩".repeat(8)),
        format!("क{}", "\u{301}्\u{200d}क".repeat(8)),
        "🇦\u{200e}🇧🇨🇩\u{200f}🇦🇧🇨".repeat(4),
    ] {
        check_substrings(&text);
    }
}

#[test]
fn shared_cut_scalar_mapping_uses_linear_comparisons() {
    for scalar_count in [1_024, 4_096, 16_384] {
        let text = "a".repeat(scalar_count);
        let (scalars, breaks) = prepared(&text);
        super::super::tests::reset_shared_scalar_comparisons();

        let actual = boundaries(&scalars, &breaks);

        assert!(actual.iter().copied().eq(0..=scalar_count));
        let comparisons = super::super::tests::shared_scalar_comparisons();
        assert!(
            comparisons <= scalar_count * 3,
            "{scalar_count} scalars required {comparisons} scalar/cut comparisons"
        );
    }
}

use super::{BreakAnalysis, analyze_breaks};
use crate::analysis::units::BreakClass;
use crate::analysis::{process, transform};
use crate::builder::ParagraphBuilder;
use crate::limits::{Limits, WarningSink};
use crate::node::{InlineEdges, NodeId, TextSource};
use crate::style::{
    Hyphens, InlineStyle, LineBreak, OverflowWrap, ParagraphStyle, TextTransform, TextWrapMode,
    WhiteSpaceCollapse, WordBreak,
};

std::thread_local! {
    static GRAPHEME_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn observe_graphemes(
    boundaries: impl Iterator<Item = usize>,
) -> impl Iterator<Item = usize> {
    boundaries.inspect(|_| GRAPHEME_VISITS.with(|visits| visits.set(visits.get() + 1)))
}

#[test]
fn cached_line_segmenters_match_fresh_construction() {
    use icu_locale_core::LanguageIdentifier;
    use icu_segmenter::LineSegmenter;
    use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness, LineBreakWordOption};
    // Small kana, CJ starters, hyphens, Latin words and Thai so that
    // strictness, word option, ja/zh tailoring and complex payloads
    // each change some boundary.
    let text = "ぁゃーっ東京-to well-known ２０２６年。ภาษาไทยง่าย";
    let ja: LanguageIdentifier = "ja".parse().unwrap();
    let words = [
        LineBreakWordOption::Normal,
        LineBreakWordOption::BreakAll,
        LineBreakWordOption::KeepAll,
    ];
    let mut slots = std::collections::BTreeSet::new();
    for strict in 0..4u8 {
        for word in words {
            for ja_zh in [false, true] {
                let profile = super::Profile {
                    strict,
                    word: 0,
                    ja_zh,
                };
                let mut options = LineBreakOptions::default();
                options.strictness = Some(
                    [
                        LineBreakStrictness::Normal,
                        LineBreakStrictness::Loose,
                        LineBreakStrictness::Strict,
                        LineBreakStrictness::Anywhere,
                    ][usize::from(strict)],
                );
                options.word_option = Some(word);
                options.content_locale = ja_zh.then_some(&ja);
                #[cfg(feature = "complex-scripts")]
                let fresh = LineSegmenter::new_auto(options);
                #[cfg(not(feature = "complex-scripts"))]
                let fresh = LineSegmenter::new_for_non_complex_scripts(options);
                assert!(slots.insert(super::line_segmenter_slot(profile, word).0));
                // Twice: the first call fills the slot, the second reads it.
                for _ in 0..2 {
                    let cached: Vec<_> = super::line_segmenter(profile, word)
                        .segment_str(text)
                        .collect();
                    let expected: Vec<_> = fresh.segment_str(text).collect();
                    assert_eq!(cached, expected, "strict={strict} {word:?} ja_zh={ja_zh}");
                }
            }
        }
    }
    // Every profile owns its own slot, so no profile can read another's
    // segmenter even where this text segments them alike.
    assert_eq!(slots.len(), super::LINE_SEGMENTERS.len());
}

fn analyze(text: &str, style: InlineStyle, mapping: bool) -> BreakAnalysis {
    let limits = Limits::default();
    let mut b = ParagraphBuilder::new(
        &ParagraphStyle {
            root: style,
            ..ParagraphStyle::default()
        },
        &limits,
    );
    b.with_offset_mapping(mapping).push_text(
        TextSource::Dom {
            node: NodeId(1),
            offset: 0,
        },
        text,
    );
    let processed = process(&b.text, &b.items, &b.styles, mapping, &limits).unwrap();
    let mut warnings = WarningSink::default();
    let processed = transform(
        processed,
        &b.styles,
        &limits,
        &mut warnings,
        b.style.writing_mode,
    )
    .unwrap();
    analyze_breaks(&processed, &b.styles, &mut warnings)
}

#[test]
fn both_coordinate_tables_share_a_single_grapheme_pass() {
    let cases: &[(&str, &[u32])] = &[
        ("", &[0]),
        ("ab", &[0, 1, 2]),
        ("e\u{301}👩\u{200D}💻 x", &[0, 3, 14, 15, 16]),
        ("🇯🇵x", &[0, 8, 9]),
    ];
    for &(text, expected) in cases {
        GRAPHEME_VISITS.with(|visits| visits.set(0));
        let result = analyze(text, InlineStyle::default(), true);
        assert_eq!(result.graphemes.as_slice(), expected, "{text:?}");
        assert_eq!(result.typographic_starts(), expected, "{text:?}");
        assert!(std::ptr::eq(
            result.graphemes.as_slice(),
            result.typographic_starts()
        ));
        assert!(std::ptr::eq(
            result.graphemes.as_slice(),
            result.caret_cuts()
        ));
        assert_eq!(
            GRAPHEME_VISITS.with(std::cell::Cell::get),
            if text.is_ascii() { 0 } else { expected.len() },
            "only the complex cases should visit ICU boundaries for {text:?}"
        );
    }
}

#[test]
fn projected_graphemes_keep_both_sides_of_transparent_source_gaps() {
    let bidi = analyze("\u{200E}a\u{200F}b\u{200E}", InlineStyle::default(), true);
    assert_eq!(bidi.graphemes, vec![3, 4, 8]);
    assert_eq!(bidi.typographic_starts(), vec![3, 7, 11]);
    assert_eq!(bidi.caret_cuts(), vec![3, 4, 7, 8, 11]);

    let limits = Limits::default();
    let mut builder = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
    builder
        .push_text(TextSource::Generated { node: NodeId(1) }, "a")
        .push_out_of_flow(NodeId(2), crate::node::OutOfFlowKind::Float)
        .push_text(TextSource::Generated { node: NodeId(3) }, "b");
    let processed = process(
        &builder.text,
        &builder.items,
        &builder.styles,
        true,
        &limits,
    )
    .unwrap();
    assert_eq!(processed.text, "a\u{FFFC}b");
    let result = analyze_breaks(&processed, &builder.styles, &mut WarningSink::default());
    assert_eq!(result.graphemes, vec![0, 1, 5]);
    assert_eq!(result.typographic_starts(), vec![0, 4, 5]);
    assert_eq!(result.caret_cuts(), vec![0, 1, 4, 5]);
}

#[test]
fn css_japanese_strictness_matrix() {
    // CSS Text 4 §6.2: these are literal wrapping expectations, not
    // expectations computed using ICU's strictness options.
    let rows = [
        ("日〜本", [true, true, false]),
        ("日゠本", [true, true, false]),
        ("日ぁ本", [true, false, false]),
        ("日ー本", [true, false, false]),
        ("日々本", [true, false, false]),
        ("……日", [true, false, false]),
        ("日・本", [true, false, false]),
        ("日：本", [true, false, false]),
        ("日；本", [true, false, false]),
        ("日！本", [true, false, false]),
        ("日？本", [true, false, false]),
        ("日％本", [true, false, false]),
        ("＄日本", [true, false, false]),
        ("日‐本", [true, false, false]),
        ("日–本", [true, false, false]),
    ];
    let mut failures = Vec::new();
    for lang in ["ja", "zh"] {
        for (text, expected) in rows {
            for (mode, allowed) in [LineBreak::Loose, LineBreak::Normal, LineBreak::Strict]
                .into_iter()
                .zip(expected)
            {
                let result = analyze(
                    text,
                    InlineStyle {
                        lang: Some(lang.into()),
                        line_break: mode,
                        ..InlineStyle::default()
                    },
                    true,
                );
                let opportunity = result.at(3);
                let expected = if allowed {
                    BreakClass::Allowed
                } else {
                    BreakClass::Prohibited
                };
                if opportunity.class != expected || opportunity.min_content != allowed {
                    failures.push(format!(
                        "{lang} {mode:?} {text:?}: {:?}/min={} expected {expected:?}/min={allowed}",
                        opportunity.class, opportunity.min_content
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn css_strictness_preserves_other_break_contracts() {
    for lang in [None, Some("en"), Some("ja-JP"), Some("zh-Hant")] {
        for mode in [LineBreak::Loose, LineBreak::Normal, LineBreak::Strict] {
            let style = InlineStyle {
                lang: lang.map(str::to_owned),
                line_break: mode,
                ..InlineStyle::default()
            };
            assert_eq!(
                analyze("日ぁ本", style.clone(), true).at(3).class,
                if mode == LineBreak::Loose {
                    BreakClass::Allowed
                } else {
                    BreakClass::Prohibited
                },
                "CJ {lang:?} {mode:?}"
            );
            assert_eq!(
                analyze("日〜本", style.clone(), true).at(3).class,
                if matches!(lang, Some("ja-JP" | "zh-Hant")) && mode != LineBreak::Strict {
                    BreakClass::Allowed
                } else {
                    BreakClass::Prohibited
                },
                "hyphen-like {lang:?} {mode:?}"
            );
            assert_eq!(
                analyze("a‐b", style.clone(), true).at(1).class,
                BreakClass::Prohibited
            );
            assert_eq!(
                analyze(
                    "日ぁ本",
                    InlineStyle {
                        text_wrap_mode: TextWrapMode::NoWrap,
                        ..style.clone()
                    },
                    true,
                )
                .at(3)
                .class,
                BreakClass::Prohibited
            );
            assert_eq!(
                analyze(
                    "日ぁ本",
                    InlineStyle {
                        line_break: LineBreak::Anywhere,
                        ..style.clone()
                    },
                    true,
                )
                .at(3)
                .class,
                BreakClass::Allowed
            );
            assert_eq!(
                analyze(
                    "日本",
                    InlineStyle {
                        word_break: WordBreak::KeepAll,
                        ..style
                    },
                    true,
                )
                .at(3)
                .class,
                BreakClass::Prohibited
            );
        }
    }
}

#[test]
fn normal_cj_tailoring_looks_through_inline_bidi_controls() {
    for mode in [LineBreak::Normal, LineBreak::Loose, LineBreak::Anywhere] {
        let limits = Limits::default();
        let style = InlineStyle {
            lang: Some("ja".into()),
            line_break: mode,
            ..InlineStyle::default()
        };
        let mut b = ParagraphBuilder::new(
            &ParagraphStyle {
                root: style.clone(),
                ..ParagraphStyle::default()
            },
            &limits,
        );
        b.push_text(TextSource::Generated { node: NodeId(1) }, "日")
            .open_inline(NodeId(2), &style, InlineEdges::default())
            .push_text(
                TextSource::Generated { node: NodeId(3) },
                "\u{2066}ぁ\u{3099}\u{2069}",
            )
            .close_inline();
        let processed = process(&b.text, &b.items, &b.styles, true, &limits).unwrap();
        let mut warnings = WarningSink::default();
        let processed = transform(
            processed,
            &b.styles,
            &limits,
            &mut warnings,
            b.style.writing_mode,
        )
        .unwrap();
        let breaks = analyze_breaks(&processed, &b.styles, &mut warnings);
        assert_eq!(
            breaks.at(3).class,
            if mode == LineBreak::Normal {
                BreakClass::Prohibited
            } else {
                BreakClass::Allowed
            }
        );
        // The combining mark remains in its base character even with
        // anywhere; source byte positions are not new character cuts.
        assert!(breaks.opportunities.iter().all(|o| o.offset != 9));
    }
}

#[test]
fn ascii_pairs_follow_the_browser_table() {
    let class = |text: &str, at: u32, style: InlineStyle| analyze(text, style, true).at(at).class;
    let normal = InlineStyle::default;
    // UAX #14 breaks after '!' before a letter; browsers keep "!A".
    assert_eq!(class("!A", 1, normal()), BreakClass::Prohibited);
    // Browsers break after '?' and before '(' after some punctuation,
    // which UAX #14 does not.
    assert_eq!(class("?A", 1, normal()), BreakClass::Allowed);
    assert_eq!(class("?\"", 1, normal()), BreakClass::Prohibited);
    assert_eq!(class("!(", 1, normal()), BreakClass::Allowed);
    assert_eq!(class("a(", 1, normal()), BreakClass::Prohibited);
    // A hyphen breaks before letters, and before digits only after an
    // alphanumeric (not a minus sign).
    assert_eq!(class("a-b", 2, normal()), BreakClass::Allowed);
    assert_eq!(class("a-1", 2, normal()), BreakClass::Allowed);
    assert_eq!(class("(-1", 2, normal()), BreakClass::Prohibited);
    assert_eq!(class("-1", 1, normal()), BreakClass::Prohibited);
    assert_eq!(class("a-$", 2, normal()), BreakClass::Prohibited);
    // Spaces and non-ASCII neighbors keep UAX #14.
    assert_eq!(class("a b", 2, normal()), BreakClass::Allowed);
    assert_eq!(class("!\u{3042}", 1, normal()), BreakClass::Allowed);
    // Keep-all uses the table; break-all and anywhere keep their own
    // rules.
    let keep_all = InlineStyle {
        word_break: WordBreak::KeepAll,
        ..InlineStyle::default()
    };
    assert_eq!(class("!A", 1, keep_all), BreakClass::Prohibited);
    let break_all = InlineStyle {
        word_break: WordBreak::BreakAll,
        ..InlineStyle::default()
    };
    assert_eq!(class("aa", 1, break_all), BreakClass::Allowed);
    let anywhere = InlineStyle {
        line_break: LineBreak::Anywhere,
        ..InlineStyle::default()
    };
    assert_eq!(class("!A", 1, anywhere), BreakClass::Allowed);
}

#[test]
fn japanese_auto_phrase_breaks_between_phrases_and_falls_back_to_normal() {
    let style = |lang: &str| InlineStyle {
        word_break: WordBreak::AutoPhrase,
        lang: Some(lang.to_owned()),
        ..InlineStyle::default()
    };
    // Offsets of each opportunity class, ignoring the paragraph start.
    let classes = |text: &str, style: InlineStyle| {
        let analysis = analyze(text, style, true);
        let pick = |class| {
            analysis
                .opportunities
                .iter()
                .filter(|o| o.class == class)
                .map(|o| (o.offset, o.min_content))
                .collect::<Vec<_>>()
        };
        (
            pick(BreakClass::Allowed),
            pick(BreakClass::Fallback),
            pick(BreakClass::Emergency),
        )
    };
    // 東京へ|行きましょう。: one phrase break, after へ (9 bytes); every
    // other boundary that `normal` allows is a fallback break that does
    // not count for min-content (none before the small kana ょ).
    let text = "東京へ行きましょう。";
    let (allowed, fallback, emergency) = classes(text, style("ja"));
    assert_eq!(allowed, [(9, true)]);
    assert_eq!(
        fallback,
        [3, 6, 12, 15, 18, 24].map(|at| (at, false)).to_vec()
    );
    assert_eq!(emergency, []);
    // A phrase never breaks where `normal` does not, as after the
    // opening quotation mark before a run.
    assert_eq!(classes("\"東京\"へ", style("ja")).0, []);
    // Japanese with a region subtag still takes phrases.
    assert_eq!(classes(text, style("ja-JP")).0, [(9, true)]);
    // Other languages break as normal.
    let normal = classes(
        text,
        InlineStyle {
            lang: Some("ja".to_owned()),
            ..InlineStyle::default()
        },
    );
    assert_eq!(
        classes(text, style("zh")),
        classes(
            text,
            InlineStyle {
                lang: Some("zh".to_owned()),
                ..InlineStyle::default()
            }
        )
    );
    assert_eq!(
        normal.0.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
        [3, 6, 9, 12, 15, 18, 24]
    );
    // A run of kana and kanji breaks before Latin letters.
    let (allowed, _, _) = classes("ロゴがUnicode", style("ja"));
    assert_eq!(allowed, [(9, true)]);
    // overflow-wrap keeps the fallback breaks ahead of its own emergency
    // breaks; `anywhere` makes both count for min-content.
    for (overflow_wrap, min_content) in [
        (OverflowWrap::BreakWord, false),
        (OverflowWrap::Anywhere, true),
    ] {
        let (allowed, fallback, emergency) = classes(
            text,
            InlineStyle {
                overflow_wrap,
                ..style("ja")
            },
        );
        assert_eq!(allowed, [(9, true)]);
        assert_eq!(
            fallback,
            [3, 6, 12, 15, 18, 24].map(|at| (at, min_content)).to_vec()
        );
        assert_eq!(emergency, [(21, min_content), (27, min_content)]);
    }
}

#[test]
fn auto_phrase_soft_hyphens_do_not_count_for_min_content() {
    let normal = analyze("con\u{ad}sid", InlineStyle::default(), true).at(5);
    assert_eq!(
        (normal.class, normal.min_content),
        (BreakClass::Hyphen, true)
    );
    for lang in ["en", "ja"] {
        let style = InlineStyle {
            word_break: WordBreak::AutoPhrase,
            lang: Some(lang.to_owned()),
            ..InlineStyle::default()
        };
        let phrase = analyze("con\u{ad}sid", style, true).at(5);
        assert_eq!(
            (phrase.class, phrase.min_content),
            (BreakClass::Hyphen, false),
            "{lang}"
        );
    }
}

#[test]
fn strictness_and_locale() {
    let ja = InlineStyle {
        lang: Some("ja".to_owned()),
        ..InlineStyle::default()
    };
    assert_eq!(
        analyze(
            "あぁい",
            InlineStyle {
                line_break: LineBreak::Strict,
                ..ja.clone()
            },
            true
        )
        .at(3)
        .class,
        BreakClass::Prohibited
    );
    assert_eq!(
        analyze(
            "あぁい",
            InlineStyle {
                line_break: LineBreak::Loose,
                ..ja
            },
            true
        )
        .at(3)
        .class,
        BreakClass::Allowed
    );
}

#[test]
fn break_all_keep_all_anywhere() {
    assert_eq!(
        analyze("abc", InlineStyle::default(), true).at(1).class,
        BreakClass::Prohibited
    );
    assert_eq!(
        analyze(
            "abc",
            InlineStyle {
                word_break: WordBreak::BreakAll,
                ..InlineStyle::default()
            },
            true
        )
        .at(1)
        .class,
        BreakClass::Allowed
    );
    assert_eq!(
        analyze("日本語", InlineStyle::default(), true).at(3).class,
        BreakClass::Allowed
    );
    assert_eq!(
        analyze(
            "日本語",
            InlineStyle {
                word_break: WordBreak::KeepAll,
                ..InlineStyle::default()
            },
            true
        )
        .at(3)
        .class,
        BreakClass::Prohibited
    );
    assert_eq!(
        analyze(
            "a\u{A0}b",
            InlineStyle {
                line_break: LineBreak::Anywhere,
                word_break: WordBreak::KeepAll,
                ..InlineStyle::default()
            },
            true
        )
        .at(1)
        .class,
        BreakClass::Allowed
    );
}

#[test]
fn manual_suppresses_thai_lexical_breaks_but_preserves_explicit_and_anywhere_breaks() {
    let thai = "ภาษาไทยภาษาไทย";
    let boundary = "ภาษา".len() as u32;
    assert_eq!(
        analyze(thai, InlineStyle::default(), true)
            .at(boundary)
            .class,
        BreakClass::Allowed,
        "normal uses Thai lexical word boundaries"
    );
    let manual = InlineStyle {
        word_break: WordBreak::Manual,
        ..InlineStyle::default()
    };
    let blocked = analyze(thai, manual.clone(), true).at(boundary);
    assert_eq!(blocked.class, BreakClass::Prohibited);
    assert!(!blocked.min_content);
    assert_eq!(
        analyze("ภาษา\u{200B}ไทย", manual.clone(), true)
            .at(("ภาษา\u{200B}".len()) as u32)
            .class,
        BreakClass::Allowed,
        "authored zero-width space remains a break opportunity"
    );
    assert_eq!(
        analyze(
            thai,
            InlineStyle {
                line_break: LineBreak::Anywhere,
                ..manual.clone()
            },
            true
        )
        .at(boundary)
        .class,
        BreakClass::Allowed
    );
    let emergency = analyze(
        thai,
        InlineStyle {
            overflow_wrap: OverflowWrap::Anywhere,
            ..manual.clone()
        },
        true,
    )
    .at(boundary);
    assert_eq!(emergency.class, BreakClass::Emergency);
    assert!(emergency.min_content);
    assert_eq!(
        analyze("日本語", manual, true).at(3).class,
        BreakClass::Allowed,
        "manual must retain normal CJK breaks"
    );
}

#[test]
fn manual_treats_thai_as_alphabetic_at_other_class_boundaries() {
    let lb = icu_properties::CodePointMapData::<icu_properties::props::LineBreak>::new();
    for c in ['a', 'Ā', 'ꓐ', '𐐀'] {
        assert_eq!(
            lb.get(c),
            icu_properties::props::LineBreak::Alphabetic,
            "{c:?}"
        );
    }
    let manual = InlineStyle {
        word_break: WordBreak::Manual,
        ..InlineStyle::default()
    };
    for text in ["ภาษา๐", "ภาษา§"] {
        assert_eq!(
            analyze(text, InlineStyle::default(), true)
                .at("ภาษา".len() as u32)
                .class,
            BreakClass::Allowed,
            "ICU normal initially permits this SA boundary in {text:?}"
        );
    }
    for (text, at) in [
        ("ภาษา๐", "ภาษา".len() as u32),
        ("ภาษา§", "ภาษา".len() as u32),
        ("ภาษา$", "ภาษา".len() as u32),
        ("$ภาษา", "$".len() as u32),
    ] {
        let result = analyze(text, manual.clone(), true).at(at);
        assert_eq!(result.class, BreakClass::Prohibited, "{text:?}");
        assert!(!result.min_content, "{text:?}");
    }
}

#[test]
fn nowrap_no_soft_breaks() {
    let p = analyze(
        "ab\ncd",
        InlineStyle {
            word_break: WordBreak::BreakAll,
            overflow_wrap: OverflowWrap::Anywhere,
            text_wrap_mode: TextWrapMode::NoWrap,
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..InlineStyle::default()
        },
        true,
    );
    assert_eq!(p.at(1).class, BreakClass::Prohibited);
    assert_eq!(p.at(3).class, BreakClass::Mandatory);
    let p = analyze("a\u{2028}b", InlineStyle::default(), true);
    assert_eq!(p.at(4).class, BreakClass::Mandatory);
}

#[test]
fn overflow_wrap_intrinsic_distinction() {
    let p = analyze(
        "abc",
        InlineStyle {
            overflow_wrap: OverflowWrap::BreakWord,
            ..InlineStyle::default()
        },
        true,
    );
    assert_eq!(p.at(1).class, BreakClass::Emergency);
    assert!(!p.at(1).min_content);
    let p = analyze(
        "abc",
        InlineStyle {
            overflow_wrap: OverflowWrap::Anywhere,
            ..InlineStyle::default()
        },
        true,
    );
    assert_eq!(p.at(1).class, BreakClass::Emergency);
    assert!(p.at(1).min_content);
}

#[test]
fn word_break_break_word_uses_anywhere_breaks_for_min_content() {
    for overflow_wrap in [
        OverflowWrap::Normal,
        OverflowWrap::BreakWord,
        OverflowWrap::Anywhere,
    ] {
        let p = analyze(
            "abc",
            InlineStyle {
                word_break: WordBreak::BreakWord,
                overflow_wrap,
                ..InlineStyle::default()
            },
            true,
        );
        for offset in [1, 2] {
            let opportunity = p.at(offset);
            assert_eq!(
                opportunity.class,
                BreakClass::Emergency,
                "overflow-wrap={overflow_wrap:?}, offset={offset}"
            );
            assert!(
                opportunity.min_content,
                "overflow-wrap={overflow_wrap:?}, offset={offset}"
            );
        }
    }
}

#[test]
fn manual_soft_hyphen() {
    assert_eq!(
        analyze("ab\u{AD}cd", InlineStyle::default(), true)
            .at(4)
            .class,
        BreakClass::Hyphen
    );
    assert_eq!(
        analyze(
            "ab\u{AD}cd",
            InlineStyle {
                hyphens: Hyphens::None,
                ..InlineStyle::default()
            },
            true
        )
        .at(4)
        .class,
        BreakClass::Prohibited
    );
    assert_eq!(
        analyze(
            "ab\u{AD}cd",
            InlineStyle {
                line_break: LineBreak::Anywhere,
                ..InlineStyle::default()
            },
            true
        )
        .at(4)
        .class,
        BreakClass::Allowed
    );
    let before_space = analyze("ab\u{AD} cd", InlineStyle::default(), true);
    assert_eq!(before_space.at(4).class, BreakClass::Prohibited);
    assert!(!before_space.at(4).min_content);
    assert_eq!(before_space.at(5).class, BreakClass::Allowed);
    let full_width = analyze(
        "ab\u{AD} cd",
        InlineStyle {
            text_transform: TextTransform::FullWidth,
            ..InlineStyle::default()
        },
        true,
    );
    assert_eq!(full_width.at(8).class, BreakClass::Prohibited);
    assert_eq!(full_width.at(11).class, BreakClass::Allowed);
}

#[test]
fn nbsp_word_joiner_zwj_graphemes() {
    let p = analyze(
        "e\u{301}👩\u{200D}💻 x",
        InlineStyle {
            line_break: LineBreak::Anywhere,
            ..InlineStyle::default()
        },
        true,
    );
    assert_eq!(p.graphemes, vec![0, 3, 14, 15, 16]);
    assert_eq!(p.at(3).class, BreakClass::Allowed);
    assert_eq!(p.at(7).class, BreakClass::Prohibited);
    for (text, at) in [("ab\u{A0}cd", 2), ("ab\u{A0}cd", 4), ("ab\u{2060}cd", 2)] {
        assert_eq!(
            analyze(text, InlineStyle::default(), true).at(at).class,
            BreakClass::Prohibited
        );
    }
}

#[test]
fn complex_scripts_feature_modes() {
    let p = analyze("ภาษาไทย", InlineStyle::default(), true);
    #[cfg(feature = "complex-scripts")]
    {
        assert_eq!(p.at(3).class, BreakClass::Prohibited);
        assert_eq!(p.at(12).class, BreakClass::Allowed);
    }
    #[cfg(not(feature = "complex-scripts"))]
    {
        for at in &p.graphemes[1..p.graphemes.len() - 1] {
            assert_eq!(p.at(*at).class, BreakClass::Allowed);
        }
    }
}

#[test]
fn expanded_transform_is_indivisible_without_dom_mapping() {
    for mapping in [true, false] {
        let p = analyze(
            "ßx",
            InlineStyle {
                text_transform: TextTransform::Uppercase,
                line_break: LineBreak::Anywhere,
                ..InlineStyle::default()
            },
            mapping,
        );
        assert_eq!(p.graphemes, [0, 1, 2, 3]);
        assert!(p.has_matching_starts());
        assert_eq!(p.caret_cuts(), [0, 2, 3]);
        assert_eq!(p.at(1).class, BreakClass::Prohibited);
        assert_eq!(p.at(2).class, BreakClass::Allowed);
    }
}

#[test]
fn many_styles_shared_segmenter_passes() {
    let limits = Limits::default();
    let mut b = ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
    for i in 0..4096 {
        let s = InlineStyle {
            font_size: 16.0 + i as f32,
            ..InlineStyle::default()
        };
        b.open_inline(NodeId(i + 1), &s, InlineEdges::default())
            .push_text(
                TextSource::Generated {
                    node: NodeId(i + 10000),
                },
                "a",
            )
            .close_inline();
    }
    let p = process(&b.text, &b.items, &b.styles, false, &limits).unwrap();
    GRAPHEME_VISITS.with(|visits| visits.set(0));
    let p = analyze_breaks(&p, &b.styles, &mut WarningSink::default());
    assert_eq!(p.graphemes.len(), 4097);
    assert_eq!(GRAPHEME_VISITS.with(std::cell::Cell::get), 0);
    assert!(
        p.opportunities
            .iter()
            .all(|o| o.class == BreakClass::Prohibited)
    );
}
#[test]
fn final_forced_separator_stays_mandatory() {
    let s = InlineStyle {
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        ..Default::default()
    };
    assert_eq!(analyze("a\n", s, true).at(2).class, BreakClass::Mandatory);
}

#[test]
fn nowrap_atomic_and_tab_units_do_not_introduce_soft_breaks() {
    let limits = Limits::default();
    let root = InlineStyle {
        text_wrap_mode: TextWrapMode::NoWrap,
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        ..Default::default()
    };
    let style = ParagraphStyle {
        root: root.clone(),
        ..Default::default()
    };
    let mut b = ParagraphBuilder::new(&style, &limits);
    b.push_text(TextSource::Generated { node: NodeId(1) }, "a\t")
        .push_atomic(NodeId(2), &root, InlineEdges::default())
        .push_text(TextSource::Generated { node: NodeId(3) }, "b");
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut cx = crate::LayoutContext::new();
    let p = b.build(&mut cx, &fonts).unwrap();
    assert!(
        p.data
            .units
            .iter()
            .all(|u| u.break_after == BreakClass::Prohibited)
    );
}

#[test]
fn unchanged_projection_borrows_text_across_style_boundaries() {
    use std::borrow::Cow;
    let limits = Limits::default();
    let style = ParagraphStyle::default();
    for (text, borrowed) in [("abc", true), ("日本語", true), ("a\u{200f}b", false)] {
        let mut b = ParagraphBuilder::new(&style, &limits);
        b.push_text(TextSource::Generated { node: NodeId(1) }, text)
            .open_inline(NodeId(2), &style.root, InlineEdges::default())
            .push_text(TextSource::Generated { node: NodeId(3) }, "e\u{301}")
            .close_inline();
        let input = process(&b.text, &b.items, &b.styles, true, &limits).unwrap();
        let projection = super::Projection::new(&input);
        assert_eq!(matches!(projection.text, Cow::Borrowed(_)), borrowed);
        assert_eq!(
            matches!(projection.spans, super::ProjectionSpans::Identity(_)),
            borrowed
        );
        if borrowed {
            let mut cursor = 0;
            for offset in (0..=input.text.len()).filter(|&i| input.text.is_char_boundary(i)) {
                assert_eq!(projection.upstream(offset), offset as u32);
                assert_eq!(projection.upstream_from(&mut cursor, offset), offset as u32);
            }
        }
        assert_eq!(
            projection.text,
            format!("{}e\u{301}", text.replace('\u{200f}', ""))
        );
    }
}

#[test]
fn direct_prefix_restarts_icu_at_the_last_base() {
    use icu_segmenter::GraphemeClusterSegmenter;
    for tail in [
        "",
        "\r\n",
        "a\u{301}",
        "👩‍🚀",
        "🇯🇵🇬🇧",
        "क्‍ष",
        "각",
        "\u{600}界",
    ] {
        for prefix in ["", "あ", "Latin 日本語123"] {
            let text = format!("{prefix}{tail}");
            let expected: Vec<_> = GraphemeClusterSegmenter::new()
                .segment_str(&text)
                .map(|at| at as u32)
                .collect();
            assert_eq!(super::direct_graphemes(&text), expected, "{text:?}");
        }
    }
    GRAPHEME_VISITS.with(|visits| visits.set(0));
    let cuts = super::direct_graphemes("日本語x\u{301}");
    assert_eq!(cuts, [0, 3, 6, 9, 12]);
    assert_eq!(GRAPHEME_VISITS.with(std::cell::Cell::get), 2);
}

#[test]
fn simple_line_cuts_match_tailored_icu() {
    use icu_segmenter::options::LineBreakWordOption;
    for ja_zh in [true, false] {
        let profile = super::Profile {
            strict: 0,
            word: 0,
            ja_zh,
        };
        let segmenter = super::line_segmenter(profile, LineBreakWordOption::Normal);
        for len in 0..=6 {
            for mut n in 0..4usize.pow(len) {
                let text: String = (0..len)
                    .map(|_| {
                        let c = ['A', 'z', '0', ' '][n % 4];
                        n /= 4;
                        c
                    })
                    .collect();
                let reference =
                    super::AsciiTailored::new(&text, segmenter.segment_str(&text), true);
                assert!(
                    super::simple_line_cuts(&text, profile)
                        .unwrap()
                        .eq(reference),
                    "{text:?}"
                );
            }
        }
        for text in ["a-b", "a\tb", "a\u{a0}b", "aあ"] {
            assert!(super::simple_line_cuts(text, profile).is_none());
        }
    }
}

#[test]
fn leading_control_preserves_the_first_projected_break() {
    let result = analyze("\u{200f}a\u{202a}b\u{202c}", InlineStyle::default(), true);
    assert_eq!(result.graphemes[0], 3);
    assert_eq!(result.at(3).class, BreakClass::Allowed);
}

#[test]
fn fast_line_properties_match_icu_for_all_scalars() {
    use icu_properties::{CodePointMapData, props::LineBreak as L};
    let lb = CodePointMapData::<L>::new();
    assert!(!super::starts_with_conditional_starter(""));
    let mut buf = [0; 4];
    for c in char::MIN..=char::MAX {
        let class = lb.get(c);
        assert_eq!(
            super::is_mandatory_break(c),
            matches!(class, L::MandatoryBreak | L::NextLine),
            "{c:?}"
        );
        assert_eq!(
            super::starts_with_conditional_starter(c.encode_utf8(&mut buf)),
            class == L::ConditionalJapaneseStarter,
            "{c:?}"
        );
    }
}

#[test]
fn active_profiles_preserve_sorted_unique_order() {
    let mut expected = std::collections::BTreeSet::new();
    let mut bits = 0;
    assert!(super::Profile::active(bits).next().is_none());
    for strict in (0..4).rev() {
        for word in 0..=super::PHRASE {
            for ja_zh in [true, false] {
                let profile = super::Profile {
                    strict,
                    word,
                    ja_zh,
                };
                expected.insert(profile);
                bits |= profile.bit();
                assert!(super::Profile::active(bits).eq(expected.iter().copied()));
            }
        }
    }
}

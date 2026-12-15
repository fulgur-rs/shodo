//! Japanese phrase boundaries for `word-break: auto-phrase`.
//!
//! Browsers that implement `auto-phrase` break Japanese text with ICU's
//! `lw=phrase` line breaking: kana and kanji stay together as in `keep-all`,
//! and an AdaBoost model (BudouX, as packaged in ICU) adds a break opportunity
//! between phrases. This module reproduces the model part: it scores every
//! boundary inside a run of kana and kanji, and decides whether the run's own
//! edges break, the way ICU's `MlBreakEngine` does.

mod ja_model;

use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::props::{Alphabetic, GeneralCategory, Script};
use icu_properties::{CodePointMapData, CodePointSetData};

/// Reports, in ascending order, the byte offsets in `text` where the phrase
/// model adds a break opportunity. Offsets are inside or at the edges of runs
/// of Han, Hiragana and Katakana; other opportunities are left to the
/// ordinary line-break rules.
pub(crate) fn phrase_boundaries(text: &str, mut emit: impl FnMut(usize)) {
    let script = CodePointMapData::<Script>::new();
    let gc = CodePointMapData::<GeneralCategory>::new();
    let alphabetic = CodePointSetData::new::<Alphabetic>();
    let nfkc = ComposingNormalizerBorrowed::new_nfkc();
    let in_run = |c: char| {
        matches!(
            script.get(c),
            Script::Han | Script::Hiragana | Script::Katakana
        ) || matches!(c, '\u{30fc}' | '\u{ff70}' | '\u{ff9e}' | '\u{ff9f}')
    };
    let mut before: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((start, first)) = chars.next() {
        if !in_run(first) {
            before = Some(first);
            continue;
        }
        // The run starts with a break only after closing punctuation.
        if before.is_some_and(|c| {
            matches!(
                gc.get(c),
                GeneralCategory::ConnectorPunctuation
                    | GeneralCategory::DashPunctuation
                    | GeneralCategory::ClosePunctuation
                    | GeneralCategory::FinalPunctuation
                    | GeneralCategory::OtherPunctuation
            )
        }) {
            emit(start);
        }
        // The model sees the run in NFKC. A scalar whose normalization is
        // not a single scalar is kept as written; a halfwidth voiced or
        // semi-voiced sound mark composes with the kana before it.
        let read = |at: usize, c: char, chars: &mut Chars<'_>, end: &mut usize| {
            *end = at + c.len_utf8();
            if let Some(&(mark, m)) = chars.peek()
                && matches!(m, '\u{ff9e}' | '\u{ff9f}')
                && let Some(composed) = single_nfkc(&nfkc, &text[at..mark + m.len_utf8()])
            {
                chars.next();
                *end = mark + m.len_utf8();
                return (at, composed);
            }
            let mut buf = [0; 4];
            (at, single_nfkc(&nfkc, c.encode_utf8(&mut buf)).unwrap_or(c))
        };
        // Window of the six scalars around the boundary before slot 3:
        // three before it and three from it on.
        let mut window: [Option<char>; 6] = [None; 6];
        let mut offsets = [0usize; 6];
        let mut end = start;
        let mut next = Some(read(start, first, &mut chars, &mut end));
        let push = |window: &mut [Option<char>; 6], offsets: &mut [usize; 6], item| {
            window.rotate_left(1);
            offsets.rotate_left(1);
            window[5] = None;
            if let Some((at, c)) = item {
                window[5] = Some(c);
                offsets[5] = at;
            }
        };
        let mut advance = |chars: &mut Chars<'_>| {
            let item = next.take();
            next = chars
                .next_if(|(_, c)| in_run(*c))
                .map(|(at, c)| read(at, c, chars, &mut end));
            item
        };
        for _ in 0..4 {
            let item = advance(&mut chars);
            push(&mut window, &mut offsets, item);
        }
        while window[3].is_some() {
            if score(&window) > 0 {
                emit(offsets[3]);
            }
            let item = advance(&mut chars);
            push(&mut window, &mut offsets, item);
        }
        // The run ends with a break only before a digit, an opening
        // punctuation mark or a letter.
        if let Some(&(_, after)) = chars.peek()
            && (alphabetic.contains(after)
                || matches!(
                    gc.get(after),
                    GeneralCategory::DecimalNumber
                        | GeneralCategory::InitialPunctuation
                        | GeneralCategory::OpenPunctuation
                ))
        {
            emit(end);
        }
    }
}

type Chars<'a> = core::iter::Peekable<core::str::CharIndices<'a>>;

/// The NFKC form of `s` when it is a single scalar.
fn single_nfkc(nfkc: &ComposingNormalizerBorrowed<'_>, s: &str) -> Option<char> {
    if nfkc.is_normalized(s) {
        let mut scalars = s.chars();
        return scalars.next().filter(|_| scalars.next().is_none());
    }
    let normalized = nfkc.normalize(s);
    let mut scalars = normalized.chars();
    scalars.next().filter(|_| scalars.next().is_none())
}

/// The model's score for a break before `window[3]`; positive breaks.
fn score(window: &[Option<char>; 6]) -> i32 {
    // Features read 1, 2 or 3 consecutive window slots starting here.
    const FEATURES: [(usize, usize); 13] = [
        (0, 1),
        (1, 1),
        (2, 1),
        (3, 1),
        (4, 1),
        (5, 1),
        (1, 2),
        (2, 2),
        (3, 2),
        (0, 3),
        (1, 3),
        (2, 3),
        (3, 3),
    ];
    let mut score = ja_model::BASE;
    for (table, (first, len)) in ja_model::TABLES.iter().zip(FEATURES) {
        let mut key = 0u64;
        let mut complete = true;
        for slot in &window[first..first + len] {
            match slot {
                Some(c) => key = (key << 21) | u64::from(u32::from(*c)),
                None => complete = false,
            }
        }
        if complete && let Ok(i) = table.binary_search_by_key(&key, |(k, _)| *k) {
            score += i32::from(table[i].1);
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrases(text: &str) -> Vec<&str> {
        let mut cuts = vec![0];
        phrase_boundaries(text, |at| cuts.push(at));
        cuts.push(text.len());
        assert!(cuts.is_sorted(), "{text}: {cuts:?}");
        cuts.windows(2).map(|w| &text[w[0]..w[1]]).collect()
    }

    #[test]
    fn representative_japanese_sentences_split_into_phrases() {
        // Expected phrases are ICU's ML engine on the same model, with
        // ordinary rule breaks (after 、 and 。) not reported here.
        for (text, expected) in [
            ("東京へ行きましょう。", vec!["東京へ", "行きましょう。"]),
            (
                "私はその人を常に先生と呼んでいた。",
                vec!["私は", "その", "人を", "常に", "先生と", "呼んでいた。"],
            ),
            (
                "明日の会議は午後三時から第二会議室で行います。",
                vec![
                    "明日の",
                    "会議は",
                    "午後三時から",
                    "第二会議室で",
                    "行います。",
                ],
            ),
            (
                "ご不明な点がございましたら",
                vec!["ご不明な", "点が", "ございましたら"],
            ),
            (
                "新しいブラウザの機能を試してみましょう",
                vec!["新しい", "ブラウザの", "機能を", "試してみましょう"],
            ),
        ] {
            assert_eq!(phrases(text), expected, "{text}");
        }
    }

    #[test]
    fn runs_break_at_edges_only_next_to_the_listed_classes() {
        // A run ends with a break before a letter, a digit or an opening
        // bracket, and starts with one after closing punctuation.
        assert_eq!(
            phrases("ロゴがＵｎｉｃｏｄｅ"),
            ["ロゴが", "Ｕｎｉｃｏｄｅ"]
        );
        assert_eq!(phrases("率９０"), ["率", "９０"]);
        assert_eq!(phrases("る文字「京都"), ["る", "文字", "「京都"]);
        assert_eq!(phrases("」京都"), ["」", "京都"]);
        // No break next to NBSP, WJ or ZWJ, nor after an opening bracket.
        for text in ["東京\u{a0}へ", "東京\u{2060}へ", "東京\u{200d}へ", "「東京"] {
            assert_eq!(phrases(text), [text], "{text:?}");
        }
        assert_eq!(phrases(""), [""]);
        assert_eq!(phrases("abc"), ["abc"]);
        assert_eq!(phrases("あ"), ["あ"]);
    }

    #[test]
    fn halfwidth_katakana_is_scored_as_its_fullwidth_form() {
        // Voiced sound marks compose with the kana before them.
        let full = phrases("テクノロジーを使う");
        let half = phrases("ﾃｸﾉﾛｼﾞｰを使う");
        assert_eq!(full.len(), half.len(), "{full:?} {half:?}");
        assert_eq!(phrases("ﾊﾟｿｺﾝで見る").len(), phrases("パソコンで見る").len());
        // A Katakana square word normalizes to several scalars; the model
        // then scores it as written.
        assert_eq!(phrases("㌀を使う").concat(), "㌀を使う");
    }
}

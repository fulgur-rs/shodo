//! Contextual script resolution using Unicode script extensions and brackets.
use icu_properties::{
    CodePointMapData,
    props::{BidiMirroringGlyph, BidiPairedBracketType, Script},
    script::ScriptWithExtensions,
};
use std::collections::BTreeMap;
use unicode_bidi::{BidiDataSource, HardcodedBidiData};

fn neutral(script: Script) -> bool {
    matches!(script, Script::Common | Script::Inherited | Script::Unknown)
}

/// ASCII letters are Latin and every other ASCII character is Common, so
/// ASCII skips the property trie.
fn ascii_script(c: char) -> Option<Script> {
    c.is_ascii().then(|| {
        if c.is_ascii_alphabetic() {
            Script::Latin
        } else {
            Script::Common
        }
    })
}

/// The only ASCII characters with a matched opening bracket are `()[]{}`.
fn matched_bracket(c: char) -> Option<unicode_bidi::data_source::BidiMatchedOpeningBracket> {
    // unicode-bidi scans the pair table. Rule out non-brackets with ICU,
    // keeping unicode-bidi's canonical opening character for actual pairs.
    if c.is_ascii() {
        if !matches!(c, '(' | ')' | '[' | ']' | '{' | '}') {
            return None;
        }
    } else if CodePointMapData::<BidiMirroringGlyph>::new()
        .get(c)
        .paired_bracket_type
        == BidiPairedBracketType::None
    {
        return None;
    }
    HardcodedBidiData.bidi_matched_opening_bracket(c)
}

pub(super) fn resolve(scalars: &[super::itemize::Scalar]) -> Vec<Script> {
    let mut scripts = Vec::with_capacity(scalars.len());
    resolve_into(scalars, &mut scripts);
    scripts
}

pub(crate) fn resolve_into(scalars: &[super::itemize::Scalar], scripts: &mut Vec<Script>) {
    scripts.clear();
    let data = ScriptWithExtensions::new();
    let permits = |c, script| {
        let ext = data.get_script_extensions_val(c);
        !ext.iter().any(|s| !neutral(s)) || ext.contains(&script)
    };
    // Index each bracket class separately. Removing unmatched inner openings
    // when a closer matches amortizes over all openings, avoiding deep scans.
    let mut openings = Vec::new();
    let mut by_class: BTreeMap<char, Vec<usize>> = BTreeMap::new();
    let mut last = Script::Common;
    let mut unresolved_end = 0;
    for (i, c) in scalars.iter().map(|s| s.c).enumerate() {
        let mut script = ascii_script(c).unwrap_or_else(|| data.get_script_val(c));
        if neutral(script) && permits(c, last) {
            script = last;
        }
        if let Some(bracket) = matched_bracket(c) {
            if bracket.is_open {
                by_class
                    .entry(bracket.opening)
                    .or_default()
                    .push(openings.len());
                openings.push((bracket.opening, i));
            } else if let Some(at) = by_class
                .get(&bracket.opening)
                .and_then(|v| v.last())
                .copied()
            {
                let opening_script = scripts[openings[at].1];
                if !neutral(opening_script) {
                    script = opening_script;
                }
                for (class, _) in openings.drain(at..) {
                    by_class.get_mut(&class).expect("indexed opening").pop();
                }
            }
        }
        if neutral(script) {
            unresolved_end = i + 1;
        } else {
            last = script;
        }
        scripts.push(script);
    }
    // The resolved suffix only supplies its first script to the backward pass.
    last = scripts
        .get(unresolved_end)
        .copied()
        .unwrap_or(Script::Latin);
    for i in (0..unresolved_end).rev() {
        if neutral(scripts[i]) {
            let c = scalars[i].c;
            let ext = data.get_script_extensions_val(c);
            scripts[i] = if permits(c, last) {
                last
            } else {
                ext.iter().find(|s| !neutral(*s)).unwrap_or(Script::Latin)
            };
        }
        last = scripts[i];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_scripts_use_the_immediate_suffix_or_latin_at_end() {
        let resolve_text = |text: &str| {
            let scalars: Vec<_> = text
                .char_indices()
                .map(|(offset, c)| crate::analysis::itemize::Scalar {
                    c,
                    offset: offset as u32,
                    end: (offset + c.len_utf8()) as u32,
                    item: 0,
                    grapheme_start: true,
                })
                .collect();
            resolve(&scalars)
        };
        assert!(resolve_text("").is_empty());
        assert_eq!(resolve_text("..."), [Script::Latin; 3]);
        assert_eq!(
            resolve_text("..あA"),
            [
                Script::Hiragana,
                Script::Hiragana,
                Script::Hiragana,
                Script::Latin
            ]
        );
        // The prolonged sound mark cannot inherit Latin on its left.
        assert_eq!(
            resolve_text("AーアB"),
            [
                Script::Latin,
                Script::Katakana,
                Script::Katakana,
                Script::Latin
            ]
        );
    }

    #[test]
    fn ascii_scripts_match_the_property_tables() {
        let data = ScriptWithExtensions::new();
        for c in '\0'..='\u{7f}' {
            assert_eq!(
                ascii_script(c),
                Some(data.get_script_val(c)),
                "script {c:?}"
            );
        }
        assert_eq!(ascii_script('あ'), None);
    }

    #[test]
    fn bracket_filter_matches_unicode_bidi_for_every_scalar() {
        for c in char::MIN..=char::MAX {
            let expected = HardcodedBidiData
                .bidi_matched_opening_bracket(c)
                .map(|b| (b.opening, b.is_open));
            assert_eq!(
                matched_bracket(c).map(|b| (b.opening, b.is_open)),
                expected,
                "bracket {c:?}"
            );
        }
    }
}

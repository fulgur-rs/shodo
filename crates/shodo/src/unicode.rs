//! Skip ICU set searches in ranges without members of these properties.
use icu_properties::{CodePointSetData, props};

#[inline]
pub(crate) fn default_ignorable(c: char) -> bool {
    // U+3164 HANGUL FILLER interrupts the wide gap before the variation
    // selectors at U+FE00. Keep it on the ICU path.
    if matches!(c, '\0'..='\u{ac}' | '\u{61d}'..='\u{115e}'
        | '\u{2070}'..='\u{3163}' | '\u{3165}'..='\u{fdff}')
    {
        return false;
    }
    CodePointSetData::new::<props::DefaultIgnorableCodePoint>().contains(c)
}

#[inline]
pub(crate) fn bidi_control(c: char) -> bool {
    ('\u{61c}'..='\u{2069}').contains(&c)
        && CodePointSetData::new::<props::BidiControl>().contains(c)
}

/// Apart from U+061C, all bidi controls start with the UTF-8 byte 0xe2.
/// Check U+061C directly because its lead byte is common in Arabic.
pub(crate) fn has_bidi_control(text: &str) -> bool {
    !text.is_ascii()
        && (text.contains('\u{061c}') || text.as_bytes().contains(&0xe2))
        && text.chars().any(bidi_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_filters_match_icu_for_every_scalar() {
        let controls = CodePointSetData::new::<props::BidiControl>();
        let ignorables = CodePointSetData::new::<props::DefaultIgnorableCodePoint>();
        for c in char::MIN..=char::MAX {
            assert_eq!(default_ignorable(c), ignorables.contains(c), "{c:?}");
            assert_eq!(bidi_control(c), controls.contains(c), "{c:?}");
            assert_eq!(
                has_bidi_control(c.encode_utf8(&mut [0; 4])),
                controls.contains(c),
                "{c:?}"
            );
        }
    }
}

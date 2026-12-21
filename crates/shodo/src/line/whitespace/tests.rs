use super::*;
use unicode_bidi::{BidiClass::*, bidi_class};

#[test]
fn class_shortcuts_match_the_unicode_table() {
    for c in '\0'..=char::MAX {
        let class = bidi_class(c);
        assert_eq!(
            transparent_char(c),
            matches!(
                class,
                LRI | RLI | FSI | PDI | LRE | RLE | LRO | RLO | PDF | BN
            ),
            "transparent {c:?}"
        );
        assert_eq!(
            trailing_char(c),
            matches!(
                class,
                WS | S | B | LRI | RLI | FSI | PDI | LRE | RLE | LRO | RLO | PDF | BN
            ),
            "trailing {c:?}"
        );
    }
}

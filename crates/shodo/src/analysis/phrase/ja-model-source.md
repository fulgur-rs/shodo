Japanese phrase-break model for `word-break: auto-phrase`.

Source: ICU `icu4c/source/data/brkitr/adaboost/jaml.txt`
(https://github.com/unicode-org/icu), the BudouX-derived AdaBoost model that
ICU's `MlBreakEngine` uses for the `ja` locale with `lw=phrase`, and that
Chromium uses for `word-break: auto-phrase`.
License: Unicode License v3 (see LICENSE-UNICODE in this directory).
SHA-256 of source: 845816d923c9b376a91c7eaf18d8e5f7c64903f30b4c62f5292f7c0db5d1e779

`ja_model.rs` holds one table per feature (UW1-UW6 single characters,
BW1-BW3 pairs, TW1-TW4 triples around a candidate boundary). Each key packs
its code points 21 bits apiece, most significant first; tables are sorted by
key for binary search. `BASE` is ICU's halved negated weight sum.

Regenerate with `python3 -I tools/phrase_model.py path/to/jaml.txt`.
No runtime network dependency.

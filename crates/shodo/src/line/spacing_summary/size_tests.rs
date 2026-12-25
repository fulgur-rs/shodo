use super::*;

/// Summaries are copied on every join and kept per unit and per range
/// node, so their size is both a speed and a memory cost. Edges refer to
/// their punctuation entry instead of carrying a copy.
#[test]
fn edges_and_summaries_stay_compact() {
    assert!(std::mem::size_of::<Edge>() <= 24, "Edge grew");
    assert!(std::mem::size_of::<Summary>() <= 64, "Summary grew");
}

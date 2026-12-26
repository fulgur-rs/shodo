use super::OwnerCursor;

#[test]
fn owner_cursor_preserves_last_containing_range() {
    for seed in 0..32 {
        let mut ranges: Vec<_> = (0..32)
            .map(|i| {
                let start = (i * 7 + seed) % 13;
                start..start + (i * 3 + seed) % 11
            })
            .collect();
        // Includes empty, equal-start, nested and crossing ranges.
        ranges.sort_by_key(|r| r.start);
        let mut cursor = OwnerCursor::default();
        for offset in (0..25).flat_map(|i| [i, i]) {
            let expected = ranges.iter().rposition(|r| r.contains(&offset));
            assert_eq!(
                cursor.find(offset, ranges.len(), |i| ranges[i].clone()),
                expected
            );
        }
    }
}

use super::*;

#[test]
fn monotone_and_overlapping_cluster_queries_match_binary_search() {
    for starts in [&[][..], &[0, 1, 4, 5, 7, 12]] {
        let mut cursor = 0;
        for at in [0, 1, 2, 3, 4, 7, 5, 6, 8, 12, 12, u32::MAX, 0] {
            let previous = cursor;
            assert_eq!(
                partition(starts, &mut cursor, |v| v < at),
                starts.partition_point(|&v| v < at)
            );
            assert_eq!(
                partition(starts, &mut cursor, |v| v <= at),
                starts.partition_point(|&v| v <= at)
            );
            assert!(cursor >= previous);
        }
    }
}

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

#[test]
fn internal_gaps_keep_all_owners_on_their_logical_line() {
    let gaps = [0, 2, 2, 2, 4, 7, 7].map(|assigned| super::super::autospace::Gap {
        assigned,
        owner: 0,
        amount: LayoutUnit::ZERO,
    });
    for start in 0..=9 {
        for end in start..=9 {
            let expected = gaps
                .iter()
                .filter(|g| (start..end).contains(&(g.assigned as usize)));
            let actual = internal_gaps(&gaps, start, end);
            assert!(
                actual
                    .iter()
                    .zip(expected.clone())
                    .all(|(a, b)| std::ptr::eq(a, b))
            );
            assert_eq!(actual.len(), expected.count());
        }
    }
}

#[test]
fn line_clusters_match_unit_filter_across_marker_gaps() {
    for mask in 0..256 {
        let clusters: Vec<u32> = (0..8).filter(|i| mask & (1 << i) != 0).collect();
        for start in 0..=8 {
            for end in start..=8 {
                let expected = (start..end).filter(|i| mask & (1 << i) != 0);
                let actual = line_clusters(&clusters, 8, start, end);
                assert!(actual.iter().map(|&i| i as usize).eq(expected));
            }
        }
    }
}

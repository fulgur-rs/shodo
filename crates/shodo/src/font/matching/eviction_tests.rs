use super::*;
use crate::font::eviction::MIN_EVICTION_HEAP;

std::thread_local! {
    static STAMP_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn record_stamp_read() {
    STAMP_READS.with(|n| n.set(n.get() + 1));
}

#[test]
fn refreshing_and_evicting_every_slot_keeps_lru_order_without_rescanning() {
    for cap in [1, MIN_EVICTION_HEAP - 1, MIN_EVICTION_HEAP, 256, 1024] {
        let mut cache = MatchCache::default();
        let query = FontQuery::default();
        let generations = (0, None);
        let insert = |cache: &mut MatchCache, key: usize| {
            let hashes = KeyHashes {
                query: 0,
                entry: key as u64,
            };
            cache.insert(cap, generations, query.clone(), "a", hashes, None);
        };
        STAMP_READS.with(|c| c.set(0));
        for key in 0..=cap {
            insert(&mut cache, key);
        }
        assert!(!cache.index.contains_key(&0));
        // Reverse the recency of every slot through both shared hits and
        // replacements of existing entries (as in racing cache misses).
        for key in (1..=cap).rev() {
            if key % 2 == 0 {
                insert(&mut cache, key);
            } else {
                assert!(
                    cache
                        .get(generations, key as u64, &query, query.script, "a")
                        .is_some()
                );
            }
        }
        for key in (1..=cap).rev() {
            insert(&mut cache, cap + key);
            assert!(!cache.index.contains_key(&(key as u64)));
        }
        let reads = STAMP_READS.with(|c| c.get());
        eprintln!("{cap} slots: {reads} recency reads");
        if cap < MIN_EVICTION_HEAP {
            assert!(cache.eviction.is_empty());
        } else {
            assert!(reads <= 4 * cap);
            assert_eq!(cache.eviction.len(), cap);
        }
        assert_eq!(cache.len(), cap);
    }
}

#[test]
fn concurrent_thrash_keeps_font_choices_after_catalog_changes() {
    use crate::font::{FontCollection, FontOptions};
    use crate::limits::Limits;
    use crate::style::{FontFamily, FontStyle, GenericFamily};
    let chars = ['a', '日', '水', '中', '文', '未'];
    let clusters = ["a", "日", "水", "中", "文", "未", "🦀"];
    for cap in [0, 1, 8, 255, 256, 257] {
        let fonts = FontCollection::with_options(
            &Limits::unlimited(),
            FontOptions {
                system_fonts: false,
                match_cache_entries: cap,
                ..Default::default()
            },
        );
        let first = fonts
            .register(super::super::browser_tests::test_font("First", &chars, 600))
            .unwrap();
        let second = fonts
            .register(super::super::browser_tests::test_font(
                "Second", &chars, 600,
            ))
            .unwrap();
        let queries: Vec<_> = (0..512)
            .map(|i| FontQuery {
                families: vec![FontFamily::Generic(GenericFamily::Serif)],
                weight: 100. + (i % 128) as f32 * 6.,
                language: Some(format!("ja-{}", i / 128)),
                style: if i % 3 == 0 {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            })
            .collect();
        for (family, want) in [("First", first.index()), ("Second", second.index())] {
            fonts.set_generic_families(GenericFamily::Serif, vec![family.into()]);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        for _ in 0..2 {
                            for (i, q) in queries.iter().enumerate() {
                                let c = clusters[i % clusters.len()];
                                let found = fonts.match_cluster(q, c);
                                if c == "🦀" {
                                    assert!(found.is_none());
                                } else {
                                    assert_eq!(
                                        found.unwrap().id.index(),
                                        want,
                                        "cap={cap} family={family}"
                                    );
                                }
                            }
                        }
                    });
                }
            });
            assert!(fonts.caches().matches.len() <= cap);
        }
    }
}

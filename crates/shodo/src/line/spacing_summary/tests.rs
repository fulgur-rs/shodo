use super::*;
use unicode_bidi::{BidiInfo, Level};

fn edge(tracking: i32, unit: u32) -> Edge {
    Edge {
        tracking,
        unit,
        ..Default::default()
    }
}

#[test]
fn neutral_compact_leaves_skip_level_stack_work() {
    let limits = crate::limits::Limits::default();
    let style = crate::style::ParagraphStyle::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    builder.push_text(
        crate::node::TextSource::Generated {
            node: crate::node::NodeId(1),
        },
        "abcd",
    );
    let paragraph = builder
        .build(&mut crate::LayoutContext::new(), &fonts)
        .unwrap();
    assert!(!paragraph.data.needs_spacing);
    let mut cursor = Cursor::default();
    for index in 0..paragraph.data.units.len() {
        super::super::spacing::push(&paragraph.data, &mut cursor, index);
    }
    assert_eq!(cursor.outer.capacity(), 0);
    assert_eq!(cursor.current.summary.cost, 0);
    assert_eq!(cursor.current.summary.first.unwrap().unit, 0);
    assert_eq!(cursor.current.summary.last.unwrap().unit, 3);
    assert_eq!(
        cursor.visits.get(),
        0,
        "neutral leaves must avoid generic pushes"
    );
}

#[test]
fn compact_leaf_push_matches_generic_with_spacing_and_special_boundaries() {
    use crate::geometry::WritingMode;
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{InlineStyle, ParagraphStyle};
    let limits = crate::limits::Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    for case in 0..7 {
        let mut style = ParagraphStyle::default();
        match case {
            1 => style.root.letter_spacing = 1.25,
            2 => style.root.word_spacing = -2.0,
            3 => {
                style.first_line = Some(InlineStyle {
                    letter_spacing: 2.5,
                    ..style.root.clone()
                })
            }
            4 => style.writing_mode = WritingMode::VerticalRl,
            _ => {}
        }
        let mut builder = crate::ParagraphBuilder::new(&style, &limits);
        let middle = if case == 6 {
            "水（e）אfgعرب"
        } else {
            "efאghعرب"
        };
        for (part, text) in ["ab \u{200b}cd", middle, "\t\nhi\u{ad}j"]
            .into_iter()
            .enumerate()
        {
            let mut edges = InlineEdges::default();
            if case == 5 {
                edges.border.inline_start = 1.0;
                edges.padding.inline_end = 2.0;
            }
            builder
                .open_inline(NodeId(part as u64 * 2 + 1), &style.root, edges)
                .push_text(
                    TextSource::Generated {
                        node: NodeId(part as u64 * 2 + 2),
                    },
                    text,
                )
                .close_inline();
        }
        let paragraph = builder
            .build(&mut crate::LayoutContext::new(), &fonts)
            .unwrap();
        // Ideograph and explicit-spacing cases keep general composition;
        // neutral cases still need exact flags after barriers and U+200B.
        let datasets = std::iter::once(paragraph.data.as_ref())
            .chain(paragraph.data.first_line.as_ref().map(|f| f.data.as_ref()));
        for data in datasets {
            let mut actual = Cursor::default();
            let mut reference = Cursor::default();
            for index in 0..data.units.len() {
                super::super::spacing::push(data, &mut actual, index);
                let unit = &data.units[index];
                let level = if matches!(unit.kind, crate::analysis::units::UnitKind::Tab)
                    && data.combine_at_text(unit.text.start).is_none()
                {
                    data.base_level
                } else {
                    unit.level
                };
                reference.push(level, data.spacing_summaries.get(index), Some(data));
                assert_eq!(
                    actual.summary(Some(data)),
                    reference.summary(Some(data)),
                    "case {case}, unit {index}"
                );
            }
        }
    }
}

#[test]
fn neutral_leaf_append_preserves_flags_for_both_directions_and_cached_reads() {
    for level in 0..=4 {
        for flags in 0..64 {
            for kind in [Kind::Text, Kind::Cursive, Kind::Atomic, Kind::Barrier] {
                let mut actual = Cursor::default();
                let mut reference = Cursor::default();
                let empty = Summary {
                    before: flags & 1 != 0,
                    after: flags & 2 != 0,
                    hang_before: flags & 4 != 0,
                    hang_after: flags & 8 != 0,
                    autospace_before: flags & 16 != 0,
                    autospace_after: flags & 32 != 0,
                    ..Default::default()
                };
                for summary in [Summary::leaf(edge(0, 0), None), empty] {
                    actual.push(level, summary, None);
                    reference.push(level, summary, None);
                }
                let previous = actual.summary(None);
                let untouched = actual.clone();
                let edge = Edge { kind, ..edge(0, 1) };
                assert!(actual.push_neutral_leaf(level, edge));
                reference.push(level, Summary::leaf(edge, None), None);
                assert_eq!(
                    actual.summary(None),
                    reference.summary(None),
                    "level {level}, flags {flags}, kind {kind:?}"
                );
                assert_eq!(untouched.summary(None), previous);
            }
        }
    }
}

#[test]
fn neutral_leaf_append_rejects_a_nonzero_prior_cost_without_mutation() {
    for cost in [i64::MIN, -1, 1, i64::MAX] {
        let mut cursor = Cursor::default();
        cursor.push(
            0,
            Summary {
                cost,
                ..Summary::leaf(edge(0, 0), None)
            },
            None,
        );
        let before = cursor.summary(None);
        assert!(!cursor.push_neutral_leaf(0, edge(0, 1)));
        assert_eq!(cursor.summary(None), before);
    }
}

#[test]
fn neutral_leaf_append_falls_back_for_level_changes_and_prior_tracking() {
    for previous_level in 0..=4 {
        for next_level in 0..=4 {
            for tracking in [-65, 0, 65] {
                let mut cursor = Cursor::default();
                cursor.push(previous_level, Summary::leaf(edge(tracking, 0), None), None);
                let before = cursor.summary(None);
                let accepted = cursor.push_neutral_leaf(next_level, edge(0, 1));
                assert_eq!(accepted, previous_level == next_level && tracking == 0);
                if !accepted {
                    assert_eq!(
                        cursor.summary(None),
                        before,
                        "fallback must leave cached state untouched"
                    );
                }
            }
        }
    }
}

/// The original definition: fold every frame, innermost first, starting
/// from an empty carry.
fn reference_summary(cursor: &Cursor) -> Summary {
    let mut carry = Summary::default();
    for frame in std::iter::once(&cursor.current).chain(cursor.outer.iter().rev()) {
        let mut frame = *frame;
        Cursor::append(&mut frame, carry, None);
        carry = frame.summary;
    }
    carry
}

#[test]
fn transparent_level_changes_do_not_refold_the_entire_stack() {
    let mut cursor = Cursor::default();
    cursor.push(0, Summary::leaf(edge(64, 0), None), None);
    for level in (1..=126).chain((0..=126).rev()) {
        let summary = if level == 126 {
            Summary::leaf(edge(32, 1), None)
        } else {
            Summary::default()
        };
        cursor.push(level, summary, None);
        assert_eq!(cursor.summary(None), reference_summary(&cursor));
    }
    let visits = cursor.visits.get();
    eprintln!("transparent level changes: {visits} frame visits");
    assert!(visits < 1024);
}

#[test]
fn unchanged_deep_cursor_summary_does_not_repeat_frame_work() {
    let mut cursor = Cursor::default();
    for level in 0..=126 {
        cursor.push(level, Summary::leaf(edge(64, u32::from(level)), None), None);
    }
    assert_eq!(cursor.summary(None).cost, 8064);
    cursor.visits.set(0);
    for _ in 0..256 {
        assert_eq!(cursor.summary(None).cost, 8064);
    }
    assert_eq!(
        cursor.visits.get(),
        0,
        "unchanged reads must not refold frames"
    );

    for (level, want) in [
        (126, 8128),
        (80, 8192),
        (1, 8256),
        (0, 8320),
        (123, 8384),
        (0, 8448),
    ] {
        cursor.push(level, Summary::leaf(edge(64, 127), None), None);
        assert_eq!(cursor.summary(None).cost, want);
        cursor.visits.set(0);
        for _ in 0..16 {
            assert_eq!(cursor.summary(None).cost, want);
        }
        assert_eq!(cursor.visits.get(), 0, "reads after level {level} push");
    }
}

fn summary_state(value: Summary) -> (Option<u32>, Option<u32>, i64, [bool; 4]) {
    (
        value.first.map(|e| e.unit),
        value.last.map(|e| e.unit),
        value.cost,
        [
            value.before,
            value.after,
            value.hang_before,
            value.hang_after,
        ],
    )
}

#[test]
fn summary_cache_retains_empty_and_barrier_flags() {
    let mut cursor = Cursor::default();
    for _ in 0..2 {
        assert_eq!(
            summary_state(cursor.summary(None)),
            (None, None, 0, [false; 4])
        );
    }
    cursor.push(0, Summary::barrier(), None);
    for _ in 0..2 {
        assert_eq!(
            summary_state(cursor.summary(None)),
            (None, None, 0, [true; 4])
        );
    }
    cursor.push(0, Summary::leaf(edge(64, 2), None), None);
    for _ in 0..2 {
        assert_eq!(
            summary_state(cursor.summary(None)),
            (Some(2), Some(2), 0, [true, false, true, false])
        );
    }
    cursor.push(0, Summary::barrier(), None);
    for _ in 0..2 {
        assert_eq!(
            summary_state(cursor.summary(None)),
            (Some(2), Some(2), 0, [true; 4])
        );
    }
}

fn summary_context(ic: f32) -> crate::Paragraph {
    let limits = crate::limits::Limits::default();
    let style = crate::style::ParagraphStyle::default();
    let mut builder = crate::ParagraphBuilder::new(&style, &limits);
    builder.push_text(
        crate::node::TextSource::Generated {
            node: crate::node::NodeId(1),
        },
        "水a",
    );
    let mut paragraph = builder
        .build(
            &mut crate::LayoutContext::new(),
            &crate::font::FontCollection::new(&limits),
        )
        .unwrap();
    // Controlled geometry input, set before the Cursor borrows this context.
    std::sync::Arc::get_mut(&mut paragraph.data)
        .unwrap()
        .style_metrics[0]
        .ic = ic;
    paragraph
}

#[test]
fn summary_cache_distinguishes_paragraph_contexts() {
    let a = summary_context(32.0);
    let b = summary_context(64.0);
    let mut cursor = Cursor::default();
    cursor.push(
        0,
        Summary::leaf(
            Edge {
                class: super::super::autospace::Class::Ideograph,
                ..edge(0, 0)
            },
            None,
        ),
        None,
    );
    cursor.push(
        1,
        Summary::leaf(
            Edge {
                class: super::super::autospace::Class::Letter,
                ..edge(0, 1)
            },
            None,
        ),
        None,
    );
    // The root's autospace is ic/8, with 64 layout units per pixel.
    for (data, want) in [
        (None, 0),
        (Some(a.data.as_ref()), 256),
        (Some(b.data.as_ref()), 512),
        (None, 0),
        (Some(a.data.as_ref()), 256),
    ] {
        assert_eq!(cursor.summary(data).cost, want);
        assert_eq!(cursor.summary(data).cost, want);
    }
    // Closing a frame with a transparent marker still commits its
    // autospace gap in the new context. The old cached cost must expire.
    cursor.push(0, Summary::default(), Some(&b.data));
    assert_eq!(cursor.summary(Some(&a.data)).cost, 512);
}

#[test]
fn cloned_cursor_cache_is_independent() {
    let mut original = Cursor::default();
    for level in 0..=126 {
        original.push(level, Summary::leaf(edge(64, u32::from(level)), None), None);
    }
    assert_eq!(original.summary(None).cost, 8064);
    original.visits.set(0);
    let mut clone = original.clone();
    clone.push(0, Summary::leaf(edge(128, 127), None), None);
    assert_eq!(clone.summary(None).cost, 8160);
    assert_eq!(original.summary(None).cost, 8064);
    assert_eq!(
        original.visits.get(),
        0,
        "clone append must not invalidate original"
    );
}

#[test]
fn summary_matches_the_full_fold_for_every_embedding_shape() {
    // Deterministic pseudo-random level sequences, including empty
    // summaries and barriers, at several depths.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..500 {
        let mut cursor = Cursor::default();
        for unit in 0..(next() % 12) as u32 {
            let level = (next() % 5) as u8;
            let summary = match next() % 4 {
                0 => Summary::default(),
                1 => Summary::barrier(),
                _ => Summary::leaf(edge((next() % 9) as i32 - 4, unit), None),
            };
            cursor.push(level, summary, None);
            let (got, want) = (cursor.summary(None), reference_summary(&cursor));
            assert_eq!(format!("{got:?}"), format!("{want:?}"));
        }
    }
}

#[test]
fn indexed_visual_neighbors_match_clipped_uax9_event_order() {
    for encoded in 0..256 {
        let levels: Vec<_> = (0..4)
            .map(|i| Level::new(((encoded >> (i * 2)) & 3) as u8).unwrap())
            .collect();
        for mask in 0..16 {
            let events: Vec<_> = (0..4).map(|i| mask & (1 << i) != 0).collect();
            let index =
                VisualNeighbors::new(levels.iter().zip(&events).map(|(l, e)| (l.number(), *e)));
            for start in 0..4 {
                for end in start + 1..=4 {
                    let physical: Vec<_> = BidiInfo::reorder_visual(&levels[start..end])
                        .into_iter()
                        .map(|i| i + start)
                        .collect();
                    for rtl in [false, true] {
                        let mut order = physical.clone();
                        if rtl {
                            order.reverse();
                        }
                        let eligible: Vec<_> =
                            order.iter().copied().filter(|i| events[*i]).collect();
                        assert_eq!(
                            index.edges(start..end, rtl),
                            (eligible.first().copied(), eligible.last().copied()),
                            "edge levels{levels:?}/events{events:?}/range{start}..{end}/rtl{rtl}"
                        );
                        for at in start..end {
                            let position = order.iter().position(|i| *i == at).unwrap();
                            let before = order[..position]
                                .iter()
                                .rev()
                                .find(|i| events[**i])
                                .copied();
                            let after = order[position + 1..].iter().find(|i| events[**i]).copied();
                            assert_eq!(
                                index.around(&(start..end), &(at..at + 1), rtl),
                                (before, after),
                                "levels{levels:?}/events{events:?}/range{start}..{end}/target{at}/rtl{rtl}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn rendered_edges_match_uax9_after_removing_non_rendered_source_units() {
    for encoded in 0..256 {
        let levels: Vec<_> = (0..4)
            .map(|i| Level::new(((encoded >> (i * 2)) & 3) as u8).unwrap())
            .collect();
        for mask in 0..16 {
            let kept: Vec<_> = (0..4).filter(|i| mask & (1 << i) != 0).collect();
            let index =
                VisualNeighbors::rendered(kept.iter().map(|i| (*i, levels[*i].number(), true)));
            for start in 0..4 {
                for end in start + 1..=4 {
                    let selected: Vec<_> = kept
                        .iter()
                        .copied()
                        .filter(|i| start <= *i && *i < end)
                        .collect();
                    let selected_levels: Vec<_> = selected.iter().map(|i| levels[*i]).collect();
                    let mut order: Vec<_> = BidiInfo::reorder_visual(&selected_levels)
                        .into_iter()
                        .map(|i| selected[i])
                        .collect();
                    for rtl in [false, true] {
                        if rtl {
                            order.reverse();
                        }
                        assert_eq!(
                            index.edges(start..end, rtl),
                            (order.first().copied(), order.last().copied()),
                            "levels{levels:?}/kept{kept:?}/range{start}..{end}/rtl{rtl}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn indexed_ranges_match_online_bidi_spacing_for_every_small_interval() {
    for profile in 0..4096usize {
        let values: Vec<_> = (0..6)
            .map(|i| {
                (
                    ((profile >> (2 * i)) & 3) as u8,
                    Summary::leaf(
                        Edge {
                            tracking: (i as i32 - 2) * 64,
                            kind: [Kind::Text, Kind::Cursive, Kind::Atomic, Kind::Barrier]
                                [(i + profile) % 4],
                            ..Default::default()
                        },
                        None,
                    ),
                )
            })
            .collect();
        let index = RangeIndex::new(values.iter().copied(), None);
        for start in 0..6 {
            for end in start + 1..=6 {
                let mut cursor = Cursor::default();
                for (level, value) in &values[start..end] {
                    cursor.push(*level, *value, None);
                }
                let actual = index.query(start..end, None);
                let expected = cursor.summary(None);
                assert_eq!(actual.cost, expected.cost, "{profile}: {start}..{end}");
                assert_eq!(
                    actual.first.map(|e| e.tracking),
                    expected.first.map(|e| e.tracking)
                );
                assert_eq!(
                    actual.last.map(|e| e.tracking),
                    expected.last.map(|e| e.tracking)
                );
            }
        }
    }
}

#[test]
fn indexed_prefix_queries_do_not_rescan_all_preceding_characters() {
    for count in [512, 1024, 4096] {
        let index = RangeIndex::new(
            (0..count).map(|i| {
                (
                    ((i * 37) % 127) as u8,
                    Summary::leaf(
                        Edge {
                            tracking: 64,
                            kind: Kind::Text,
                            ..Default::default()
                        },
                        None,
                    ),
                )
            }),
            None,
        );
        let mut cursor = Cursor::default();
        for end in 1..=count {
            cursor.push(
                (((end - 1) * 37) % 127) as u8,
                Summary::leaf(
                    Edge {
                        tracking: 64,
                        kind: Kind::Text,
                        ..Default::default()
                    },
                    None,
                ),
                None,
            );
            assert_eq!(index.query(0..end, None).cost, cursor.summary(None).cost);
        }
        assert!(
            index.visits.load(std::sync::atomic::Ordering::Relaxed) < count * 127,
            "{} visits for{count}",
            index.visits.load(std::sync::atomic::Ordering::Relaxed)
        );
        assert!(index.nodes.len() < count * 2);
    }
}

#[test]
fn bidi_spacing_candidates_match_independent_reorder() {
    // Exhaustive small prefixes compare against full UAX #9 reordering,
    // with unequal styles and atomic/cursive/transparent boundaries.
    for profile in 0..4096usize {
        let levels: Vec<_> = (0..6)
            .map(|i| Level::new(((profile >> (2 * i)) & 3) as u8).unwrap())
            .collect();
        let kinds = [
            Kind::Text,
            Kind::Cursive,
            Kind::Cursive,
            Kind::Atomic,
            Kind::Atomic,
            Kind::Barrier,
        ];
        let edges: Vec<_> = (0..6)
            .map(|i| Edge {
                tracking: ((i as i32) - 2) * 64,
                kind: kinds[(i + profile) % 6],
                ..Default::default()
            })
            .collect();
        let mut cursor = Cursor::default();
        for end in 1..=6 {
            cursor.push(
                levels[end - 1].number(),
                Summary::leaf(edges[end - 1], None),
                None,
            );
            let order = BidiInfo::reorder_visual(&levels[..end]);
            let expected: i64 = order
                .windows(2)
                .map(|p| {
                    let a = edges[p[0]];
                    let b = edges[p[1]];
                    if a.kind == Kind::Barrier
                        || b.kind == Kind::Barrier
                        || a.kind == b.kind && matches!(a.kind, Kind::Atomic | Kind::Cursive)
                    {
                        0
                    } else {
                        (i64::from(a.tracking) + i64::from(b.tracking)) / 2
                    }
                })
                .sum();
            assert_eq!(
                cursor.summary(None).cost,
                expected,
                "profile {profile}, prefix {end}"
            );
        }
    }
}

#[test]
fn long_alternating_prefixes_keep_bounded_work_and_memory() {
    let mut cursor = Cursor::default();
    for level in 0..=126 {
        cursor.push(
            level,
            Summary::leaf(
                Edge {
                    tracking: 64,
                    kind: Kind::Text,
                    ..Default::default()
                },
                None,
            ),
            None,
        );
    }
    assert_eq!(cursor.outer.len() + 1, 127);
    assert_eq!(cursor.summary(None).cost, 126 * 64);
    let mut cursor = Cursor::default();
    for i in 0..100_000 {
        let level = ((i * 37) % 127) as u8;
        cursor.push(
            level,
            Summary::leaf(
                Edge {
                    tracking: 64,
                    kind: Kind::Text,
                    ..Default::default()
                },
                None,
            ),
            None,
        );
        assert_eq!(cursor.summary(None).cost, i * 64);
        assert!(cursor.outer.len() < 127);
    }
    assert!(cursor.visits.get() < 100_000 * 130);
}

#[test]
fn single_leaf_query_only_visits_its_path() {
    let index = RangeIndex::new((0..64).map(|i| (1, Summary::leaf(edge(2, i), None))), None);
    for i in [0, 21, 42, 63] {
        assert_eq!(
            index.query(i..i + 1, None),
            Summary::leaf(edge(2, i as u32), None)
        );
        assert_eq!(index.take_visits(), 7);
    }
}

#[test]
fn clipped_sparse_queries_preserve_reversed_edges_and_replacements() {
    let first = Summary {
        before: true,
        ..Summary::leaf(edge(2, 1), None)
    };
    let last = Summary::leaf(edge(6, 8), None);
    let replacement = Summary {
        autospace_after: true,
        ..Summary::leaf(edge(4, 4), None)
    };
    let index = RangeIndex::with_units(
        [(1, 1, first), (4, 1, Summary::barrier()), (8, 1, last)].into_iter(),
        None,
    );
    for start in 0..=10 {
        for end in start..=10 {
            let range = start..end;
            for replace in [None, Some((4, replacement))] {
                let middle = replace.map_or(Summary::barrier(), |(_, value)| value);
                let expected = [(8, last), (4, middle), (1, first)]
                    .into_iter()
                    .filter(|(i, _)| range.contains(i))
                    .fold(Summary::default(), |acc, (_, value)| {
                        acc.join(value.reverse(), None)
                    });
                assert_eq!(index.query_replace(range.clone(), replace, None), expected);
            }
        }
    }
}

#[test]
fn nested_empty_edges_do_not_rewalk_the_embedding_chain() {
    let center = Summary::leaf(edge(4, 9), None);
    for depth in [8, 32, 96] {
        let len = 2 * depth + 1;
        let index = RangeIndex::new(
            (0..len).map(|i| {
                let level = i.min(len - i - 1) as u8;
                (
                    level,
                    if i == depth {
                        center
                    } else {
                        Summary::default()
                    },
                )
            }),
            None,
        );
        for start in 0..=depth {
            assert_eq!(index.query(start..len - start, None), center);
            assert_eq!(index.query(0..start, None), Summary::default());
            assert_eq!(index.query(len - start..len, None), Summary::default());
        }
        let visits = index.take_visits();
        assert!(
            visits <= 3 * (depth + 1),
            "{visits} visits at depth {depth}"
        );
    }
}

#[test]
fn clipped_empty_edges_preserve_flags_and_replaced_markers() {
    let empty = Summary::default();
    let tracked = Summary::leaf(edge(4, 2), None);
    let flags = Summary {
        autospace_before: true,
        ..empty
    };
    for center in [empty, Summary::barrier(), flags, tracked] {
        let values = [(0, empty), (1, empty), (3, center), (2, empty), (0, empty)];
        let index = RangeIndex::new(values.iter().copied(), None);
        for start in 0..=values.len() {
            for end in start..=values.len() {
                for replace in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
                    let mut cursor = Cursor::default();
                    for (i, &(level, value)) in values[start..end].iter().enumerate() {
                        let leaf = if replace == Some(start + i) {
                            tracked
                        } else {
                            value
                        };
                        cursor.push(level, leaf, None);
                    }
                    let actual =
                        index.query_replace(start..end, replace.map(|i| (i, tracked)), None);
                    assert_eq!(actual, cursor.summary(None), "{start}..{end} {replace:?}");
                }
            }
        }
    }
}

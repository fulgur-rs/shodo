use super::*;

fn unit(kind: MappingKind, dom: Range<u32>, text: Range<u32>) -> MappingUnit {
    MappingUnit {
        kind,
        node: NodeId(1),
        dom,
        text,
    }
}

#[test]
fn unit_admission_reserves_indexes_and_rejects_before_mutating_arrays() {
    let mut ledger = crate::limits::ledger::LimitsLedger::new(&Limits {
        max_mapping_bytes: Some(UNIT_BYTES),
        ..Default::default()
    });
    let mut budget = MappingCost::default();
    let mut mapping = OffsetMapping::default();
    mapping
        .try_push_unit(unit(MappingKind::Expanded, 0..2, 0..2), |bytes| {
            budget.charge_with(bytes, |bytes| ledger.charge(LimitKind::MappingBytes, bytes))
        })
        .unwrap();
    assert_eq!(budget.used, UNIT_BYTES);
    mapping.dom_to_text(NodeId(1), 1);
    let capacity = mapping.units.capacity();
    let index = mapping.index.get().unwrap() as *const MappingIndex;
    let error = mapping
        .try_push_unit(unit(MappingKind::Expanded, 2..4, 2..4), |bytes| {
            budget.charge_with(bytes, |bytes| ledger.charge(LimitKind::MappingBytes, bytes))
        })
        .unwrap_err();
    assert_eq!(error.kind, LimitKind::MappingBytes);
    assert_eq!(error.limit, UNIT_BYTES);
    assert_eq!(error.actual, 2 * UNIT_BYTES);
    assert_eq!(budget.used, UNIT_BYTES);
    assert_eq!(mapping.units.len(), 1);
    assert_eq!(mapping.units.capacity(), capacity);
    assert_eq!(mapping.index.get().unwrap() as *const MappingIndex, index);
    let copy = mapping.clone();
    assert!(copy.index.get().is_none());
    assert_eq!(
        copy.dom_to_text(NodeId(1), 1),
        mapping.dom_to_text(NodeId(1), 1)
    );
    assert_eq!(
        copy.text_to_dom(1, Affinity::Downstream),
        mapping.text_to_dom(1, Affinity::Downstream)
    );
    for data in [&mapping, &copy] {
        let index = data.index.get().unwrap();
        let range_payload = |ranges: &RangeIndex| {
            ranges.ranges.len() as u64 * std::mem::size_of::<IndexedRange>() as u64
                + ranges.ends.len() as u64 * std::mem::size_of::<(u32, usize)>() as u64
        };
        let payload = std::mem::size_of::<MappingUnit>() as u64
            + range_payload(&index.text)
            + range_payload(&index.generated)
            + index.dom.values().map(range_payload).sum::<u64>()
            + index.dom.len() as u64 * std::mem::size_of::<(NodeId, RangeIndex)>() as u64;
        assert!(
            payload <= UNIT_BYTES,
            "reserved {UNIT_BYTES}, retained {payload}"
        );
    }
}

#[test]
fn coalesced_units_and_generated_ranges_do_not_pay_for_nonexistent_records() {
    let mut ledger = crate::limits::ledger::LimitsLedger::new(&Limits {
        max_mapping_bytes: Some(UNIT_BYTES + GENERATED_BYTES),
        ..Default::default()
    });
    let mut budget = MappingCost::default();
    let mut mapping = OffsetMapping::default();
    for i in 0..32 {
        mapping
            .try_push_unit(unit(MappingKind::Identity, i..i + 1, i..i + 1), |bytes| {
                budget.charge_with(bytes, |bytes| ledger.charge(LimitKind::MappingBytes, bytes))
            })
            .unwrap();
    }
    for i in 32..64 {
        mapping
            .try_push_generated(i..i + 1, NodeId(2), |bytes| {
                budget.charge_with(bytes, |bytes| ledger.charge(LimitKind::MappingBytes, bytes))
            })
            .unwrap();
    }
    assert_eq!(budget.used, UNIT_BYTES + GENERATED_BYTES);
    assert_eq!(mapping.units.len(), 1);
    assert_eq!(mapping.generated.len(), 1);
    let capacity = mapping.generated.capacity();
    let error = mapping
        .try_push_generated(64..65, NodeId(3), |bytes| {
            budget.charge_with(bytes, |bytes| ledger.charge(LimitKind::MappingBytes, bytes))
        })
        .unwrap_err();
    assert_eq!(error.kind, LimitKind::MappingBytes);
    assert_eq!(mapping.generated.len(), 1);
    assert_eq!(mapping.generated.capacity(), capacity);
}

#[test]
fn affinity_selects_dom_or_generated_on_both_boundaries() {
    let mut m = OffsetMapping::default();
    m.push_unit(unit(MappingKind::Identity, 0..1, 0..1));
    m.push_generated(1..3, NodeId(9));
    m.push_unit(unit(MappingKind::Identity, 1..2, 3..4));
    assert_eq!(
        m.text_to_dom(1, Affinity::Upstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 1
        })
    );
    assert_eq!(
        m.text_to_dom(1, Affinity::Downstream),
        Some(TextOrigin::Generated { node: NodeId(9) })
    );
    assert_eq!(
        m.text_to_dom(3, Affinity::Upstream),
        Some(TextOrigin::Generated { node: NodeId(9) })
    );
    assert_eq!(
        m.text_to_dom(3, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 1
        })
    );
    assert_eq!(
        m.text_to_dom(2, Affinity::Upstream),
        Some(TextOrigin::Generated { node: NodeId(9) })
    );
}

#[test]
fn identity_units_merge_and_map_both_ways() {
    let mut m = OffsetMapping::default();
    m.push_unit(unit(MappingKind::Identity, 0..2, 0..2));
    m.push_unit(unit(MappingKind::Identity, 2..4, 2..4));
    assert_eq!(m.units().len(), 1);
    assert_eq!(m.dom_to_text(NodeId(1), 3), Some((3, Affinity::Downstream)));
    assert_eq!(
        m.text_to_dom(3, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 3
        })
    );
}

#[test]
fn collapsed_offsets_map_to_the_end_of_the_gap() {
    let mut m = OffsetMapping::default();
    m.push_unit(unit(MappingKind::Identity, 0..2, 0..2)); // "a "
    m.push_unit(unit(MappingKind::Collapsed, 2..4, 2..2)); // "  " removed
    m.push_unit(unit(MappingKind::Identity, 4..5, 2..3)); // "b"
    assert_eq!(m.dom_to_text(NodeId(1), 3), Some((2, Affinity::Downstream)));
    assert_eq!(
        m.text_to_dom(2, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 4
        })
    );
    assert_eq!(
        m.text_to_dom(2, Affinity::Upstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 2
        })
    );
}

#[test]
fn expanded_interiors_round_to_the_start() {
    let mut m = OffsetMapping::default();
    // "ß" (2 bytes) became "SS" (2 bytes) in one unit, then "x".
    m.push_unit(unit(MappingKind::Expanded, 0..2, 0..2));
    m.push_unit(unit(MappingKind::Identity, 2..3, 2..3));
    assert_eq!(m.dom_to_text(NodeId(1), 1), Some((0, Affinity::Downstream)));
    assert_eq!(
        m.text_to_dom(1, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 0
        })
    );
    assert_eq!(m.dom_to_text(NodeId(1), 3), Some((3, Affinity::Upstream)));
}

#[test]
fn generated_text_has_no_dom_offset() {
    let mut m = OffsetMapping::default();
    m.push_generated(0..3, NodeId(9));
    assert_eq!(
        m.text_to_dom(1, Affinity::Downstream),
        Some(TextOrigin::Generated { node: NodeId(9) })
    );
    assert_eq!(m.dom_to_text(NodeId(9), 0), None);
}
std::thread_local! {
    static QUERY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
pub(super) fn visit() {
    QUERY_VISITS.with(|n| n.set(n.get() + 1));
}
pub(crate) fn reset_visits() {
    QUERY_VISITS.with(|n| n.set(0));
}
pub(crate) fn visits() -> usize {
    QUERY_VISITS.with(std::cell::Cell::get)
}

#[test]
fn position_queries_do_not_scan_unrelated_mapping_records() {
    let mut m = OffsetMapping::default();
    for i in 0..4096 {
        m.push_unit(MappingUnit {
            kind: MappingKind::Identity,
            node: NodeId(u64::from(i)),
            dom: 0..2,
            text: 4 * i..4 * i + 2,
        });
        m.push_generated(4 * i + 2..4 * i + 4, NodeId(10000 + u64::from(i)));
    }
    // Build any lazy index once; measure work in repeated public queries.
    m.dom_to_text(NodeId(4095), 1);
    m.text_to_dom(16381, Affinity::Downstream);
    reset_visits();
    assert_eq!(
        m.dom_to_text(NodeId(4095), 1),
        Some((16381, Affinity::Downstream))
    );
    assert!(visits() < 128, "DOM query examined {} records", visits());
    reset_visits();
    assert_eq!(
        m.text_to_dom(16381, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(4095),
            offset: 1
        })
    );
    assert!(visits() < 128, "text query examined {} records", visits());
    reset_visits();
    assert_eq!(
        m.text_to_dom(16383, Affinity::Upstream),
        Some(TextOrigin::Generated {
            node: NodeId(14095)
        })
    );
    assert!(
        visits() < 128,
        "generated query examined {} records",
        visits()
    );
}

#[test]
fn same_node_dom_queries_prune_many_nonmerged_ranges() {
    let mut m = OffsetMapping::default();
    for i in 0..4096 {
        m.push_unit(MappingUnit {
            kind: MappingKind::Expanded,
            node: NodeId(7),
            dom: 4 * i..4 * i + 2,
            text: 3 * i..3 * i + 1,
        });
    }
    assert_eq!(m.units().len(), 4096);
    // Exclude lazy index construction from the repeated-query work count.
    m.dom_to_text(NodeId(7), 0);
    for (offset, expected) in [
        (16381, Some((12285, Affinity::Downstream))),
        (16382, Some((12286, Affinity::Upstream))),
        (16383, None),
    ] {
        reset_visits();
        assert_eq!(m.dom_to_text(NodeId(7), offset), expected);
        let work = visits();
        assert!(
            work < 128,
            "same-node offset {offset} examined {work} records"
        );
    }
}

#[test]
fn same_node_dom_queries_prune_short_ranges_under_an_early_long_overlap() {
    let mut m = OffsetMapping::default();
    m.push_unit(MappingUnit {
        kind: MappingKind::Expanded,
        node: NodeId(7),
        dom: 0..16384,
        text: 0..1,
    });
    for i in 1..4096 {
        m.push_unit(MappingUnit {
            kind: MappingKind::Expanded,
            node: NodeId(7),
            dom: 4 * i..4 * i + 2,
            text: 3 * i..3 * i + 1,
        });
    }
    assert_eq!(m.units().len(), 4096);
    m.dom_to_text(NodeId(7), 0);
    // A late short range's start, end and gap are all inside the first
    // record. Its original ordinal wins even over a later end boundary.
    // The gap also catches backwards prefix-max scans poisoned by the
    // long interval: no short range contains it, but the first one does.
    for (offset, expected) in [
        (16380, Some((0, Affinity::Downstream))),
        (16382, Some((0, Affinity::Downstream))),
        (16383, Some((0, Affinity::Downstream))),
        (16384, Some((1, Affinity::Upstream))),
        (16385, None),
    ] {
        reset_visits();
        assert_eq!(m.dom_to_text(NodeId(7), offset), expected);
        let work = visits();
        assert!(
            work < 128,
            "long-overlap offset {offset} examined {work} records"
        );
    }
    // With no containing interior, the last original end wins, including
    // an empty source range whose processed-text end is different.
    m.push_unit(MappingUnit {
        kind: MappingKind::Expanded,
        node: NodeId(7),
        dom: 16384..16384,
        text: 20000..20001,
    });
    assert_eq!(m.units().len(), 4097);
    m.dom_to_text(NodeId(7), 0);
    reset_visits();
    assert_eq!(
        m.dom_to_text(NodeId(7), 16384),
        Some((20001, Affinity::Upstream))
    );
    let work = visits();
    assert!(work < 128, "last-end tie examined {work} records");
}

#[test]
fn repeated_nonmonotonic_sources_keep_first_interior_and_last_end() {
    let mut m = OffsetMapping::default();
    for (node, dom, text) in [
        (1, 10..12, 0..2),
        (2, 0..2, 2..4),
        (1, 0..2, 4..6),
        (1, 10..12, 6..8),
    ] {
        m.push_unit(MappingUnit {
            kind: MappingKind::Identity,
            node: NodeId(node),
            dom,
            text,
        });
    }
    assert_eq!(
        m.dom_to_text(NodeId(1), 11),
        Some((1, Affinity::Downstream))
    );
    assert_eq!(m.dom_to_text(NodeId(1), 12), Some((8, Affinity::Upstream)));
    assert_eq!(m.dom_to_text(NodeId(1), 1), Some((5, Affinity::Downstream)));
    assert_eq!(m.dom_to_text(NodeId(2), 1), Some((3, Affinity::Downstream)));
    assert_eq!(
        m.text_to_dom(6, Affinity::Upstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 2
        })
    );
    assert_eq!(
        m.text_to_dom(6, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 10
        })
    );
}

#[test]
fn initialized_queries_follow_merges_and_overlapping_transform_spans() {
    let mut m = OffsetMapping::default();
    m.push_unit(unit(MappingKind::Identity, 0..1, 0..1));
    assert_eq!(m.dom_to_text(NodeId(1), 1), Some((1, Affinity::Upstream)));
    m.push_unit(unit(MappingKind::Identity, 1..2, 1..2));
    assert_eq!(m.dom_to_text(NodeId(1), 2), Some((2, Affinity::Upstream)));
    m.push_unit(MappingUnit {
        kind: MappingKind::Identity,
        node: NodeId(2),
        dom: 0..1,
        text: 2..3,
    });
    assert_eq!(
        m.text_to_dom(2, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(2),
            offset: 0
        })
    );
    let before = m.clone();
    m.remap_text(
        &[TransformSpan {
            old: 0..3,
            new: 0..6,
            kind: MappingKind::Expanded,
        }],
        |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(m.dom_to_text(NodeId(2), 0), Some((0, Affinity::Downstream)));
    assert_eq!(
        m.text_to_dom(1, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 0
        })
    );
    assert_eq!(
        m.text_to_dom(6, Affinity::Upstream),
        Some(TextOrigin::Dom {
            node: NodeId(2),
            offset: 1
        })
    );
    let unqueried = m.clone();
    m.text_to_dom(5, Affinity::Upstream);
    assert_eq!(m, unqueried, "index state is not mapping identity");
    assert_eq!(
        before.dom_to_text(NodeId(2), 0),
        Some((2, Affinity::Downstream))
    );
}

#[test]
fn saturated_dom_and_empty_generated_boundaries_keep_affinity() {
    let mut m = OffsetMapping::default();
    m.push_unit(unit(MappingKind::Identity, u32::MAX - 2..u32::MAX, 0..5));
    m.push_unit(MappingUnit {
        kind: MappingKind::Identity,
        node: NodeId(2),
        dom: u32::MAX..u32::MAX,
        text: 5..9,
    });
    m.push_generated(5..5, NodeId(9));
    assert_eq!(
        m.dom_to_text(NodeId(1), u32::MAX - 1),
        Some((1, Affinity::Downstream))
    );
    assert_eq!(
        m.dom_to_text(NodeId(1), u32::MAX),
        Some((5, Affinity::Upstream))
    );
    assert_eq!(
        m.dom_to_text(NodeId(2), u32::MAX),
        Some((9, Affinity::Upstream))
    );
    assert_eq!(
        m.text_to_dom(4, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: u32::MAX
        })
    );
    assert_eq!(
        m.text_to_dom(5, Affinity::Upstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: u32::MAX
        })
    );
    assert_eq!(
        m.text_to_dom(5, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(2),
            offset: u32::MAX
        })
    );
}
// Independent linear reference implementation for compatibility checks.
fn linear_dom(m: &OffsetMapping, node: NodeId, offset: u32) -> Option<(u32, Affinity)> {
    let mut at_end = None;
    for u in m.units.iter().filter(|u| u.node == node) {
        if u.dom.start <= offset && offset < u.dom.end {
            // Saturate: `dom` came from a caller-supplied offset and may
            // already be clamped near `u32::MAX` (see `push_unit`).
            let text = match u.kind {
                MappingKind::Identity => u.text.start.saturating_add(offset - u.dom.start),
                MappingKind::Collapsed => u.text.end,
                MappingKind::Expanded => u.text.start,
            };
            return Some((text, Affinity::Downstream));
        }
        if offset == u.dom.end {
            at_end = Some((u.text.end, Affinity::Upstream));
        }
    }
    at_end
}

/// Caller offset of a processed-text offset.
fn linear_text(m: &OffsetMapping, offset: u32, affinity: Affinity) -> Option<TextOrigin> {
    let mut downstream = None;
    let mut upstream = None;
    for (r, node) in &m.generated {
        if r.start < offset && offset < r.end {
            return Some(TextOrigin::Generated { node: *node });
        }
        if r.start == offset && !r.is_empty() {
            downstream = Some(TextOrigin::Generated { node: *node });
        }
        if r.end == offset && !r.is_empty() {
            upstream = Some(TextOrigin::Generated { node: *node });
        }
    }
    for u in m.units.iter().filter(|u| u.kind != MappingKind::Collapsed) {
        if downstream.is_none() && u.text.start <= offset && offset < u.text.end {
            // Saturate for the same reason as in `dom_to_text`: `u.dom.start`
            // may already be clamped near `u32::MAX`.
            let dom = match u.kind {
                MappingKind::Identity => u.dom.start.saturating_add(offset - u.text.start),
                _ => u.dom.start,
            };
            downstream = Some(TextOrigin::Dom {
                node: u.node,
                offset: dom,
            });
        }
        if u.text.end == offset {
            upstream = Some(TextOrigin::Dom {
                node: u.node,
                offset: u.dom.end,
            });
        }
    }
    match affinity {
        Affinity::Upstream => upstream.or(downstream),
        Affinity::Downstream => downstream.or(upstream),
    }
}
#[test]
fn indexes_match_prechange_linear_semantics_for_overlaps_and_gaps() {
    let mut state = 0x51e9_u64;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as u32
    };
    for _ in 0..256 {
        let mut m = OffsetMapping::default();
        for _ in 0..16 {
            let node = NodeId(u64::from(next() % 4));
            let start = next() % 20;
            let text_start = next() % 20;
            let kind = match next() % 3 {
                0 => MappingKind::Identity,
                1 => MappingKind::Collapsed,
                _ => MappingKind::Expanded,
            };
            m.push_unit(MappingUnit {
                kind,
                node,
                dom: start..start + next() % 5,
                text: text_start
                    ..text_start
                        + if kind == MappingKind::Collapsed {
                            0
                        } else {
                            next() % 5
                        },
            });
            let generated = next() % 20;
            m.push_generated(
                generated..generated + next() % 5,
                NodeId(100 + u64::from(next() % 4)),
            );
        }
        for offset in (0..25).chain([u32::MAX]) {
            for node in [NodeId(0), NodeId(1), NodeId(2), NodeId(3), NodeId(99)] {
                assert_eq!(
                    m.dom_to_text(node, offset),
                    linear_dom(&m, node, offset),
                    "{node:?}/{offset}: {m:?}"
                );
            }
            for affinity in [Affinity::Upstream, Affinity::Downstream] {
                assert_eq!(
                    m.text_to_dom(offset, affinity),
                    linear_text(&m, offset, affinity),
                    "{offset}/{affinity:?}: {m:?}"
                );
            }
        }
    }
}

#[test]
fn generated_overlap_and_query_independent_equality_are_preserved() {
    let mut m = OffsetMapping::default();
    m.push_unit(unit(MappingKind::Identity, 0..1, 0..1));
    m.push_generated(1..3, NodeId(9));
    m.push_generated(1..4, NodeId(8));
    m.push_generated(1..1, NodeId(7));
    m.push_unit(unit(MappingKind::Identity, 1..2, 4..5));
    let clone = m.clone();
    assert_eq!(
        m.text_to_dom(1, Affinity::Upstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 1
        })
    );
    assert_eq!(
        m.text_to_dom(1, Affinity::Downstream),
        Some(TextOrigin::Generated { node: NodeId(8) })
    );
    assert_eq!(
        m.text_to_dom(2, Affinity::Upstream),
        Some(TextOrigin::Generated { node: NodeId(9) })
    );
    assert_eq!(
        m.text_to_dom(4, Affinity::Upstream),
        Some(TextOrigin::Generated { node: NodeId(8) })
    );
    assert_eq!(
        m.text_to_dom(4, Affinity::Downstream),
        Some(TextOrigin::Dom {
            node: NodeId(1),
            offset: 1
        })
    );
    assert_eq!(m, clone, "first query cannot change mapping equality");
    assert_eq!(m.text_to_dom(6, Affinity::Downstream), None);
    m.push_generated(5..7, NodeId(10));
    assert_eq!(
        m.text_to_dom(6, Affinity::Upstream),
        Some(TextOrigin::Generated { node: NodeId(10) })
    );
    m.push_generated(7..9, NodeId(10));
    assert_eq!(
        m.text_to_dom(8, Affinity::Downstream),
        Some(TextOrigin::Generated { node: NodeId(10) })
    );
}

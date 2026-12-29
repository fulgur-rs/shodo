use super::*;
use crate::limits::{LimitExceeded, LimitKind, Limits};

fn cap(n: u64) -> Limits {
    Limits {
        max_shaped_glyphs: Some(n),
        ..Limits::unlimited()
    }
}

#[test]
fn shaped_glyph_trials_check_local_and_ancestor_caps_before_charging() {
    for (outer_cap, inner_cap) in [(8, 1), (1, 8)] {
        let mut ledger = LimitsLedger::new(&cap(16));
        let outer = ledger.add_scope(&cap(outer_cap), Some(0));
        let inner = ledger.add_scope(&cap(inner_cap), Some(outer));
        ledger.frames[0].current = inner;
        ledger.record_item().unwrap();
        ledger.begin_shaping_trials();
        let checkpoint = ledger.checkpoint();
        ledger.shaped_glyphs(0, 1, Some(1)).unwrap();
        assert_eq!(
            ledger.shaped_glyphs(0, 1, Some(2)),
            Err(LimitExceeded {
                kind: LimitKind::ShapedGlyphs,
                limit: 1,
                actual: 2,
            })
        );
        for owner in [0, outer, inner] {
            assert_eq!(ledger.used(owner, LimitKind::ShapedGlyphs), 1);
        }
        ledger.rollback(checkpoint);
        for owner in [0, outer, inner] {
            assert_eq!(ledger.used(owner, LimitKind::ShapedGlyphs), 0);
        }
        // A discarded, admitted trial leaves room for an exact-cap candidate.
        let checkpoint = ledger.checkpoint();
        ledger.shaped_glyphs(0, 1, Some(1)).unwrap();
        let selected = ledger.rollback(checkpoint);
        ledger.commit(selected).unwrap();
        assert_eq!(ledger.used(inner, LimitKind::ShapedGlyphs), 1);
    }
}

#[test]
fn shaped_glyph_trials_include_consumption_committed_after_begin_shaping() {
    let mut ledger = LimitsLedger::new(&cap(2));
    ledger.begin_shaping_trials();
    ledger.shaped_glyphs(0, 1, None).unwrap();
    let checkpoint = ledger.checkpoint();
    assert_eq!(
        ledger.shaped_glyphs(0, 2, Some(2)),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 2,
            actual: 3,
        })
    );
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 1);
    ledger.rollback(checkpoint);
    ledger.shaped_glyphs(0, 1, None).unwrap();
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 2);
}

#[test]
fn shaped_glyph_trials_accumulate_sibling_charges_at_the_current_ancestor() {
    let mut ledger = LimitsLedger::new(&cap(16));
    let outer = ledger.add_scope(&cap(3), Some(0));
    let left = ledger.add_scope(&cap(2), Some(outer));
    let right = ledger.add_scope(&cap(2), Some(outer));
    for owner in [left, right] {
        ledger.frames[0].current = owner;
        ledger.record_item().unwrap();
    }
    ledger.begin_shaping_trials();
    ledger
        .charge_scope(outer, LimitKind::ShapedGlyphs, 1)
        .unwrap();
    let checkpoint = ledger.checkpoint();
    ledger.shaped_glyphs(0, 1, Some(1)).unwrap();
    assert_eq!(
        ledger.shaped_glyphs(1, 2, Some(3)),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 3,
            actual: 4,
        })
    );
    assert_eq!(ledger.used(right, LimitKind::ShapedGlyphs), 0);
    ledger.rollback(checkpoint);
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 1);
    assert_eq!(ledger.used(outer, LimitKind::ShapedGlyphs), 1);
    assert_eq!(ledger.used(left, LimitKind::ShapedGlyphs), 0);
    ledger.shaped_glyphs(1, 2, None).unwrap();
}

#[test]
fn siblings_charge_their_shared_root_without_sharing_local_room() {
    let mut ledger = LimitsLedger::new(&cap(5));
    let left = ledger.add_scope(&cap(3), Some(0));
    let right = ledger.add_scope(&cap(3), Some(0));
    ledger
        .charge_scope(left, LimitKind::ShapedGlyphs, 3)
        .unwrap();
    ledger
        .charge_scope(right, LimitKind::ShapedGlyphs, 2)
        .unwrap();
    assert_eq!(
        ledger.charge_scope(right, LimitKind::ShapedGlyphs, 1),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 5,
            actual: 6
        })
    );
    assert_eq!(
        ledger.charge_scope(left, LimitKind::ShapedGlyphs, 1),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 3,
            actual: 4
        })
    );
}

#[test]
fn equal_remaining_room_reports_the_nearest_original_owner_cap() {
    let mut ledger = LimitsLedger::new(&cap(10));
    ledger.charge_scope(0, LimitKind::ShapedGlyphs, 5).unwrap();
    let child = ledger.add_scope(&cap(5), Some(0));
    assert_eq!(
        ledger.charge_scope(child, LimitKind::ShapedGlyphs, 6),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 5,
            actual: 6
        })
    );
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 5);
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 0);
}

#[test]
fn trial_rollback_preserves_prefix_and_commit_preserves_producer_failure() {
    let mut ledger = LimitsLedger::new(&cap(10));
    let child = ledger.add_scope(&cap(5), Some(0));
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 2)
        .unwrap();
    let checkpoint = ledger.checkpoint();
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 1)
        .unwrap();
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 2)
        .unwrap();
    let trial = ledger.rollback(checkpoint);
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 2);
    ledger.commit(trial).unwrap();
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 5);
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 5);
}

fn reservations(owner: ScopeId, amounts: &[u64]) -> Reservations {
    Reservations(
        amounts
            .iter()
            .map(|&amount| Charge {
                owner,
                kind: LimitKind::ShapedGlyphs,
                amount,
                shape_items: false,
                reach: Reach::Chain,
            })
            .collect(),
    )
}

#[test]
fn trial_commit_reports_the_original_failing_producer_without_shaping() {
    let mut ledger = LimitsLedger::new(&cap(10));
    let child = ledger.add_scope(&cap(5), Some(0));
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 2)
        .unwrap();
    let checkpoint = ledger.checkpoint();
    ledger.apply_unchecked(Charge {
        owner: child,
        kind: LimitKind::ShapedGlyphs,
        amount: 1,
        shape_items: false,
        reach: Reach::Chain,
    });
    ledger.apply_unchecked(Charge {
        owner: child,
        kind: LimitKind::ShapedGlyphs,
        amount: 3,
        shape_items: false,
        reach: Reach::Chain,
    });
    let trial = ledger.rollback(checkpoint);
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 2);
    assert_eq!(
        ledger.commit(trial),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 5,
            actual: 6
        })
    );
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 3);
}

#[test]
fn trial_preflight_keeps_spent_clean_after_failed_sibling_reservations() {
    let mut ledger = LimitsLedger::new(&cap(5));
    let left = ledger.add_scope(&cap(3), Some(0));
    let right = ledger.add_scope(&cap(3), Some(0));
    ledger
        .charge_scope(right, LimitKind::ShapedGlyphs, 1)
        .unwrap();
    let mut mixed = reservations(left, &[3]);
    mixed.0.extend(reservations(right, &[2]).0);
    assert!(!ledger.can_commit(&mixed));
    for _ in 0..2 {
        let mut fits = reservations(left, &[2]);
        fits.0.extend(reservations(right, &[2]).0);
        assert!(ledger.can_commit(&fits));
    }
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 1);
    assert_eq!(ledger.used(left, LimitKind::ShapedGlyphs), 0);
    assert_eq!(ledger.used(right, LimitKind::ShapedGlyphs), 1);
    assert!(ledger.journal.is_empty());
    assert!(ledger.checkpoints.is_empty());
}

#[test]
fn saturated_trial_sums_match_individual_producer_charges() {
    for limit in [None, Some(u64::MAX - 1)] {
        let limits = Limits {
            max_shaped_glyphs: limit,
            ..Limits::unlimited()
        };
        let mut ledger = LimitsLedger::new(&limits);
        let child = ledger.add_scope(&limits, Some(0));
        ledger
            .charge_scope(child, LimitKind::ShapedGlyphs, u64::MAX - 2)
            .unwrap();
        assert!(ledger.can_commit(&reservations(child, &[1])));
        assert_eq!(
            ledger.can_commit(&reservations(child, &[1, 1])),
            limit.is_none()
        );
        assert_eq!(
            ledger.can_commit(&reservations(child, &[u64::MAX, 2])),
            limit.is_none()
        );
        assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), u64::MAX - 2);
        let result = ledger.commit(reservations(child, &[u64::MAX, 2]));
        assert_eq!(result.is_ok(), limit.is_none());
        if limit.is_none() {
            assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), u64::MAX);
        }
    }
}

#[test]
fn reservation_preflight_matches_sequential_replay_for_nested_siblings() {
    let limits = [None, Some(0), Some(1), Some(2), Some(3), Some(5)];
    let amounts = [0, 1, 2, 3];
    for root in limits {
        for left in limits {
            for right in limits {
                let limits = |max_shaped_glyphs| Limits {
                    max_shaped_glyphs,
                    ..Limits::unlimited()
                };
                let mut ledger = LimitsLedger::new(&limits(root));
                let left_id = ledger.add_scope(&limits(left), Some(0));
                let right_id = ledger.add_scope(&limits(right), Some(0));
                let owners = [left_id, right_id, 0];
                for len in 1..=3usize {
                    let total = (3 * amounts.len()).pow(len as u32);
                    for code in 0..total {
                        let mut code = code;
                        let charges: Vec<_> = (0..len)
                            .map(|_| {
                                let digit = code % (3 * amounts.len());
                                code /= 3 * amounts.len();
                                (owners[digit % 3], amounts[digit / 3])
                            })
                            .collect();
                        let candidate = Reservations(
                            charges
                                .iter()
                                .map(|&(owner, amount)| Charge {
                                    owner,
                                    kind: LimitKind::ShapedGlyphs,
                                    amount,
                                    shape_items: false,
                                    reach: Reach::Chain,
                                })
                                .collect(),
                        );
                        let checkpoint = ledger.checkpoint();
                        let replay = charges.iter().all(|&(owner, amount)| {
                            ledger
                                .charge_scope(owner, LimitKind::ShapedGlyphs, amount)
                                .is_ok()
                        });
                        ledger.rollback(checkpoint);
                        assert_eq!(
                            ledger.can_commit(&candidate),
                            replay,
                            "{root:?} {left:?} {right:?} {charges:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn source_cut_allowances_are_not_replayed_into_first_line() {
    let mut ledger = LimitsLedger::new(&Limits::unlimited());
    let capture = ledger.capture();
    ledger.charge(LimitKind::AnalysisBytes, 4).unwrap();
    ledger.record_replay(false);
    ledger.charge(LimitKind::AnalysisBytes, 9).unwrap();
    ledger.record_replay(true);
    ledger.charge(LimitKind::AnalysisBytes, 7).unwrap();
    let replay = ledger.captured(capture);
    ledger.commit(replay).unwrap();
    assert_eq!(ledger.used(0, LimitKind::AnalysisBytes), 31);
}

#[test]
fn shaping_runs_and_input_items_keep_independent_counters_under_one_cap() {
    let mut ledger = LimitsLedger::new(&Limits {
        max_items: Some(2),
        ..Limits::unlimited()
    });
    ledger.record_item().unwrap();
    ledger.record_item().unwrap();
    ledger.shape_item(0).unwrap();
    ledger.shape_item(1).unwrap();
    assert_eq!(
        ledger.record_item(),
        Err(LimitExceeded {
            kind: LimitKind::Items,
            limit: 2,
            actual: 3
        })
    );
    assert_eq!(
        ledger.shape_item(0),
        Err(LimitExceeded {
            kind: LimitKind::Items,
            limit: 2,
            actual: 3
        })
    );
}

#[test]
fn public_analysis_remains_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<crate::ParagraphAnalysis>();
}

#[test]
fn trial_journal_snapshots_each_touched_scope_once() {
    let mut ledger = LimitsLedger::new(&Limits::unlimited());
    let mut owner = 0;
    for _ in 0..16 {
        owner = ledger.add_scope(&Limits::unlimited(), Some(owner));
    }
    let checkpoint = ledger.checkpoint();
    for _ in 0..128 {
        ledger.apply_unchecked(Charge {
            owner,
            kind: LimitKind::ShapedGlyphs,
            amount: 1,
            shape_items: false,
            reach: Reach::Chain,
        });
    }
    assert_eq!(ledger.journal.len(), 128, "one producer record per window");
    let snapshots = ledger.snapshots.len();
    assert_eq!(
        snapshots, 17,
        "one undo snapshot per touched scope, independent of window count"
    );
    ledger.rollback(checkpoint);
    assert_eq!(ledger.used(owner, LimitKind::ShapedGlyphs), 0);
}

#[test]
fn nested_trial_rollback_restores_outer_snapshots_and_accepted_prefix() {
    let mut ledger = LimitsLedger::new(&cap(100));
    let child = ledger.add_scope(&cap(100), Some(0));
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 3)
        .unwrap();
    let outer = ledger.checkpoint();
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 5)
        .unwrap();
    let inner = ledger.checkpoint();
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 7)
        .unwrap();
    assert_eq!(ledger.snapshots.len(), 4);
    let selected = ledger.rollback(inner);
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 8);
    ledger.commit(selected).unwrap();
    assert_eq!(
        ledger.snapshots.len(),
        2,
        "inner commit reuses the existing outer snapshots"
    );
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 11)
        .unwrap();
    let selected = ledger.rollback(outer);
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 3);
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 3);
    assert!(ledger.scopes.iter().all(|scope| scope.snapshot.is_none()));
    ledger.commit(selected).unwrap();
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 26);
}

#[test]
fn nested_trial_commit_preserves_inner_producer_boundaries_in_outer_journal() {
    let mut ledger = LimitsLedger::new(&cap(100));
    let outer = ledger.checkpoint();
    let inner = ledger.checkpoint();
    ledger.charge(LimitKind::ShapedGlyphs, 3).unwrap();
    ledger.charge(LimitKind::ShapedGlyphs, 5).unwrap();
    let inner = ledger.rollback(inner);
    ledger.commit(inner).unwrap();
    let outer = ledger.rollback(outer);
    ledger.charge(LimitKind::ShapedGlyphs, 98).unwrap();
    assert_eq!(
        ledger.commit(outer),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 100,
            actual: 101
        })
    );
}

#[test]
fn nested_base_work_counts_item_and_source_bytes_at_each_depth() {
    let limits = Limits {
        max_ruby_cut_work: Some(8),
        ..Limits::unlimited()
    };
    let mut ledger = LimitsLedger::new(&limits);
    ledger.frames[0].stack.extend([0, 0]);
    ledger.admit_base_work(3).unwrap();
    assert_eq!(
        ledger.admit_base_work(0),
        Err(LimitExceeded {
            kind: LimitKind::RubyCutWork,
            limit: 8,
            actual: 10,
        })
    );
}

#[test]
fn root_charges_match_a_trial_through_rejection_and_saturation() {
    let limits = Limits {
        max_items: Some(2),
        max_mapping_bytes: Some(7),
        ..Limits::unlimited()
    };
    let mut root = LimitsLedger::new(&limits);
    let mut trial = LimitsLedger::new(&limits);
    let checkpoint = trial.checkpoint();
    for (kind, amount, shape_items) in [
        (LimitKind::Items, 2, false),
        (LimitKind::Items, 1, true),
        (LimitKind::Items, 2, true),
        (LimitKind::MappingBytes, 8, false),
        (LimitKind::MappingBytes, 7, false),
        (LimitKind::TextBytes, u64::MAX, false),
        (LimitKind::TextBytes, 1, false),
    ] {
        let charge = Charge {
            owner: 0,
            kind,
            amount,
            shape_items,
            reach: Reach::Chain,
        };
        assert_eq!(root.apply(charge), trial.apply(charge));
        assert_eq!(root.used(0, kind), trial.used(0, kind));
        assert_eq!(
            root.scopes[0].spent.shape_items(),
            trial.scopes[0].spent.shape_items()
        );
    }
    assert_eq!(root.scopes[0].spent.shape_items(), 1);
    assert_eq!(root.used(0, LimitKind::MappingBytes), 7);
    assert_eq!(root.used(0, LimitKind::TextBytes), u64::MAX);
    trial.rollback(checkpoint);
    assert_eq!(trial.used(0, LimitKind::MappingBytes), 0);
}

#[test]
fn plain_ledger_allocates_only_the_root_scope_and_frame() {
    let ledger = LimitsLedger::new(&Limits::default());
    assert_eq!(ledger.scopes.capacity(), 1);
    assert_eq!(ledger.frames.capacity(), 1);
}

#[test]
fn first_line_reuses_the_root_scope_and_reserved_frame_capacity() {
    let mut ledger = LimitsLedger::with_bases(&Limits::default(), &[], true);
    assert_eq!(ledger.frames.capacity(), 2);
    ledger.alternate_frame();
    assert_eq!(ledger.frames.capacity(), 2);
    assert_eq!(ledger.scopes.len(), 1);
}

fn deferred(limits: &Limits) -> LimitsLedger {
    let mut ledger = LimitsLedger::new(limits);
    ledger.room = Some(Cost::caps(limits));
    ledger
}

#[test]
fn deferred_costs_preserve_each_original_cap_and_counter() {
    let limits = Limits {
        max_text_bytes: Some(11),
        max_items: Some(12),
        max_styles: Some(13),
        max_style_bytes: Some(14),
        max_mapping_bytes: Some(15),
        max_analysis_bytes: Some(16),
        max_decoration_work: Some(17),
        max_shaped_glyphs: Some(18),
        max_ruby_cut_work: Some(19),
        ..Limits::unlimited()
    };
    for (kind, limit) in [
        (LimitKind::TextBytes, 11),
        (LimitKind::Items, 12),
        (LimitKind::Styles, 13),
        (LimitKind::StyleBytes, 14),
        (LimitKind::MappingBytes, 15),
        (LimitKind::AnalysisBytes, 16),
        (LimitKind::DecorationWork, 17),
        (LimitKind::ShapedGlyphs, 18),
        (LimitKind::RubyCutWork, 19),
    ] {
        let mut ledger = deferred(&limits);
        let child = ledger.add_scope(&limits, Some(0));
        ledger.charge_scope(child, kind, limit).unwrap();
        if kind == LimitKind::Items {
            ledger.shape_item(0).unwrap();
        }
        assert!(ledger.room.is_some());
        let error = Err(LimitExceeded {
            kind,
            limit,
            actual: limit + 1,
        });
        assert_eq!(ledger.check_scope(child, kind, 1), error);
        assert_eq!(ledger.charge_scope(child, kind, 1), error);
        for owner in [0, child] {
            assert_eq!(ledger.used(owner, kind), limit);
        }
    }
}

#[test]
fn mixed_deferred_scopes_match_eager_charges_and_errors() {
    let caps = [
        None,
        Some(0),
        Some(3),
        Some(5),
        Some(u64::MAX - 1),
        Some(u64::MAX),
    ];
    let limits = |max_analysis_bytes| Limits {
        max_analysis_bytes,
        ..Limits::unlimited()
    };
    let kind = LimitKind::AnalysisBytes;
    for root in caps {
        for base in caps {
            for sibling in caps {
                let run = |mut ledger: LimitsLedger| {
                    let outer = ledger.add_scope(&limits(base), Some(0));
                    let inner = ledger.add_scope(&limits(None), Some(outer));
                    let other = ledger.add_scope(&limits(sibling), Some(0));
                    let mut outcomes = vec![
                        ledger.charge_scope(inner, kind, 1),
                        ledger.local(inner, kind, 1),
                        ledger.apply(Charge {
                            kind,
                            amount: 1,
                            owner: inner,
                            shape_items: false,
                            reach: Reach::Direct,
                        }),
                        ledger.charge_scope(other, kind, 2),
                    ];
                    ledger.paragraph(&limits(None), &[], inner);
                    let paragraph = ledger.frames[ledger.frame()].paragraph;
                    let child = ledger.add_scope(&limits(None), Some(paragraph));
                    let leaf = ledger.add_scope(&limits(None), Some(child));
                    outcomes.push(ledger.local(leaf, kind, 7));
                    outcomes.push(ledger.check_scope(leaf, kind, 3));
                    outcomes.push(ledger.charge_scope(leaf, kind, 3));
                    outcomes.push(ledger.charge_scope(inner, kind, u64::MAX));
                    outcomes.push(ledger.charge_scope(leaf, kind, 0));
                    ledger.flush();
                    let spent: Vec<_> = ledger.scopes.iter().map(|s| s.spent).collect();
                    (outcomes, spent)
                };
                assert_eq!(
                    run(deferred(&limits(root))),
                    run(LimitsLedger::new(&limits(root))),
                    "root {root:?}, base {base:?}, sibling {sibling:?}"
                );
            }
        }
    }
}

#[test]
fn glyph_windows_and_trials_see_deferred_prefixes() {
    let mut ledger = deferred(&cap(10));
    let child = ledger.add_scope(&cap(10), Some(0));
    ledger.frames[0].current = child;
    ledger.record_item().unwrap();
    ledger.shaped_glyphs(0, 4, None).unwrap();
    ledger.charge(LimitKind::ShapedGlyphs, 2).unwrap();
    assert_eq!(ledger.remaining_glyphs(0), (4, 6));
    assert!(ledger.room.is_some());
    ledger.begin_shaping_trials();
    let checkpoint = ledger.checkpoint();
    assert_eq!(
        ledger.shaped_glyphs(0, 1, Some(5)),
        Err(LimitExceeded {
            kind: LimitKind::ShapedGlyphs,
            limit: 10,
            actual: 11
        })
    );
    ledger.shaped_glyphs(0, 3, Some(3)).unwrap();
    ledger.rollback(checkpoint);
    assert_eq!(ledger.remaining_glyphs(0), (4, 6));
    assert_eq!(ledger.used(child, LimitKind::ShapedGlyphs), 4);

    let mut ledger = deferred(&cap(10));
    let child = ledger.add_scope(&cap(10), Some(0));
    ledger
        .charge_scope(child, LimitKind::ShapedGlyphs, 4)
        .unwrap();
    ledger.paragraph(&cap(5), &[], child);
    assert_eq!(ledger.remaining_glyphs(0), (5, 0));
    ledger.shaped_glyphs(0, 3, None).unwrap();
    assert_eq!(ledger.remaining_glyphs(0), (2, 3));
    assert_eq!(ledger.used(0, LimitKind::ShapedGlyphs), 7);
}

#[test]
fn deferred_prefix_is_outside_capture_and_rollback() {
    let mut ledger = deferred(&Limits::default());
    let outer = ledger.add_scope(&Limits::default(), Some(0));
    ledger.paragraph(&Limits::default(), &[], outer);
    let kind = LimitKind::AnalysisBytes;
    ledger.charge(kind, 3).unwrap();
    let capture = ledger.capture();
    ledger.charge(kind, 4).unwrap();
    ledger.record_replay(false);
    ledger.charge(kind, 5).unwrap();
    ledger.record_replay(true);
    let replay = ledger.captured(capture);
    ledger.commit(replay).unwrap();
    for owner in [0, outer, ledger.frames[ledger.frame()].paragraph] {
        assert_eq!(ledger.used(owner, kind), 3 + 4 + 5 + 4);
    }

    let mut ledger = deferred(&Limits::default());
    let child = ledger.add_scope(&Limits::default(), Some(0));
    ledger.charge_scope(child, kind, 7).unwrap();
    let checkpoint = ledger.checkpoint();
    ledger.charge_scope(child, kind, 8).unwrap();
    ledger.rollback(checkpoint);
    for owner in [0, child] {
        assert_eq!(ledger.used(owner, kind), 7);
    }
}

fn base_marker(ruby: u32, boundary: Boundary) -> RawItem {
    RawItem::RubyBoundary {
        ruby,
        boundary,
        node: None,
        style: 0,
    }
}

fn enter_base(ledger: &mut LimitsLedger, text: u64, run: u64, pos: u32) -> ScopeId {
    let limits = Limits {
        max_text_bytes: Some(text),
        max_shaping_run_bytes: Some(run),
        ..Limits::unlimited()
    };
    let paragraph = ledger.frames[ledger.frame].paragraph;
    let child = ledger.add_scope(&limits, Some(paragraph));
    let bases = &mut ledger.frames[ledger.frame].bases;
    let ruby = bases.len() as u32;
    bases.push(vec![Some(child)]);
    ledger.after_raw(&base_marker(ruby, Boundary::BaseOpen(0)), pos);
    child
}

fn nested_ledger() -> (LimitsLedger, ScopeId) {
    let mut ledger = LimitsLedger::new(&Limits::unlimited());
    let mut owner = 0;
    for i in 0..64 {
        owner = enter_base(&mut ledger, u64::MAX, if i == 19 { 17 } else { 32 }, 0);
    }
    ledger.record_item().unwrap();
    (ledger, owner)
}

#[test]
fn nested_text_acceptance_is_independent_of_depth() {
    let (ledger, _) = nested_ledger();
    take_scope_visits();
    for i in 1..=1024 {
        ledger.check_transient_text(i * 3).unwrap();
    }
    let visits = take_scope_visits();
    assert!(visits <= 1024, "{visits} scope visits for 1024 scalars");
}

#[test]
fn nested_run_windows_reuse_the_tightest_local_limit() {
    let (ledger, _) = nested_ledger();
    take_scope_visits();
    for _ in 0..1024 {
        assert_eq!(ledger.shaping_run_bytes(0, 128), 17);
    }
    let visits = take_scope_visits();
    assert!(visits <= 1024, "{visits} scope visits for 1024 windows");
    assert_eq!(ledger.shaping_run_bytes(0, 9), 9);
}

#[test]
fn nested_index_owner_does_not_restart_the_other_chain() {
    let (ledger, owner) = nested_ledger();
    let mut ancestor = owner;
    for _ in 0..32 {
        ancestor = ledger.scopes[ancestor].parent.unwrap();
    }
    take_scope_visits();
    assert_eq!(ledger.common_owner(owner, ancestor), ancestor);
    let visits = take_scope_visits();
    assert!(visits <= 64, "{visits} scope visits to climb 32 levels");
}

#[test]
fn one_scalar_crossing_several_text_caps_reports_the_nearest_failure() {
    for paragraph in [5, 6, 8, 9, u64::MAX] {
        for outer in [3, 4, 6, 8, u64::MAX] {
            for inner in [0, 1, 2, 3, 4, u64::MAX] {
                for bytes in 1u32..=4 {
                    let mut ledger = LimitsLedger::new(&Limits {
                        max_text_bytes: Some(paragraph),
                        ..Limits::unlimited()
                    });
                    ledger.check_transient_text(2).unwrap();
                    enter_base(&mut ledger, outer, 10, 2);
                    ledger.check_transient_text(5).unwrap();
                    enter_base(&mut ledger, inner, 10, 5);
                    let end = 5 + bytes;
                    let expected = [(inner, 5), (outer, 2), (paragraph, 0)]
                        .into_iter()
                        .try_for_each(|(cap, start)| {
                            Limits::check(Some(cap), LimitKind::TextBytes, u64::from(end - start))
                        });
                    assert_eq!(ledger.check_transient_text(end), expected);
                }
            }
        }
    }
}

#[test]
fn local_windows_follow_raw_ownership_and_reset_at_annotation_paragraphs() {
    let mut ledger = LimitsLedger::new(&Limits {
        max_shaping_run_bytes: Some(16),
        ..Limits::unlimited()
    });
    // Bind the later ID first. Ancestry follows the import, not ID order.
    let left = ledger.add_scope(&Limits::unlimited(), Some(0));
    let outer = ledger.add_scope(
        &Limits {
            max_text_bytes: Some(12),
            max_shaping_run_bytes: Some(8),
            ..Limits::unlimited()
        },
        Some(0),
    );
    ledger.frames[0].bases = vec![vec![Some(left)], vec![Some(outer)]];
    ledger.check_transient_text(2).unwrap();
    ledger.after_raw(&base_marker(1, Boundary::BaseOpen(0)), 2);
    ledger.after_raw(&base_marker(0, Boundary::BaseOpen(0)), 2);
    ledger.check_transient_text(7).unwrap();
    ledger.record_item().unwrap();
    assert_eq!(ledger.shaping_run_bytes(0, 99), 8);
    ledger.before_raw(&base_marker(0, Boundary::BaseClose(0)));
    let right = enter_base(&mut ledger, 4, 3, 7);
    ledger.record_item().unwrap();
    assert_eq!(ledger.shaping_run_bytes(1, 99), 3);
    assert_eq!(ledger.common_owner(left, right), outer);
    assert_eq!(ledger.common_owner(right, left), outer);
    ledger.check_transient_text(11).unwrap();
    assert_eq!(
        ledger.check_transient_text(12),
        Err(LimitExceeded {
            kind: LimitKind::TextBytes,
            limit: 4,
            actual: 5,
        })
    );
    ledger.before_raw(&base_marker(2, Boundary::BaseClose(0)));
    ledger.check_transient_text(14).unwrap();
    assert_eq!(
        ledger.check_transient_text(15),
        Err(LimitExceeded {
            kind: LimitKind::TextBytes,
            limit: 12,
            actual: 13,
        })
    );
    ledger.paragraph(&Limits::unlimited(), &[], outer);
    ledger.record_item().unwrap();
    assert_eq!(ledger.shaping_run_bytes(0, 99), 99);
    ledger.check_transient_text(u32::MAX - 2).unwrap();
    enter_base(&mut ledger, u64::MAX, 12, u32::MAX - 2);
    ledger.check_transient_text(u32::MAX).unwrap();
}

#[test]
fn replay_exclusions_only_record_during_capture() {
    let limits = Limits {
        max_analysis_bytes: Some(15),
        ..Limits::unlimited()
    };
    let mut ledger = LimitsLedger::new(&limits);
    let kind = LimitKind::AnalysisBytes;
    ledger.record_replay(false);
    ledger.charge(kind, 3).unwrap();
    ledger.record_replay(true);
    assert_eq!(ledger.capture_omissions.capacity(), 0);

    let capture = ledger.capture();
    ledger.charge(kind, 2).unwrap();
    ledger.record_replay(false);
    ledger.charge(kind, 5).unwrap();
    ledger.record_replay(true);
    let reservations = ledger.captured(capture);
    ledger.commit(reservations).unwrap();
    assert_eq!(ledger.used(0, kind), 12);

    ledger.record_replay(false);
    ledger.charge(kind, 3).unwrap();
    assert_eq!(
        ledger.charge(kind, 1),
        Err(LimitExceeded {
            kind,
            limit: 15,
            actual: 16
        })
    );
    ledger.record_replay(true);
    assert!(ledger.capture_omissions.is_empty());
    assert_eq!(ledger.used(0, kind), 15);
}

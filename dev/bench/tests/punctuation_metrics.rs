#![cfg(feature = "allocation-counting")]

use shodo::limits::Limits;
use shodo_bench::allocator::CountingAllocator;
use shodo_fixtures::load_fonts;
use std::alloc::System;

#[path = "../examples/support/punctuation_metrics.rs"]
mod workload;

#[global_allocator]
static ALLOCATOR: CountingAllocator<System> = CountingAllocator::new(System);

#[test]
fn repeated_cjk_punctuation_has_stable_geometry_and_bounded_build_allocations() {
    let limits = Limits::default();
    let fonts = load_fonts(&limits).unwrap();
    let cases = workload::cases();
    // Optimized build budgets including the decoration-work budget.
    // Allocator calls and output hashes stay unchanged. Metrics-construction
    // counts are checked independently by line::punctuation unit tests.
    // See docs/records/2026-10-26-shodo-56-allocation-oracles.md.
    // A paragraph holds its style and limits behind shared pointers: the
    // first paragraph a context builds allocates both, 48 bytes more than
    // holding them inline. Its list of the struts that block-level boxes
    // set for the lines after them adds an empty vector, 24 bytes more. The
    // resolved metrics of each style carry the emphasis mark thickness, 8
    // bytes more for the paragraph's one style.
    let expected = [
        (
            "repeated-opening",
            "0b6273a00e17c89d417a3a4c9b77fa16fdfd2ddc2958dd1ba884c21dd5025559",
            363_980_u64,
            364_028_u64,
        ),
        (
            "repeated-closing-bracket",
            "e7262294ea05306467939781ad10b656828672d2e4a39f0bdd89cfe659e2f365",
            360_684_u64,
            360_732_u64,
        ),
    ];

    for (case, (name, digest, release_bytes, debug_bytes)) in cases.iter().zip(expected) {
        let allocation_budget = if cfg!(debug_assertions) {
            debug_bytes
        } else {
            release_bytes
        };
        assert_eq!(case.name, name);
        assert_eq!(workload::run_count(), 64);
        let warm = workload::build(case, &limits, &fonts);
        let warm_run = workload::layout(&warm);
        assert_eq!(
            workload::digest(&warm_run, &fonts),
            digest,
            "{name} warm output"
        );
        drop(warm_run);
        drop(warm);
        let scope = ALLOCATOR.begin().unwrap();
        let paragraph = workload::build(case, &limits, &fonts);
        let counts = scope.finish();
        let run = workload::layout(&paragraph);
        assert_eq!(run.lines.len(), 1);
        assert_eq!(
            workload::digest(&run, &fonts),
            digest,
            "{name} geometry changed"
        );
        assert!(
            counts.allocated_bytes <= allocation_budget,
            "{name} should not exceed build allocation budget {allocation_budget}: {counts:?}",
        );
    }
}

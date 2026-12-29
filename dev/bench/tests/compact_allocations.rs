#![cfg(feature = "allocation-counting")]

use shodo::{
    AtomicIntrinsics, AtomicSizes, LayoutContext, PreparedStyle,
    limits::Limits,
    node::{NodeId, TextSource},
    style::{FontFamily, LineOptions, ParagraphStyle},
};
use shodo_bench::allocator::CountingAllocator;
use std::alloc::System;
use std::hint::black_box;

#[global_allocator]
static ALLOCATOR: CountingAllocator<System> = CountingAllocator::new(System);

#[test]
fn an_independent_label_needs_no_auxiliary_buffers_after_warmup() {
    let limits = Limits::default();
    let fonts = shodo_fixtures::load_fonts(&limits).unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named("Shodo Fixture Latin".into())];
    let prepared = PreparedStyle::new(&style, &limits).unwrap();
    let options = LineOptions::default();
    let mut cx = LayoutContext::new();
    let mut out = Vec::with_capacity(1);
    let build = |cx: &mut LayoutContext, id, text| {
        let source = TextSource::Dom {
            node: NodeId(id),
            offset: 0,
        };
        prepared.build(source, text, cx, &fonts.collection).unwrap()
    };
    // Keep a sibling alive to share the resolved root. Change the text
    // and source for the measured cell.
    let sibling = build(&mut cx, 1, "0123456789");
    let scope = ALLOCATOR.begin().unwrap();
    let cell = build(&mut cx, 2, "9876543210");
    let build = scope.finish();
    assert!(build.calls <= 2, "paragraph and glyphs only: {build:?}");
    assert!(build.net_bytes < 1024, "{build:?}");
    drop(sibling);

    let scope = ALLOCATOR.begin().unwrap();
    let sizes = black_box(cell.intrinsic_sizes(&mut cx, &options, &AtomicIntrinsics::EMPTY));
    let lines = cell.break_all_into(
        &mut cx,
        &options,
        sizes.max_content,
        &AtomicSizes::EMPTY,
        &mut out,
    );
    let layout = scope.finish();
    assert_eq!(layout.calls, 0, "{layout:?}");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].inline_size(), sizes.max_content);
    assert!(cell.warnings().is_empty());
    assert!(cx.take_warnings().is_empty());
}

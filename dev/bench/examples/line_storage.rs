//! Compare fresh and reused line storage for a table of changing labels.
//! Run with --release and optionally --features allocation-counting.
use shodo::{
    AtomicSizes, LayoutContext, PreparedStyle,
    limits::Limits,
    node::{NodeId, TextSource},
    style::{FontFamily, LineOptions, ParagraphStyle},
};
use std::{hint::black_box, time::Instant};

#[cfg(feature = "allocation-counting")]
#[global_allocator]
static ALLOC: shodo_bench::allocator::CountingAllocator<std::alloc::System> =
    shodo_bench::allocator::CountingAllocator::new(std::alloc::System);

fn main() {
    let limits = Limits::default();
    let fonts = shodo_fixtures::load_fonts(&limits).unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named(shodo_fixtures::FONTS[0].family.into())];
    let labels: Vec<_> = (0..64).map(|i| format!("Item {}", 10001 + i)).collect();
    let options = LineOptions::default();
    let run = |cx: &mut LayoutContext, reuse: bool| {
        let root = PreparedStyle::new(&style, &limits).unwrap();
        let mut lines = Vec::new();
        let mut count = 0;
        for (i, label) in labels.iter().enumerate() {
            let source = TextSource::Dom {
                node: NodeId(i as u64),
                offset: 0,
            };
            let p = root.build(source, label, cx, &fonts.collection).unwrap();
            let width = if i % 2 == 0 { 48. } else { 160. };
            let owned;
            let output = if reuse {
                lines.clear();
                p.break_all_into(cx, &options, width, &AtomicSizes::EMPTY, &mut lines)
            } else {
                owned = p.break_all(cx, &options, width, &AtomicSizes::EMPTY);
                &owned
            };
            count += black_box(output).len();
        }
        count
    };
    let mut contexts = [LayoutContext::new(), LayoutContext::new()];
    assert_eq!(run(&mut contexts[0], false), run(&mut contexts[1], true));
    for sample in 0..12 {
        for i in [sample % 2, 1 - sample % 2] {
            #[cfg(feature = "allocation-counting")]
            let scope = ALLOC.begin().unwrap();
            let start = Instant::now();
            for _ in 0..20 {
                black_box(run(&mut contexts[i], i == 1));
            }
            let elapsed = start.elapsed();
            #[cfg(feature = "allocation-counting")]
            println!("20 tables {:?}", scope.finish());
            println!(
                "{sample} reuse={} ns/table={}",
                i == 1,
                elapsed.as_nanos() / 20
            );
        }
    }
}

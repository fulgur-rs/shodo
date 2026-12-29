//! One root per table of changing labels, including preparation and drop.
//! Use --release, adding --features allocation-counting for a separate run.
use shodo::{
    LayoutContext, ParagraphBuilder, PreparedStyle,
    limits::Limits,
    node::{NodeId, TextSource},
    style::{FontFamily, ParagraphStyle},
};
use shodo_bench::{Operation, Workload, digest, layout};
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
    let mut work = Workload::named("latin-short", 1).unwrap();
    work.width = 64.;
    let run = |cx: &mut LayoutContext, reuse: bool, check: bool| {
        let root = reuse.then(|| PreparedStyle::new(&style, &limits).unwrap());
        let paragraphs: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let source = TextSource::Dom {
                    node: NodeId(i as u64),
                    offset: 0,
                };
                match &root {
                    Some(root) => root.build(source, text, cx, &fonts.collection),
                    None => {
                        let mut builder = ParagraphBuilder::new(&style, &limits);
                        builder.push_text(source, text);
                        builder.build(cx, &fonts.collection)
                    }
                }
                .unwrap()
            })
            .collect();
        let mut output = Vec::new();
        for op in [Operation::Intrinsic, Operation::AllLines] {
            for p in &paragraphs {
                let result =
                    layout(&work, std::slice::from_ref(p), cx, &fonts, &limits, op).unwrap();
                if check {
                    assert!(p.warnings().is_empty());
                    assert!(cx.take_warnings().is_empty());
                    output.push(digest(&result, &fonts).unwrap().sha256);
                }
                black_box(result);
            }
        }
        output
    };
    let mut contexts = [LayoutContext::new(), LayoutContext::new()];
    assert_eq!(
        run(&mut contexts[0], false, true),
        run(&mut contexts[1], true, true)
    );
    for sample in 0..12 {
        for i in [sample % 2, 1 - sample % 2] {
            #[cfg(feature = "allocation-counting")]
            let scope = ALLOC.begin().unwrap();
            let start = Instant::now();
            for _ in 0..20 {
                run(&mut contexts[i], i == 1, false);
            }
            let elapsed = start.elapsed();
            #[cfg(feature = "allocation-counting")]
            println!("20 tables {:?}", scope.finish());
            println!(
                "{sample} prepared={} ns/table={}",
                i == 1,
                elapsed.as_nanos() / 20
            );
        }
    }
}

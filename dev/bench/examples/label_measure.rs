//! Short single-line label measurement, the shape of a chart axis/legend
//! width query: one span, fresh builder per label, warm shared context.
//!
//! `cargo run -p shodo-bench --release --example label_measure -- <phase> <n>`
//! where phase is `setup` (no per-label work), `builder` (style + push_text),
//! `build` (+ `ParagraphBuilder::build`), `break` (+ `break_all` at infinite
//! width) or `intrinsic` (+ `intrinsic_sizes` instead of `break_all`).
//! Run each phase under `valgrind --tool=callgrind` and difference the totals
//! to get instructions per label per phase.
use shodo::limits::Limits;
use shodo::node::{InlineEdges, NodeId, TextSource};
use shodo::style::{FontFamily, InlineStyle, LineOptions, ParagraphStyle};
use shodo::{AtomicIntrinsics, AtomicSizes, LayoutContext, ParagraphBuilder};
use std::hint::black_box;

const LABELS: &[&str] = &[
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "1,234",
    "56.7%",
    "Revenue (USD)",
    "2026-12",
    "売上高",
    "東京",
    "0",
    "100",
    "Series A",
    "Q4",
];

fn main() {
    let mut args = std::env::args().skip(1);
    let phase = args.next().expect("phase");
    let n: usize = args.next().expect("n").parse().unwrap();
    let limits = Limits::default();
    let fonts = shodo_fixtures::load_fonts(&limits).unwrap();
    let fonts = &fonts.collection;
    let ps = ParagraphStyle::default();
    let style = InlineStyle {
        font_families: vec![
            FontFamily::Named("Shodo Fixture Latin".into()),
            FontFamily::Named("Shodo Fixture CJK".into()),
        ],
        font_size: 12.0,
        ..Default::default()
    };
    let options = LineOptions::default();
    let mut cx = LayoutContext::new();
    let mut sum = 0.0f64;
    // Warm the context and font caches on every label once.
    for &label in LABELS {
        let mut b = ParagraphBuilder::new(&ps, &limits);
        b.open_inline(NodeId(1), &style, InlineEdges::default());
        b.push_text(
            TextSource::Dom {
                node: NodeId(1),
                offset: 0,
            },
            label,
        );
        b.close_inline();
        let p = b.build(&mut cx, fonts).unwrap();
        sum += p
            .intrinsic_sizes(&mut cx, &options, &AtomicIntrinsics::EMPTY)
            .max_content as f64;
    }
    if phase == "setup" {
        black_box(sum);
        return;
    }
    for i in 0..n {
        let label = LABELS[i % LABELS.len()];
        let mut b = ParagraphBuilder::new(&ps, &limits);
        b.open_inline(NodeId(1), &style, InlineEdges::default());
        b.push_text(
            TextSource::Dom {
                node: NodeId(1),
                offset: 0,
            },
            label,
        );
        b.close_inline();
        if phase == "builder" {
            black_box(&b);
            continue;
        }
        let p = b.build(&mut cx, fonts).unwrap();
        match phase.as_str() {
            "build" => {
                black_box(&p);
            }
            "break" => {
                let lines = p.break_all(&mut cx, &options, f32::INFINITY, &AtomicSizes::EMPTY);
                sum += lines.iter().map(|l| l.inline_size() as f64).sum::<f64>();
            }
            "intrinsic" => {
                sum += p
                    .intrinsic_sizes(&mut cx, &options, &AtomicIntrinsics::EMPTY)
                    .max_content as f64;
            }
            _ => panic!("unknown phase {phase}"),
        }
    }
    black_box(sum);
}

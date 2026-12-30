use super::*;
use crate::style::TextAlign;
use crate::{Fragment, GlyphRunView};

fn same_run(a: GlyphRunView<'_>, b: GlyphRunView<'_>) {
    assert_eq!(a.source(), b.source());
    assert_eq!(a.node(), b.node());
    assert_eq!(a.text_range(), b.text_range());
    assert_eq!(a.style_index(), b.style_index());
    assert_eq!(a.paint_style(), b.paint_style());
    assert_eq!(a.font(), b.font());
    assert_eq!(a.script(), b.script());
    assert_eq!(a.language(), b.language());
    assert_eq!(a.orientation(), b.orientation());
    assert_eq!(a.glyph_transform(), b.glyph_transform());
    assert_eq!(a.bidi_level(), b.bidi_level());
    assert_eq!(a.normalized_coords(), b.normalized_coords());
    assert_eq!(a.em_box_edges(), b.em_box_edges());
    let metrics = |run: &GlyphRunView<'_>| {
        let m = run.metrics();
        [
            run.inline_start(),
            run.inline_size(),
            run.font_size(),
            run.baseline(),
            m.ascent,
            m.descent,
            m.line_gap,
        ]
        .map(f32::to_bits)
    };
    assert_eq!(metrics(&a), metrics(&b));
    assert_eq!(a.glyphs().len(), b.glyphs().len());
    for (i, (x, y)) in a.glyphs().zip(b.glyphs()).enumerate() {
        assert_eq!((x.id, x.cluster), (y.id, y.cluster));
        assert_eq!(
            [x.inline_position, x.block_offset, x.advance].map(f32::to_bits),
            [y.inline_position, y.block_offset, y.advance].map(f32::to_bits)
        );
        assert_eq!(a.glyph_origin(i), b.glyph_origin(i));
    }
    assert_eq!(a.clusters().len(), b.clusters().len());
    for (x, y) in a.clusters().zip(b.clusters()) {
        assert_eq!(x, y);
        assert_eq!(x.advance.to_bits(), y.advance.to_bits());
        assert_eq!(x.shaping_advance.to_bits(), y.shaping_advance.to_bits());
    }
}

fn same_line(a: &Line, b: &Line, p: &Paragraph, r: &Paragraph) {
    let mut expected = b.break_token();
    assert_eq!(expected.para, r.id());
    expected.para = p.id();
    assert_eq!(a.break_token(), expected, "{:?}", p.text());
    assert_eq!(a.break_reason(), b.break_reason());
    assert_eq!(a.text(), b.text());
    assert_eq!(a.text_range(), b.text_range());
    assert_eq!(
        a.owners().collect::<Vec<_>>(),
        b.owners().collect::<Vec<_>>()
    );
    assert_eq!(a.forced_break().is_some(), b.forced_break().is_some());
    assert_eq!(a.writing_mode(), b.writing_mode());
    assert_eq!(a.used_direction(), b.used_direction());
    assert_eq!(a.origin, b.origin);
    let metrics = |line: &Line| {
        let m = line.metrics();
        let ann = line.annotation_metrics();
        [
            m.ascent,
            m.descent,
            m.baseline,
            m.text_over,
            m.text_under,
            ann.unannotated_block_start,
            ann.unannotated_block_end,
            ann.overflow_over,
            ann.overflow_under,
            ann.space_over,
            ann.space_under,
            line.inline_size(),
            line.block_size(),
            line.block_offset(),
            line.block_start_leading(),
            line.remaining_inline_size(),
            line.hang_start(),
            line.hang_end(),
            line.trailing_whitespace(),
        ]
        .map(f32::to_bits)
    };
    assert_eq!(metrics(a), metrics(b), "{:?}", p.text());
    assert_eq!(a.fragments().len(), b.fragments().len(), "{:?}", p.text());
    for (x, y) in a.fragments().zip(b.fragments()) {
        let (Fragment::GlyphRun(x), Fragment::GlyphRun(y)) = (x, y) else {
            panic!("expected text")
        };
        same_run(x, y);
    }
}

pub(super) fn check_lines(p: &Paragraph, r: &Paragraph, widths: &[f32]) {
    check_alignment(p, r, widths, TextAlign::Start);
}

fn check_alignment(p: &Paragraph, r: &Paragraph, widths: &[f32], text_align: TextAlign) {
    let options = LineOptions {
        text_align,
        ..Default::default()
    };
    let (mut left, mut right) = (LayoutContext::new(), LayoutContext::new());
    let mut out = Vec::new();
    for &width in widths {
        let a = p.break_all_into(&mut left, &options, width, &AtomicSizes::EMPTY, &mut out);
        let b = r.break_all(&mut right, &options, width, &AtomicSizes::EMPTY);
        assert_eq!(a.len(), b.len(), "{:?} {width}", p.text());
        for (a, b) in a.iter().zip(&b) {
            same_line(a, b, p, r);
        }
        assert_eq!(left.take_warnings(), right.take_warnings());
        assert!(
            p.data.compact().unwrap().full.get().is_none(),
            "promoted {:?} at {width}",
            p.text()
        );
        out.clear();
    }
}

#[test]
fn text_and_views_stay_compact_through_wraps() {
    for (bytes, texts) in [
        (
            fonts::LATIN,
            &[
                "00000",
                "123.45",
                "Item name 00000",
                "x\u{301} mark",
                "AVATAR",
                "A. V A. T",
            ] as &[_],
        ),
        (
            fonts::CJK,
            &[
                "日本語",
                "マーカー 5本セット",
                "マグネット 10コセット",
                "文書",
                "ノート A4",
                "A日B語C",
            ],
        ),
    ] {
        let (style, fonts) = fonts_with(bytes);
        for &text in texts {
            let (p, r) = pair(&style, &fonts, dom(), text);
            let exact = p.data.compact().unwrap().visible_advance.to_f32();
            // Include an odd number of spare units and a one-unit overflow.
            let widths = [
                300.,
                exact + 3. / 64.,
                exact,
                exact - 1. / 64.,
                38.,
                15.5,
                1.,
                0.,
            ];
            for align in [
                TextAlign::Start,
                TextAlign::End,
                TextAlign::Left,
                TextAlign::Right,
                TextAlign::Center,
            ] {
                check_alignment(&p, &r, &widths, align);
            }
        }
    }
}

// Same 16 rotating product rows and column widths as the detail benchmark.
const PRODUCTS: [(&str, usize, usize); 16] = [
    ("ノート A4", 12, 280),
    ("ノート B5", 18, 210),
    ("ボールペン ブラック", 40, 130),
    ("ボールペン ブルー", 20, 130),
    ("マーカー 5本セット", 8, 520),
    ("クリアファイル A4", 50, 75),
    ("リングファイル A4", 16, 480),
    ("コピー ペーパー A4", 10, 650),
    ("ふせん 75 x 75 mm", 24, 290),
    ("ホワイトボードマーカー", 12, 190),
    ("マグネット 10コセット", 6, 680),
    ("クリップ 100コ", 5, 260),
    ("ハサミ", 6, 390),
    ("テープ", 15, 160),
    ("ステープラー", 4, 920),
    ("ペンケース", 8, 750),
];

fn amount(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{},{:03}", amount(n / 1000), n % 1000)
    }
}

fn cells(rows: usize, invoice: bool, full_font: bool) -> Vec<(usize, String, f32)> {
    let mut cells = Vec::new();
    if invoice {
        // The fixed CJK subset has kana, ASCII and a limited set of kanji.
        let labels = if full_font {
            [
                "御請求書",
                "株式会社テスト 御中",
                "品名",
                "数量",
                "単価",
                "金額",
            ]
        } else {
            ["日本語文書", "テスト 文書", "件", "組", "版", "点"]
        };
        for (label, width) in labels.into_iter().zip([360., 390., 270., 62., 90., 96.]) {
            cells.push((1, label.to_owned(), width));
        }
    }
    let mut subtotal = 0;
    for i in 0..rows {
        let (name, quantity, price) = PRODUCTS[i % PRODUCTS.len()];
        let (name, q, p) = if invoice {
            let model = if full_font { "型番" } else { "組版" };
            (
                format!("{name} {model} {:05}", 10001 + i),
                12 + i * 7 % 53,
                1280 + i * 137 % 16691,
            )
        } else {
            (name.to_owned(), quantity + i / 16, price + 7 * (i / 16))
        };
        subtotal += q * p;
        cells.extend([
            (1, name, 270.),
            (0, amount(q), 62.),
            (0, amount(p), 90.),
            (0, amount(p * q), 96.),
        ]);
    }
    if invoice {
        let labels = if full_font {
            ["小計", "消費税", "合計"]
        } else {
            ["文書", "日本語", "組版"]
        };
        for (label, total) in
            labels
                .into_iter()
                .zip([subtotal, subtotal / 10, subtotal + subtotal / 10])
        {
            cells.extend([(1, label.into(), 90.), (0, amount(total), 124.)]);
        }
    }
    cells
}

fn tables(cjk: &[u8], full_font: bool) {
    let limits = Limits::default();
    let inputs = [(fonts::LATIN, "en"), (cjk, "ja")].map(|(bytes, lang)| {
        let (mut style, fonts) = fonts_with(bytes);
        style.root.font_size = 16.;
        style.root.lang = Some(lang.into());
        let prepared = PreparedStyle::new(&style, &limits).unwrap();
        let mut oracle = prepared.clone();
        oracle.force_full();
        (fonts, prepared, oracle)
    });
    let (mut left, mut right) = (LayoutContext::new(), LayoutContext::new());
    let mut out = Vec::new();
    for (rows, invoice, count) in [(16, true, 76), (16, false, 64), (128, false, 512)] {
        let cells = cells(rows, invoice, full_font);
        assert_eq!(cells.len(), count);
        for (auto, by_column) in [(false, false), (true, false), (false, true), (true, true)] {
            let table: Vec<_> = cells
                .iter()
                .enumerate()
                .map(|(i, (index, text, width))| {
                    let (fonts, prepared, oracle) = &inputs[*index];
                    let source = TextSource::Dom {
                        node: NodeId(i as u64 + 1),
                        offset: 0,
                    };
                    let p = prepared.build(source, text, &mut left, fonts).unwrap();
                    let r = oracle.build(source, text, &mut right, fonts).unwrap();
                    assert!(p.data.compact().is_some(), "{text:?}");
                    assert!(matches!(r.data, ParagraphRepr::Full(_)));
                    assert_eq!(p.warnings(), r.warnings());
                    let mut options = LineOptions::default();
                    if by_column {
                        if *index == 0 {
                            options.text_align = TextAlign::Right;
                        } else if invoice && (i == 0 || (2..6).contains(&i)) {
                            options.text_align = TextAlign::Center;
                        }
                    }
                    (p, r, *width, options)
                })
                .collect();
            if auto {
                for (p, r, _, options) in &table {
                    let sizes = |p: &Paragraph, cx: &mut LayoutContext| {
                        let s = p.intrinsic_sizes(cx, options, &AtomicIntrinsics::EMPTY);
                        [s.min_content, s.max_content].map(f32::to_bits)
                    };
                    assert_eq!(sizes(p, &mut left), sizes(r, &mut right));
                    assert_eq!(left.take_warnings(), right.take_warnings());
                    assert!(p.data.compact().unwrap().full.get().is_none());
                }
            }
            for (p, r, width, options) in &table {
                for width in [*width, 38.] {
                    let a =
                        p.break_all_into(&mut left, options, width, &AtomicSizes::EMPTY, &mut out);
                    let b = r.break_all(&mut right, options, width, &AtomicSizes::EMPTY);
                    assert_eq!(a.len(), b.len(), "{:?} {width}", p.text());
                    for (a, b) in a.iter().zip(&b) {
                        same_line(a, b, p, r);
                    }
                    assert_eq!(left.take_warnings(), right.take_warnings());
                    assert!(
                        p.data.compact().unwrap().full.get().is_none(),
                        "{:?}",
                        p.text()
                    );
                    out.clear();
                }
            }
        }
    }
}

#[test]
fn invoice_and_detail_never_promote() {
    tables(fonts::CJK, false);
    // Optionally replay the original labels against face 0 of the installed
    // NotoSansCJK-Regular.ttc without depending on system discovery in CI.
    if let Some(path) = std::env::var_os("SHODO_TEST_CJK") {
        tables(&std::fs::read(path).unwrap(), true);
    }
}

#[test]
fn explicit_no_hanging_survives_alignment_and_promotion() {
    let (mut style, fonts) = fonts_with(fonts::LATIN);
    style.root.hanging_punctuation = Some(Default::default());
    let (p, r) = pair(&style, &fonts, dom(), "123.45.");
    let mut cx = LayoutContext::new();
    let mut constraint = LineConstraint::new(140.05);
    constraint.inline_start_offset = -2.22;
    for force_end in [false, true] {
        let mut options = LineOptions {
            text_align: TextAlign::Right,
            ..Default::default()
        };
        options.hanging_punctuation.force_end = force_end;
        let mut first = |p: &Paragraph| {
            let LineResult::Line(line) = p.next_line(
                &mut cx,
                p.start_token(),
                &options,
                &constraint,
                &AtomicSizes::EMPTY,
            ) else {
                panic!("expected a line")
            };
            line
        };
        let a = first(&p);
        same_line(&a, &first(&r), &p, &r);
        // The explicit root setting overrides the paragraph-wide request
        // even after expansion. The final period must still count.
        assert_eq!(a.hang_end(), 0.);
        assert_eq!(p.data.compact().unwrap().full.get().is_some(), force_end);
    }
}

#[test]
fn rebound_sources_stay_local_and_tokens_are_distinct() {
    let (style, fonts) = fonts_with(fonts::LATIN);
    for source in [
        dom(),
        TextSource::Generated { node: NodeId(31) },
        TextSource::Dom {
            node: NodeId(31),
            offset: u32::MAX - 1,
        },
    ] {
        let (p, r) = pair(&style, &fonts, source, "Item name 00000");
        let shift = |_: NodeId| Some(NodeId(7));
        let a = p.try_rebind_nodes(shift).unwrap();
        let b = r.try_rebind_nodes(shift).unwrap();
        assert_ne!(a.id(), p.id());
        assert!(a.try_rebind_nodes(shift).is_none());
        assert!(p.try_rebind_nodes(|_| None).is_none());
        assert!(std::ptr::eq(
            p.data.compact().unwrap(),
            a.data.compact().unwrap()
        ));
        let mut count = 0;
        assert!(
            p.try_rebind_nodes(|_| {
                count += 1;
                Some(NodeId(count))
            })
            .is_none()
        );
        assert_eq!(count, 2);
        let mut cx = LayoutContext::new();
        let options = LineOptions::default();
        assert!(matches!(
            a.next_line(
                &mut cx,
                p.start_token(),
                &options,
                &LineConstraint::new(70.),
                &AtomicSizes::EMPTY
            ),
            LineResult::InvalidToken
        ));
        let lines = a.break_all(&mut cx, &options, 38., &AtomicSizes::EMPTY);
        assert!(lines.len() > 1);
        assert!(p.data.compact().unwrap().mapping.get().is_none());
        check_lines(&a, &b, &[300., 38., 0.]);
        check_lines(&p, &r, &[38.]);
        drop(a);
        drop(p);
        std::thread::spawn(move || {
            for line in lines {
                for f in line.fragments() {
                    let Fragment::GlyphRun(run) = f else {
                        unreachable!()
                    };
                    assert_eq!(run.node(), Some(NodeId(7)));
                    assert_eq!(run.source().unwrap().node(), NodeId(7));
                    assert!(run.glyphs().len() > 0);
                }
            }
        })
        .join()
        .unwrap();
    }
}

#[test]
fn rejected_height_and_changing_constraints() {
    use crate::style::LineHeight;
    let (mut style, fonts) = fonts_with(fonts::CJK);
    for height in [
        LineHeight::Normal,
        LineHeight::Number(0.41),
        LineHeight::Px(39.7),
    ] {
        style.root.line_height = height;
        let (p, r) = pair(&style, &fonts, dom(), "マーカー 5本セット A4");
        let (mut left, mut right) = (LayoutContext::new(), LayoutContext::new());
        let (mut a, mut b) = (p.start_token(), r.start_token());
        let options = LineOptions::default();
        for width in [38., 15.5, 74., 0., 250., 250.] {
            let mut con = LineConstraint::new(width);
            con.inline_start_offset = -2.22;
            con.block_offset = 13.45;
            con.block_start_leading = 3.1;
            let mut done = false;
            for limit in [Some(0.), None] {
                con.max_block_size = limit;
                let x = p.next_line(&mut left, a, &options, &con, &AtomicSizes::EMPTY);
                let y = r.next_line(&mut right, b, &options, &con, &AtomicSizes::EMPTY);
                match (x, y) {
                    (
                        LineResult::BlockSizeExceeded {
                            needed_block_size: x,
                        },
                        LineResult::BlockSizeExceeded {
                            needed_block_size: y,
                        },
                    ) => {
                        assert!(limit.is_some());
                        assert_eq!(x.to_bits(), y.to_bits());
                    }
                    (LineResult::Line(x), LineResult::Line(y)) => {
                        assert!(limit.is_none());
                        same_line(&x, &y, &p, &r);
                        a = x.break_token();
                        b = y.break_token();
                    }
                    (LineResult::Done, LineResult::Done) => {
                        done = true;
                    }
                    other => panic!("different layout results {other:?}"),
                }
                assert_eq!(left.take_warnings(), right.take_warnings());
                assert!(p.data.compact().unwrap().full.get().is_none());
            }
            if done {
                break;
            }
        }
        assert_eq!(a.unit as usize, p.data.compact().unwrap().clusters.len());
    }
}

#[test]
fn diagnostics_and_promotion_preserve_the_same_cut() {
    use crate::style::TextBoxTrim;
    let (style, fonts) = fonts_with(fonts::LATIN);
    for cap in [None, Some(0), Some(1)] {
        let limits = Limits {
            max_warnings: cap,
            ..Default::default()
        };
        let mut prepared = PreparedStyle::new(&style, &limits).unwrap();
        let (mut left, mut right) = (LayoutContext::new(), LayoutContext::new());
        let p = prepared
            .build(dom(), "A good day", &mut left, &fonts)
            .unwrap();
        prepared.force_full();
        let r = prepared
            .build(dom(), "A good day", &mut right, &fonts)
            .unwrap();
        assert!(p.data.compact().is_some());
        for (index, width) in [-1., f32::NAN, f32::MAX, 60., 71., 73.]
            .into_iter()
            .enumerate()
        {
            let mut con = LineConstraint::new(width);
            let mut options = LineOptions::default();
            match index {
                0..=2 => {
                    con.block_offset = f32::NEG_INFINITY;
                    con.inline_start_offset = f32::MAX;
                    con.block_start_leading = -4.;
                }
                3 => con.max_graphemes = Some(3),
                4 => options.text_align = TextAlign::Justify,
                _ => options.text_box_trim = TextBoxTrim::TrimBoth,
            }
            let a = p.next_line(
                &mut left,
                p.start_token(),
                &options,
                &con,
                &AtomicSizes::EMPTY,
            );
            let b = r.next_line(
                &mut right,
                r.start_token(),
                &options,
                &con,
                &AtomicSizes::EMPTY,
            );
            let (LineResult::Line(a), LineResult::Line(b)) = (a, b) else {
                panic!("expected a line")
            };
            same_line(&a, &b, &p, &r);
            assert_eq!(left.take_warnings(), right.take_warnings());
        }
        assert!(p.data.compact().unwrap().full.get().is_some());
    }
}

#[test]
fn one_record_is_inline_and_becomes_a_list_for_ellipsis() {
    let (style, fonts) = fonts_with(fonts::LATIN);
    let (p, r) = pair(&style, &fonts, dom(), "Item name 00000");
    let options = LineOptions::default();
    let mut cx = LayoutContext::new();
    let mut out = Vec::with_capacity(1);
    let (_, peak) = crate::test_support::alloc::measure_peak(|| {
        p.break_all_into(&mut cx, &options, 500., &AtomicSizes::EMPTY, &mut out);
    });
    assert_eq!(peak, 0);
    assert_eq!(out.len(), 1);
    let line = &out[0];
    assert!(matches!(line.fragments, crate::output::Records::Single(_)));
    assert_eq!(line.owned_heap_bytes(0), Some(0));
    assert!(p.data.compact().unwrap().full.get().is_none());
    let other = r.break_all(&mut cx, &options, 500., &AtomicSizes::EMPTY);
    same_line(line, &other[0], &p, &r);
    for (block, width) in [(false, 50.), (true, 500.)] {
        let mut a = line.clone();
        let mut b = other[0].clone();
        let mut truncate = |line: &mut Line| {
            if block {
                line.truncate_with_block_ellipsis(&mut cx, width)
            } else {
                line.truncate_with_ellipsis(&mut cx, width)
            }
            .unwrap()
        };
        assert_eq!(truncate(&mut a), truncate(&mut b));
        assert!(matches!(a.fragments, crate::output::Records::List { .. }));
        assert!(a.owned_heap_bytes(0).is_none());
        same_line(&a, &b, &p, &r);
        same_line(line, &other[0], &p, &r);
    }
}

#[test]
fn complete_line_needs_no_edge_shaping_or_mapping_index() {
    let (style, fonts) = fonts_with(fonts::CJK);
    let (p, _) = pair(&style, &fonts, dom(), "マーカー 5本セット");
    let c = p.data.compact().unwrap();
    assert!(c.any_unsafe && c.has_breaks);
    let mut cx = LayoutContext::new();
    let calls = crate::shape::HARFRUST_SHAPE_CALLS.get();
    let lines = p.break_all(
        &mut cx,
        &LineOptions::default(),
        c.visible_advance.to_f32(),
        &AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), 1);
    for fragment in lines[0].fragments() {
        let Fragment::GlyphRun(run) = fragment else {
            unreachable!()
        };
        assert_eq!(
            run.source(),
            Some(c.source_at(dom().node(), run.text_range().start as u32))
        );
    }
    assert_eq!(calls, crate::shape::HARFRUST_SHAPE_CALLS.get());
    assert!(c.mapping.get().is_none() && c.full.get().is_none());
}

#[test]
fn saturation_replays_once_with_the_original_warning_cap() {
    let (mut style, fonts) = fonts_with(fonts::LATIN);
    style.root.line_height = crate::style::LineHeight::Number(1.0e7);
    for cap in [None, Some(0), Some(1)] {
        let limits = Limits {
            max_warnings: cap,
            ..Default::default()
        };
        let mut prepared = PreparedStyle::new(&style, &limits).unwrap();
        let mut left = LayoutContext::new();
        let mut right = LayoutContext::new();
        let p = prepared.build(dom(), "123.45", &mut left, &fonts).unwrap();
        prepared.force_full();
        let r = prepared.build(dom(), "123.45", &mut right, &fonts).unwrap();
        let c = p.data.compact().unwrap();
        assert!(c.full.get().is_none());
        let options = LineOptions::default();
        let mut con = LineConstraint::new(100.);
        con.block_offset = f32::NAN;
        let a = p.next_line(
            &mut left,
            p.start_token(),
            &options,
            &con,
            &AtomicSizes::EMPTY,
        );
        let b = r.next_line(
            &mut right,
            r.start_token(),
            &options,
            &con,
            &AtomicSizes::EMPTY,
        );
        let (LineResult::Line(a), LineResult::Line(b)) = (a, b) else {
            panic!("expected a line")
        };
        same_line(&a, &b, &p, &r);
        assert!(c.full.get().is_some());
        let warnings = right.take_warnings();
        assert!(!warnings.is_empty());
        assert_eq!(left.take_warnings(), warnings);
    }
}

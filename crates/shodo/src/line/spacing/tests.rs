#[test]
fn many_styles_are_not_rescanned_for_every_line() {
    use crate::node::{InlineEdges, NodeId, TextSource};
    use crate::style::{InlineStyle, ParagraphStyle, TextAutospace, WordBreak};
    let limits = crate::limits::Limits::default();
    let mut root = ParagraphStyle::default();
    root.root.text_autospace = TextAutospace::NoAutospace;
    root.root.word_break = WordBreak::BreakAll;
    let mut b = crate::ParagraphBuilder::new(&root, &limits);
    for i in 0..1000 {
        let style = InlineStyle {
            font_size: 10.0 + i as f32,
            ..root.root.clone()
        };
        b.open_inline(NodeId(i * 2 + 1), &style, InlineEdges::default())
            .push_text(
                TextSource::Generated {
                    node: NodeId(i * 2 + 2),
                },
                "a",
            )
            .close_inline();
    }
    let p = b
        .build(
            &mut crate::LayoutContext::new(),
            &crate::font::FontCollection::new(&limits),
        )
        .unwrap();
    let lines = p.break_all(
        &mut crate::LayoutContext::new(),
        &Default::default(),
        1.0,
        &crate::AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), 1000);
    let visits = p
        .data
        .spacing_setup_visits
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        visits <= 10_000,
        "{visits} whole-paragraph spacing setup visits"
    );
}

#[test]
fn spacing_indices_match_bidi_reorder_from_inline_start() {
    use unicode_bidi::{BidiInfo, Level};
    for base in [0, 1] {
        for pattern in 0..1024u32 {
            let levels: [u8; 5] = std::array::from_fn(|i| ((pattern >> (2 * i)) & 3) as u8);
            for len in 0..=levels.len() {
                // Reference the original two independent reorderings:
                // content, then trailing whitespace reset to the base level.
                let reorder = |levels: &[u8]| {
                    let input: Vec<_> = levels.iter().map(|&l| Level::new(l).unwrap()).collect();
                    let mut order = BidiInfo::reorder_visual(&input);
                    if base == 1 {
                        order.reverse();
                    }
                    order
                };
                let mut reference = reorder(&levels[..len]);
                reference.extend(reorder(&[base; 5][len..]).into_iter().map(|i| len + i));
                let actual = super::visual_indices(7..12, 7 + len, base, |i| levels[i - 7]);
                assert!(
                    actual.eq(reference.into_iter().map(|i| 7 + i)),
                    "base {base}, levels {levels:?}, content length {len}"
                );
            }
        }
    }
}

#[test]
fn repeated_tracking_preserves_rounding_and_each_warning() {
    use crate::geometry::{LayoutUnit, Saturation};
    let mut actual = Saturation::default();
    let mut expected = Saturation::default();
    let mut last = (0.0, 0);
    for spacing in [
        -0.0,
        0.0,
        1.25,
        -0.0078125,
        f32::MAX,
        f32::MIN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        1.25,
        0.0,
    ] {
        for _ in 0..3 {
            assert_eq!(
                super::tracking_raw(spacing, &mut actual, &mut last),
                LayoutUnit::from_f32_round(spacing, &mut expected).raw()
            );
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn overlay_ranges_match_per_glyph_ownership() {
    for starts in [&[2][..], &[2, 2, 4, 5, 8], &[2, 3, 4, 6, 6, 8]] {
        for glyphs in [&[][..], &[1, 2, 2, 5, 7, 9], &[4, 4, 4], &[8]] {
            let mut cursor = 0;
            for owner in 0..starts.len() {
                let range =
                    super::owned_glyphs(glyphs, &mut cursor, starts.get(owner + 1).copied());
                let expected = (0..glyphs.len()).filter(|&g| {
                    starts
                        .partition_point(|&start| start <= glyphs[g])
                        .saturating_sub(1)
                        == owner
                });
                assert!(range.eq(expected));
            }
            assert_eq!(cursor, glyphs.len());
        }
    }
}

#[test]
fn positioning_counts_saturation_through_the_last_width() {
    use crate::geometry::{LayoutUnit, Saturation};
    let limits = crate::limits::Limits::default();
    let style = crate::style::ParagraphStyle::default();
    let mut cx = crate::LayoutContext::new();
    let p = crate::RichText::with_limits(&style, &limits)
        .push("abc", &style.root)
        .build(&mut cx, &crate::font::FontCollection::new(&limits))
        .unwrap();
    let mut scan = crate::line::scan::scan(
        &p.data,
        0,
        LayoutUnit::MAX,
        LayoutUnit::ZERO,
        LayoutUnit::ZERO,
        p.start_token().flags,
        &Default::default(),
        &crate::AtomicSizes::EMPTY,
        None,
        None,
        &mut cx,
        &mut Saturation::default(),
    );
    assert_eq!(scan.widths.len(), 5); // Inline markers surround the three letters.
    scan.widths.fill(LayoutUnit::MAX);
    let mut sat = Saturation::default();
    super::positions(&p.data, 0, &mut scan, true, &mut sat);
    assert_eq!(sat.saturated, 4);
}

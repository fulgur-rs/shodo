use super::*;
use crate::AtomicSizes;
use crate::limits::Limits;
use crate::ruby::{measure, memo_tests};

#[test]
fn clipped_subtrees_match_a_structural_scan_including_intermediate_saturation() {
    let paragraph = memo_tests::nested(6, &Limits::default(), "日本", &memo_tests::style(24.0));
    let mut cx = LayoutContext::new();
    let mut fragments = measure::candidate(
        &paragraph.data,
        0,
        paragraph.data.units.len(),
        &AtomicSizes::EMPTY,
        &mut cx,
        &mut Saturation::default(),
    )
    .fragments;

    // Reverse structural order. The middle two ancestors share a clipped
    // start. Their sequence can saturate in either direction and then recover.
    let cases = [
        (11..13, 5),
        (6..7, 7),
        (4..6, i32::MIN),
        (2..8, 1),
        (2..8, i32::MAX),
        (0..2, -4),
    ];
    let mut roots = Vec::new();
    assert_eq!(cases.len(), fragments.len());
    for (i, (fragment, (units, offset))) in fragments.iter_mut().zip(cases).enumerate() {
        fragment.units = units;
        fragment.adjustment = LayoutUnit::from_raw(offset);
        fragment.has_content = i == 2;
        fragment.whole_area = Bounds {
            top: LayoutUnit::from_raw(i as i32 - 7),
            bottom: LayoutUnit::from_raw(i as i32 + 1),
        };
        fragment.stack = Bounds {
            top: LayoutUnit::from_raw(-1 - i as i32),
            bottom: LayoutUnit::from_raw(7 - i as i32),
        };
        Subtree::push(&mut roots, fragment);
    }
    let completed = Completed {
        roots: &roots,
        fragments: &fragments,
    };
    let zero = Bounds {
        top: LayoutUnit::ZERO,
        bottom: LayoutUnit::ZERO,
    };
    let edges = |b: Bounds| (b.top, b.bottom);
    for start in 0..=14 {
        for end in start..=14 {
            let range = start..end;
            let scan = fragments
                .iter()
                .rev()
                .filter(|f| range.contains(&f.units.start) && f.units.end <= range.end);
            for width in [LayoutUnit::ZERO, LayoutUnit::MIN, LayoutUnit::MAX] {
                let mut expected = Saturation::default();
                let want = scan
                    .clone()
                    .fold(width, |w, f| w.add(f.adjustment, &mut expected));
                let mut actual = Saturation::default();
                let got = completed.add_adjustments(&range, width, &mut cx, &mut actual);
                assert_eq!((got, actual), (want, expected), "{range:?} {width:?}");
            }
            for em in [None, Some(zero)] {
                let (area, stack) = completed.union_areas(&range, zero, em, &mut cx);
                let want_area = scan.clone().fold(zero, |b, f| b.union(f.whole_area));
                let want_stack = em.map(|b| scan.clone().fold(b, |b, f| b.union(f.stack)));
                assert_eq!(edges(area), edges(want_area), "{range:?}");
                assert_eq!(stack.map(edges), want_stack.map(edges), "{range:?}");
            }
            assert_eq!(
                completed.any_content(&range, &mut cx),
                scan.clone().any(|f| f.has_content),
                "{range:?}"
            );
        }
    }
}

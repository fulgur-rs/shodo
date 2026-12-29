//! Source-local queries over retained annotation lines, without reshaping.
use crate::geometry::LogicalRect;
use crate::hit::{Caret, HitResult, LineLayout, invalid_bounds};
use crate::{RubyAnnotationView, RubyTransform, RubyVisibility};
use std::ops::Range;

/// A dedicated annotation hit. The position/source belong to `annotation.line()`.
/// `path()` lists the retained transforms from the caller's line to that lane.
#[derive(Clone, Debug)]
pub struct RubyHit<'a> {
    pub annotation: RubyAnnotationView<'a>,
    pub hit: HitResult,
    parent_line: usize,
    path: Vec<RubyAnnotationView<'a>>,
}
impl<'a> RubyHit<'a> {
    pub fn parent_line(&self) -> usize {
        self.parent_line
    }
    pub fn path(&self) -> &[RubyAnnotationView<'a>] {
        &self.path
    }

    /// Recursion appends ancestors without shifting the accumulated path.
    /// Normalize it once at the public hit-test boundary.
    pub(crate) fn into_root_first_path(mut self) -> Self {
        #[cfg(test)]
        tests::PATH_WRITES.with(|writes| writes.set(writes.get() + self.path.len()));
        self.path.reverse();
        self
    }
}

pub(crate) struct AnnotationIndex<'a> {
    pub(crate) parent_line: usize,
    annotation: RubyAnnotationView<'a>,
    parent_block_offset: f32,
    child: LineLayout<'a>,
    pub(crate) base_stops: Range<usize>,
    bounds: Option<LogicalRect>,
}
impl<'a> AnnotationIndex<'a> {
    pub(crate) fn new(
        parent_line: usize,
        parent_block_offset: f32,
        annotation: RubyAnnotationView<'a>,
        base_stops: Range<usize>,
    ) -> Option<Self> {
        if annotation.visibility() != RubyVisibility::Visible {
            return None;
        }
        let child = LineLayout::new(std::slice::from_ref(annotation.line()));
        let bounds = child
            .hit_bounds()
            .map(|bounds| transformed_bounds(annotation.transform(), parent_block_offset, bounds));
        Some(Self {
            parent_line,
            annotation,
            parent_block_offset,
            child,
            base_stops,
            bounds,
        })
    }
    pub(crate) fn bounds(&self) -> Option<LogicalRect> {
        self.bounds
    }
    pub(crate) fn base_caret(
        &self,
        base_stops: &[Caret],
        inline: f32,
        block: f32,
    ) -> Option<Caret> {
        base_stops
            .iter()
            .min_by(|a, b| {
                let distance = |caret: &Caret| {
                    if caret.rect.block_size == 0.0 && caret.rect.inline_size > 0.0 {
                        (block - caret.rect.block_start).abs()
                    } else {
                        (inline - caret.rect.inline_start).abs()
                    }
                };
                distance(a).total_cmp(&distance(b)).then(
                    (a.position.affinity == crate::mapping::Affinity::Upstream)
                        .cmp(&(b.position.affinity == crate::mapping::Affinity::Upstream)),
                )
            })
            .copied()
    }

    fn local_point(&self, inline: f32, block: f32) -> Option<(f32, f32)> {
        let t = self.annotation.transform();
        let determinant = t.inline_inline * t.block_block - t.inline_block * t.block_inline;
        if determinant == 0.0 {
            return None;
        }
        let x = inline - t.inline_offset;
        let y = block - self.parent_block_offset - t.block_offset;
        Some((
            (t.block_block * x - t.inline_block * y) / determinant,
            (t.inline_inline * y - t.block_inline * x) / determinant,
        ))
    }

    pub(crate) fn hit_exists(&self, inline: f32, block: f32) -> bool {
        #[cfg(test)]
        tests::VISITS.with(|visits| visits.set(visits.get() + 1));
        let Some((x_local, y_local)) = self.local_point(inline, block) else {
            return false;
        };
        self.child.ruby_hit_entry(x_local, y_local).is_some()
            || self
                .child
                .hit_test_body(x_local, y_local)
                .is_some_and(|hit| hit.inside)
    }

    pub(crate) fn hit(&self, inline: f32, block: f32) -> Option<RubyHit<'a>> {
        #[cfg(test)]
        tests::VISITS.with(|visits| visits.set(visits.get() + 1));
        let (x_local, y_local) = self.local_point(inline, block)?;
        if let Some(mut nested) = self.child.ruby_hit(x_local, y_local) {
            nested.parent_line = self.parent_line;
            #[cfg(test)]
            tests::PATH_WRITES.with(|writes| writes.set(writes.get() + 1));
            nested.path.push(self.annotation);
            return Some(nested);
        }
        let hit = self.child.hit_test_body(x_local, y_local)?;
        #[cfg(test)]
        if hit.inside {
            tests::PATH_WRITES.with(|writes| writes.set(writes.get() + 1));
        }
        hit.inside.then(|| RubyHit {
            annotation: self.annotation,
            hit,
            parent_line: self.parent_line,
            path: vec![self.annotation],
        })
    }
}

fn transformed_bounds(
    transform: RubyTransform,
    parent_block_offset: f32,
    bounds: LogicalRect,
) -> LogicalRect {
    let inline_end = bounds.inline_start + bounds.inline_size;
    let block_end = bounds.block_start + bounds.block_size;
    let corners = [
        (bounds.inline_start, bounds.block_start),
        (bounds.inline_start, block_end),
        (inline_end, bounds.block_start),
        (inline_end, block_end),
    ];
    let mut min_inline = f32::INFINITY;
    let mut max_inline = f32::NEG_INFINITY;
    let mut min_block = f32::INFINITY;
    let mut max_block = f32::NEG_INFINITY;
    for (inline, block) in corners {
        let parent_inline = transform.inline_inline * inline
            + transform.inline_block * block
            + transform.inline_offset;
        let parent_block = transform.block_inline * inline
            + transform.block_block * block
            + transform.block_offset
            + parent_block_offset;
        if !parent_inline.is_finite() || !parent_block.is_finite() {
            return invalid_bounds();
        }
        min_inline = min_inline.min(parent_inline);
        max_inline = max_inline.max(parent_inline);
        min_block = min_block.min(parent_block);
        max_block = max_block.max(parent_block);
    }
    let result = LogicalRect {
        inline_start: min_inline,
        inline_size: max_inline - min_inline,
        block_start: min_block,
        block_size: max_block - min_block,
    };
    if [
        result.inline_start,
        result.inline_size,
        result.block_start,
        result.block_size,
    ]
    .into_iter()
    .all(f32::is_finite)
    {
        result
    } else {
        invalid_bounds()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate as shodo;
    mod fixture {
        use super::shodo;
        include!("../../../../dev/bench/examples/support/ruby_hit_fixture.rs");
    }
    thread_local! {
        pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static PATH_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn nested_hit_path_work_is_linear_and_keeps_root_to_leaf_order() {
        for depth in [4, 8, 16] {
            let (lines, _) = fixture::fixture(depth, &Default::default()).unwrap();
            let mut path = Vec::new();
            let mut line = &lines[0];
            while let Some(annotation) = line.ruby_annotations().next() {
                path.push(annotation);
                line = annotation.line();
            }
            assert_eq!(path.len(), depth);
            let mut point = body_point(line);
            for annotation in path.into_iter().rev() {
                point = parent_point(annotation, point);
            }
            point.1 += lines[0].block_offset();
            let layout = LineLayout::new(&lines);
            PATH_WRITES.with(|writes| writes.set(0));
            let hit = layout.hit_test_ruby(point.0, point.1).unwrap();
            let writes = PATH_WRITES.with(std::cell::Cell::get);
            assert!(writes <= 2 * depth, "depth={depth}: {writes} path writes");
            let expected: Vec<_> = std::iter::once(9999)
                .chain((1..depth).rev().map(|i| 300 + i as u64))
                .collect();
            assert_eq!(
                hit.path()
                    .iter()
                    .map(|a| a.container().0)
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(hit.annotation.node(), Some(crate::node::NodeId(201)));
            assert_eq!(hit.parent_line(), 0);
            assert!(matches!(
                hit.hit.origin,
                Some(crate::mapping::TextOrigin::Dom {
                    node: crate::node::NodeId(1000),
                    ..
                })
            ));
        }
    }

    #[test]
    fn nested_miss_outside_all_annotation_bounds_visits_none() {
        let mut visits = Vec::new();
        for depth in [4, 8, 12, 16] {
            let (lines, _) = fixture::fixture(depth, &Default::default()).unwrap();
            assert_eq!(fixture::actual_depth(&lines), depth);
            fixture::assert_real_glyphs(&lines);
            let layout = LineLayout::new(&lines);
            VISITS.with(|v| v.set(0));
            assert!(layout.hit_test_ruby(1_000_000.0, 1_000_000.0).is_none());
            let ruby_visits = VISITS.with(|v| v.get());
            VISITS.with(|v| v.set(0));
            assert!(!layout.hit_test(1_000_000.0, 1_000_000.0).unwrap().inside);
            visits.push((depth, ruby_visits, VISITS.with(|v| v.get())));
        }
        assert_eq!(visits, [(4, 0, 0), (8, 0, 0), (12, 0, 0), (16, 0, 0)]);
    }

    fn spread_siblings(lines: &mut [crate::Line], count: usize) {
        let seed = lines[0].extras.ruby[0].clone();
        lines[0].extras.ruby = (0..count)
            .map(|index| {
                let mut annotation = seed.clone();
                annotation.container = crate::node::NodeId(5000 + index as u64);
                annotation.transform.inline_offset = index as f32 * 100.0;
                annotation
            })
            .collect();
    }

    fn spread_block_siblings(lines: &mut [crate::Line], count: usize) {
        let seed = lines[0].extras.ruby[0].clone();
        let bits = count.trailing_zeros();
        lines[0].extras.ruby = (0..count)
            .map(|index| {
                let mut annotation = seed.clone();
                annotation.container = crate::node::NodeId(6000 + index as u64);
                let spatial_rank = index.reverse_bits() >> (usize::BITS - bits);
                annotation.transform.block_offset = spatial_rank as f32 * 100.0;
                annotation
            })
            .collect();
    }

    #[test]
    fn sparse_sibling_hit_miss_and_body_queries_visit_only_spatial_candidates() {
        for count in [16, 64, 256, 1024] {
            let (mut lines, _) = fixture::fixture(1, &Default::default()).unwrap();
            spread_siblings(&mut lines, count);
            let layout = LineLayout::new(&lines);
            let first = lines[0].ruby_annotations().next().unwrap();
            let mut point = parent_point(first, body_point(first.line()));
            point.1 += lines[0].block_offset();

            VISITS.with(|visits| visits.set(0));
            let hit = layout.hit_test_ruby(point.0, point.1).unwrap();
            assert_eq!(hit.annotation.container().0, 5000);
            assert_eq!(
                VISITS.with(|visits| visits.get()),
                1,
                "one separated annotation candidate should be tested for R={count}"
            );

            VISITS.with(|visits| visits.set(0));
            assert!(layout.hit_test_ruby(1_000_000.0, 1_000_000.0).is_none());
            assert_eq!(
                VISITS.with(|visits| visits.get()),
                0,
                "a distant miss should test no annotation for R={count}"
            );

            let body = body_point(&lines[0]);
            VISITS.with(|visits| visits.set(0));
            let result = layout.hit_test(body.0, body.1).unwrap();
            assert!(result.inside);
            assert_eq!(
                VISITS.with(|visits| visits.get()),
                0,
                "a body hit outside ruby bounds should test no annotation for R={count}"
            );
        }
    }

    #[test]
    fn sparse_block_siblings_prune_interleaved_vertical_bounds() {
        for count in [16, 64, 256, 1024] {
            let (mut lines, _) = fixture::fixture(1, &Default::default()).unwrap();
            spread_block_siblings(&mut lines, count);
            let layout = LineLayout::new(&lines);
            let first = lines[0].ruby_annotations().next().unwrap();
            let base = parent_point(first, body_point(first.line()));
            let max_node_visits = 4 * count.ilog2() as usize + 4;

            VISITS.with(|visits| visits.set(0));
            layout.reset_ruby_spatial_visits();
            let hit = layout
                .hit_test_ruby(base.0, base.1 + lines[0].block_offset())
                .unwrap();
            assert_eq!(hit.annotation.container().0, 6000);
            assert_eq!(VISITS.with(|visits| visits.get()), 1);
            assert!(
                layout.ruby_spatial_visits() <= max_node_visits,
                "a separated annotation hit should visit O(log R) tree nodes for R={count}"
            );

            let gap = count as f32 / 2.0 * 100.0 + 50.0;
            VISITS.with(|visits| visits.set(0));
            layout.reset_ruby_spatial_visits();
            assert!(
                layout
                    .hit_test_ruby(base.0, base.1 + gap + lines[0].block_offset())
                    .is_none()
            );
            assert_eq!(VISITS.with(|visits| visits.get()), 0);
            assert!(
                layout.ruby_spatial_visits() <= max_node_visits,
                "a miss in an interleaved gap should visit O(log R) tree nodes for R={count}"
            );
        }
    }

    fn body_point(line: &crate::Line) -> (f32, f32) {
        let layout = LineLayout::new(std::slice::from_ref(line));
        let caret = layout
            .caret(crate::hit::TextPosition {
                line: 0,
                offset: 0,
                affinity: crate::mapping::Affinity::Downstream,
            })
            .unwrap();
        (
            line.inline_size() / 2.0,
            caret.rect.block_start + caret.rect.block_size / 2.0,
        )
    }

    fn parent_point(a: RubyAnnotationView<'_>, point: (f32, f32)) -> (f32, f32) {
        let t = a.transform();
        (
            t.inline_inline * point.0 + t.inline_block * point.1 + t.inline_offset,
            t.block_inline * point.0 + t.block_block * point.1 + t.block_offset,
        )
    }

    #[test]
    fn protruding_nested_hit_inverts_transforms_and_keeps_outer_base_source() {
        let (mut lines, _) = fixture::fixture(2, &Default::default()).unwrap();
        // Exercise retained hit geometry independently of ruby placement policy.
        lines[0].block_offset = 37.0;
        lines[0].extras.ruby[0].transform = crate::RubyTransform {
            inline_inline: 0.0,
            inline_block: 2.0,
            block_inline: -3.0,
            block_block: 0.0,
            inline_offset: 50.0,
            block_offset: 60.0,
        };
        lines[0].extras.ruby[0].line.extras.ruby[0]
            .transform
            .inline_offset = 200.0;
        lines[0].extras.ruby[0].line.extras.ruby[0]
            .transform
            .block_offset = 300.0;
        let outer = lines[0].ruby_annotations().next().unwrap();
        let inner = outer.line().ruby_annotations().next().unwrap();
        let in_outer = parent_point(inner, body_point(inner.line()));
        let mut body = outer.line().clone();
        body.extras.ruby.clear();
        let outer_body = LineLayout::new(std::slice::from_ref(&body));
        assert!(!outer_body.hit_test(in_outer.0, in_outer.1).unwrap().inside);
        let mut point = parent_point(outer, in_outer);
        point.1 += lines[0].block_offset();
        let layout = LineLayout::new(&lines);
        let hit = layout.hit_test_ruby(point.0, point.1).unwrap();
        assert_eq!(hit.path().len(), 2);
        assert_eq!(hit.annotation.node(), inner.node());
        assert_eq!(hit.parent_line(), 0);
        assert_eq!(
            hit.hit.origin,
            Some(crate::mapping::TextOrigin::Dom {
                node: crate::node::NodeId(1000),
                offset: 0,
            })
        );
        let main = layout.hit_test(point.0, point.1).unwrap();
        assert!(main.inside);
        assert_eq!(main.position.line, 0);
        assert!(matches!(
            main.origin,
            Some(crate::mapping::TextOrigin::Dom {
                node: crate::node::NodeId(102),
                ..
            })
        ));
    }

    #[test]
    fn overlapping_hits_prefer_nested_then_last_sibling() {
        let (mut lines, _) = fixture::fixture(2, &Default::default()).unwrap();
        let outer_line = &mut lines[0].extras.ruby[0].line;
        let outer_point = body_point(outer_line);
        let inner_point = body_point(&outer_line.extras.ruby[0].line);
        outer_line.extras.ruby[0].transform.inline_offset = outer_point.0 - inner_point.0;
        outer_line.extras.ruby[0].transform.block_offset = outer_point.1 - inner_point.1;
        let outer = lines[0].ruby_annotations().next().unwrap();
        let point = parent_point(outer, outer_point);
        let layout = LineLayout::new(&lines);
        let hit = layout.hit_test_ruby(point.0, point.1).unwrap();
        assert_eq!(hit.path().len(), 2, "nested wins over its parent's body");
        let mut sibling = lines[0].extras.ruby[0].clone();
        sibling.container = crate::node::NodeId(9000);
        sibling.line.extras.ruby[0].container = crate::node::NodeId(9001);
        lines[0].extras.ruby.push(sibling);
        let layout = LineLayout::new(&lines);
        let hit = layout.hit_test_ruby(point.0, point.1).unwrap();
        assert_eq!(
            hit.path()
                .iter()
                .map(|a| a.container().0)
                .collect::<Vec<_>>(),
            [9000, 9001]
        );
        let main = layout.hit_test(point.0, point.1).unwrap();
        assert!(main.inside);
        assert!(matches!(
            main.origin,
            Some(crate::mapping::TextOrigin::Dom {
                node: crate::node::NodeId(102),
                ..
            })
        ));
    }

    #[test]
    fn hidden_and_non_finite_annotation_bounds_keep_exact_hit_behavior() {
        for offset in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (mut lines, _) = fixture::fixture(1, &Default::default()).unwrap();
            lines[0].extras.ruby[0].transform.inline_offset = offset;
            let layout = LineLayout::new(&lines);
            assert!(layout.hit_test_ruby(10.0, 10.0).is_none());
            assert!(layout.hit_test_ruby(f32::INFINITY, 10.0).is_none());
            assert!(layout.hit_test_ruby(10.0, f32::NAN).is_none());
            assert!(layout.hit_test(f32::NAN, 10.0).is_none());
            assert!(!layout.hit_test(f32::INFINITY, 10.0).unwrap().inside);
            assert!(!layout.hit_test(1_000_000.0, 1_000_000.0).unwrap().inside);
        }

        let (mut lines, _) = fixture::fixture(1, &Default::default()).unwrap();
        lines[0].extras.ruby[0].visibility = RubyVisibility::Hidden;
        let layout = LineLayout::new(&lines);
        assert!(layout.hit_test_ruby(10.0, 10.0).is_none());
        assert!(!layout.hit_test(10.0, 10.0).unwrap().inside);
    }
}

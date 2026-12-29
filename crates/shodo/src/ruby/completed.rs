//! Completed subtrees for one full candidate, including retained lines.
use super::{Descendants, RubyFragmentMeasure};
use crate::LayoutContext;
use crate::context::count;
use crate::geometry::{LayoutUnit, Saturation};
use crate::ruby::accumulate::Prefix;
use crate::ruby::geometry::Bounds;
use std::ops::Range;

/// The stack holds disjoint roots, rightmost first. Reverse structural
/// traversal finishes a contiguous run of descendants just before their
/// parent, even when clipping gives all of them the same source start.
pub(super) struct Subtree {
    units: Range<usize>,
    forward: Prefix,
    area: Bounds,
    stack: Bounds,
    content: bool,
}

impl Subtree {
    pub(super) fn push(roots: &mut Vec<Self>, fragment: &RubyFragmentMeasure) {
        let mut root = Self {
            units: fragment.units.clone(),
            forward: Prefix::leaf(fragment.adjustment),
            area: fragment.whole_area,
            stack: fragment.stack,
            content: fragment.has_content,
        };
        // Pop children left to right, so the parent precedes them in the
        // prefix. Each completed root is pushed once and popped at most once.
        while let Some(child) = roots.pop_if(|child| child.units.start < root.units.end) {
            debug_assert!(root.units.start <= child.units.start);
            root.units.end = root.units.end.max(child.units.end);
            root.forward = root.forward.then(child.forward);
            root.area = root.area.union(child.area);
            root.stack = root.stack.union(child.stack);
            root.content |= child.content;
        }
        roots.push(root);
    }
}

pub(super) struct Completed<'a> {
    pub(super) roots: &'a [Subtree],
    pub(super) fragments: &'a [RubyFragmentMeasure],
}

impl Completed<'_> {
    /// Fold whole roots in structural order. The summary operation has no
    /// side effects, so a partial root or an unsafe running sum can discard
    /// the result and replay the exact fragment sequence from the start.
    fn fold<T: Copy>(
        &self,
        range: &Range<usize>,
        cx: &mut LayoutContext,
        initial: T,
        summarize: impl Fn(T, &Subtree) -> Option<T>,
        mut visit: impl FnMut(T, &RubyFragmentMeasure) -> T,
    ) -> T {
        #[cfg(feature = "bench-counters")]
        let started = std::time::Instant::now();
        let result = self
            .summary(range, cx, initial, summarize)
            .unwrap_or_else(|| {
                // Fragments are stored in reverse structural order, including
                // equal starts. Binary search skips unrelated siblings.
                let first = self
                    .fragments
                    .partition_point(|f| f.units.start >= range.end);
                let fragments = &self.fragments[first..];
                let len = fragments.partition_point(|f| f.units.start >= range.start);
                let mut value = initial;
                for f in fragments[..len].iter().rev() {
                    count!(cx.ruby_measure_visits += 1; cx.ruby_descendant_reads += 1);
                    #[cfg(feature = "bench-counters")]
                    {
                        cx.ruby_descendant_counters.completed_fragment_reads += 1;
                    }
                    if f.units.end <= range.end {
                        value = visit(value, f);
                    }
                }
                value
            });
        #[cfg(feature = "bench-counters")]
        {
            cx.ruby_descendant_counters.completed_queries += 1;
            cx.ruby_descendant_counters.completed_elapsed_ns += started.elapsed().as_nanos() as u64;
        }
        result
    }

    fn summary<T>(
        &self,
        range: &Range<usize>,
        cx: &mut LayoutContext,
        mut value: T,
        summarize: impl Fn(T, &Subtree) -> Option<T>,
    ) -> Option<T> {
        if !cx.reuse_enabled() {
            return None;
        }
        let first = self.roots.partition_point(|r| r.units.start >= range.end);
        let roots = &self.roots[first..];
        let len = roots.partition_point(|r| r.units.end > range.start);
        for root in roots[..len].iter().rev() {
            count!(cx.ruby_measure_visits += 1; cx.ruby_descendant_reads += 1);
            if root.units.start < range.start || root.units.end > range.end {
                return None;
            }
            value = summarize(value, root)?;
        }
        Some(value)
    }
}

impl Descendants for Completed<'_> {
    fn add_adjustments(
        &self,
        range: &Range<usize>,
        width: LayoutUnit,
        cx: &mut LayoutContext,
        sat: &mut Saturation,
    ) -> LayoutUnit {
        self.fold(
            range,
            cx,
            width,
            |w, root| root.forward.fits(w).then(|| root.forward.total(w)),
            |w, fragment| w.add(fragment.adjustment, sat),
        )
    }

    fn union_areas(
        &self,
        range: &Range<usize>,
        area: Bounds,
        em: Option<Bounds>,
        cx: &mut LayoutContext,
    ) -> (Bounds, Option<Bounds>) {
        self.fold(
            range,
            cx,
            (area, em),
            |(a, e), root| Some((a.union(root.area), e.map(|b| b.union(root.stack)))),
            |(a, e), f| (a.union(f.whole_area), e.map(|b| b.union(f.stack))),
        )
    }

    fn any_content(&self, range: &Range<usize>, cx: &mut LayoutContext) -> bool {
        self.fold(
            range,
            cx,
            false,
            |any, root| Some(any || root.content),
            |any, f| any || f.has_content,
        )
    }
}

#[cfg(test)]
#[path = "tests/completed.rs"]
mod tests;

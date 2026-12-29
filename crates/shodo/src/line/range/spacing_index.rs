use super::super::spacing::spacing_level;
use super::super::spacing_summary::{RangeIndex, Summary};
use crate::paragraph::ParagraphData;
use std::ops::Range;

/// In source order, a contiguous span of untracked, zero-cost leaves
/// needs only its boundary edges and the sum of its internal gaps.
#[derive(Debug)]
pub(super) enum SpacingIndex {
    Neutral(Range<usize>, Option<crate::geometry::LayoutUnit>),
    Prefix(Range<usize>, Box<[i64]>),
    Sparse(Box<[Boundary]>),
    General(RangeIndex),
}

/// The nearest visible units at or around a source unit may
/// be separated by transparent markers or pieces of a split cluster.
#[derive(Debug)]
pub(super) struct Boundary {
    next: usize,
    prev: usize,
    cost: i64,
}

impl SpacingIndex {
    fn sparse(data: &ParagraphData) -> Option<Self> {
        let n = data.units.len();
        if data.first_line.is_some() || !(0..n).all(|i| spacing_level(data, i) == 0) {
            return None;
        }
        let mut rows = Vec::with_capacity(n);
        let mut total = Summary::default();
        let mut prev = n;
        for i in 0..n {
            let unit = data.spacing_summaries.get(i);
            if unit.first.is_some() && unit.last.is_some() {
                if unit.before
                    || unit.after
                    || unit.hang_before
                    || unit.hang_after
                    || unit.autospace_before
                    || unit.autospace_after
                {
                    return None;
                }
                total = total.join(unit, Some(data));
                prev = i;
            } else if unit != Summary::default() {
                return None;
            }
            rows.push(Boundary {
                next: n,
                prev,
                cost: total.cost,
            });
        }
        let mut next = n;
        for (i, row) in rows.iter_mut().enumerate().rev() {
            if row.prev == i {
                next = i;
            }
            row.next = next;
        }
        Some(Self::Sparse(rows.into_boxed_slice()))
    }

    pub(super) fn new(data: &ParagraphData) -> Self {
        if data.first_line.is_none()
            && let Some(span) = data.spacing_summaries.neutral_span()
            && (0..data.units.len()).all(|i| spacing_level(data, i) == 0)
        {
            if !data.needs_spacing || span.is_empty() {
                return Self::Neutral(span, None);
            }
            // Each leaf has both edges and no flags. Joining it adds only
            // the gap from its immediate predecessor. Store the cumulative
            // cost through each leaf so subtraction excludes the incoming
            // gap to the first leaf of a query, even for a one-leaf range.
            let mut costs = Vec::with_capacity(span.len());
            let mut total = Summary::default();
            for i in span.clone() {
                total = total.join(data.spacing_summaries.get(i), Some(data));
                costs.push(total.cost);
            }
            return Self::Prefix(span, costs.into_boxed_slice());
        }
        if let Some(index) = Self::sparse(data) {
            return index;
        }
        Self::General(RangeIndex::new(
            (0..data.units.len()).map(|i| (spacing_level(data, i), data.spacing_summaries.get(i))),
            Some(data),
        ))
    }

    pub(super) fn summary(
        &self,
        data: &ParagraphData,
        range: Range<usize>,
        replacement: Option<(usize, Summary)>,
    ) -> Summary {
        let span = match self {
            Self::General(index) => return index.query_replace(range, replacement, Some(data)),
            Self::Neutral(span, _) | Self::Prefix(span, _) => span.clone(),
            Self::Sparse(rows) => 0..rows.len(),
        };
        let read = |start: usize, end: usize| {
            let start = start.max(span.start);
            let end = end.min(span.end);
            if start >= end {
                return Summary::default();
            }
            if let Self::Sparse(rows) = self {
                let first = rows[start].next;
                if first >= end {
                    return Summary::default();
                }
                let last = rows[end - 1].prev;
                let mut summary = data.spacing_summaries.get(first);
                summary.last = data.spacing_summaries.get(last).last;
                // Subtract through the first unit to remove its incoming gap,
                // then retain that unit's own cost, including internal gaps.
                summary.cost += rows[last].cost - rows[first].cost;
                return summary;
            }
            Summary {
                cost: match self {
                    Self::Prefix(_, costs) => {
                        costs[end - 1 - span.start] - costs[start - span.start]
                    }
                    _ => 0,
                },
                first: data.spacing_summaries.get(start).first,
                last: data.spacing_summaries.get(end - 1).last,
                ..Default::default()
            }
        };
        // A discretionary glyph may carry its own spacing. Preserve both
        // joins even when it replaces an otherwise empty boundary marker.
        if let Some((at, leaf)) = replacement.filter(|(at, _)| range.contains(at)) {
            return read(range.start, at)
                .join(leaf, Some(data))
                .join(read(at + 1, range.end), Some(data));
        }
        read(range.start, range.end)
    }

    #[cfg(test)]
    pub(super) fn take_visits(&self) -> usize {
        match self {
            Self::Neutral(..) | Self::Prefix(..) | Self::Sparse(_) => 0,
            Self::General(index) => index.take_visits(),
        }
    }
}

#[cfg(test)]
mod tests;

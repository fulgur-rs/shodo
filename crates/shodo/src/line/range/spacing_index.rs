use super::super::spacing::spacing_level;
use super::super::spacing_summary::{RangeIndex, Summary};
use crate::paragraph::ParagraphData;
use std::ops::Range;

/// In source order, a contiguous span of untracked, zero-cost leaves
/// needs only its boundary edges and the sum of its internal gaps.
#[derive(Debug)]
pub(super) enum SpacingIndex {
    Neutral(Range<usize>),
    Prefix(Range<usize>, Box<[i64]>),
    General(RangeIndex),
}

impl SpacingIndex {
    pub(super) fn new(data: &ParagraphData) -> Self {
        if data.first_line.is_none()
            && let Some(span) = data.spacing_summaries.neutral_span()
            && (0..data.units.len()).all(|i| spacing_level(data, i) == 0)
        {
            if !data.needs_spacing || span.is_empty() {
                return Self::Neutral(span);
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
            Self::Neutral(span) | Self::Prefix(span, _) => span,
        };
        let read = |start: usize, end: usize| {
            let start = start.max(span.start);
            let end = end.min(span.end);
            if start >= end {
                return Summary::default();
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
            Self::Neutral(_) | Self::Prefix(..) => 0,
            Self::General(index) => index.take_visits(),
        }
    }
}

#[cfg(test)]
mod tests;

use super::super::spacing::spacing_level;
use super::super::spacing_summary::{RangeIndex, Summary};
use crate::paragraph::ParagraphData;
use std::ops::Range;

/// Paragraph queries can borrow their boundary edges directly when source
/// order is visual order and every interior spacing contribution is zero.
#[derive(Debug)]
pub(super) enum SpacingIndex {
    Neutral(Range<usize>),
    General(RangeIndex),
}

impl SpacingIndex {
    pub(super) fn new(data: &ParagraphData) -> Self {
        if !data.needs_spacing
            && data.first_line.is_none()
            && let Some(span) = data.spacing_summaries.neutral_span()
            && (0..data.units.len()).all(|i| spacing_level(data, i) == 0)
        {
            return Self::Neutral(span);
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
            Self::Neutral(span) => span,
        };
        let read = |start: usize, end: usize| {
            let start = start.max(span.start);
            let end = end.min(span.end);
            if start >= end {
                return Summary::default();
            }
            Summary {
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
            Self::Neutral(_) => 0,
            Self::General(index) => index.take_visits(),
        }
    }
}

#[cfg(test)]
mod tests;

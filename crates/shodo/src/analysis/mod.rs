//! Text analysis: white-space processing and the data line breaking uses.

pub(crate) mod bidi;
pub(crate) mod breaks;
pub(crate) mod combine;
pub(crate) mod first_letter;
pub(crate) mod itemize;
pub(crate) mod phrase;
mod transform;
mod transform_context;
pub(crate) mod units;
pub(crate) mod whitespace;
mod whitespace_context;
mod width;

use std::ops::Range;

use crate::node::{InlineEdges, NodeId, OutOfFlowKind};

#[cfg(test)]
pub(crate) use transform::transform;
pub(crate) use transform::transform_input;
#[cfg(test)]
pub(crate) use whitespace::process;

/// An item of the processed paragraph. `text` indexes the processed text.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) kind: ItemKind,
    pub(crate) text: Range<u32>,
    pub(crate) style: u32,
    pub(crate) node: Option<NodeId>,
    /// A forced break supplied with its own style instead of its container's.
    pub(crate) own_break_style: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum ItemKind {
    RubyBoundary {
        ruby: u32,
        boundary: crate::ruby::builder::Boundary,
    },
    Text,
    OpenInline {
        edges: InlineEdges,
        /// Inline sides with a percentage edge, as
        /// [`crate::node::InlineEdgePercents::inline_sides`] bits.
        percent_sides: u8,
    },
    CloseInline,
    Atomic {
        // Retained for atomic decoration output when real box painting is wired.
        #[allow(dead_code)]
        edges: InlineEdges,
        parent_style: u32,
    },
    OutOfFlow {
        kind: OutOfFlowKind,
    },
    BlockInInline {
        /// The style whose strut replaces the root inline box's strut on the
        /// lines after this box, or `None` for the root's own.
        strut: Option<u32>,
        /// The box's own lines follow as lines of the paragraph.
        holds_lines: bool,
    },
    ForcedBreak,
    Tab,
    BidiControl,
}

pub(crate) mod scripts;

pub(crate) mod language;

#[cfg(test)]
pub(crate) fn reset_analysis_producers() {
    whitespace_context::reset_flag_generations();
    transform_context::CONTEXT_CALLS.with(|n| n.set(0));
    breaks::SOURCE_CUT_PASSES.with(|n| n.set(0));
    combine::PREPARE_PASSES.with(|n| n.set(0));
}

#[cfg(test)]
pub(crate) fn analysis_producers() -> (usize, usize, usize, usize) {
    (
        whitespace_context::flag_generations(),
        transform_context::CONTEXT_CALLS.with(std::cell::Cell::get),
        breaks::SOURCE_CUT_PASSES.with(std::cell::Cell::get),
        combine::PREPARE_PASSES.with(std::cell::Cell::get),
    )
}

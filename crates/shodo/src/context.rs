//! Per-thread layout state.

use crate::limits::{Warning, WarningSink};

/// Optional counts for the ruby descendant benchmark probes.
#[cfg(feature = "bench-counters")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RubyDescendantCounters {
    pub completed_queries: usize,
    pub completed_fragment_reads: usize,
    pub completed_elapsed_ns: u64,
    pub tree_queries: usize,
    pub tree_fallback_fragment_reads: usize,
    pub tree_elapsed_ns: u64,
}

/// Test-only counter updates. Discard the entire update outside tests,
/// including amounts that call test-only index instrumentation. A wildcard binding
/// marks the receiver as used without moving or borrowing it.
macro_rules! count {
    ($receiver:ident.$($update:tt)+) => {{
        #[cfg(test)]
        { $receiver.$($update)+ }
        #[cfg(not(test))]
        { let _ = $receiver; }
    }};
}
pub(crate) use count;

/// Scratch state for layout. Create one per thread and reuse it; it is
/// `Send` but not meant to be shared.
#[derive(Debug, Default)]
pub struct LayoutContext {
    pub(crate) warnings: WarningSink,
    pub(crate) plans: crate::shape::cache::PlanCache,
    pub(crate) scratch: Option<harfrust::Buffer>,
    pub(crate) scratch_bytes: usize,
    // A context is moved between threads, never concurrently shared.
    _not_sync: std::marker::PhantomData<std::cell::Cell<()>>,
    pub(crate) partial: Option<crate::line::cache::PartialLine>,
    pub(crate) completed: Option<Box<crate::line::completed::CompletedLine>>,
    pub(crate) ruby_ranges: crate::line::range::RangeCache,
    pub(crate) edge_shapes: crate::line::windows::EdgeShapeCache,
    /// Prepared font instances shared by paragraphs and line-edge windows.
    pub(crate) window_instances: crate::shape::WindowInstances,
    pub(crate) punctuation_geometry: crate::line::punctuation::GeometryCache,
    #[cfg(feature = "bench-counters")]
    pub(crate) ruby_descendant_counters: RubyDescendantCounters,
    /// Bytes of edge reshape windows requested by the current `next_line` or
    /// `intrinsic_sizes` call. First-line intrinsic passes share one budget.
    pub(crate) edge_reshape_spent: u64,
    /// Reshape charges of the measurements currently being recorded for
    /// exact replay.
    pub(crate) reshape_log: crate::line::replay::ReshapeLog,
    /// Adjustment-only ruby candidates measured in the current operation.
    pub(crate) ruby_memo: crate::ruby::memo::RubyMemo,
    /// Ruby line-measurement work spent by the current operation.
    pub(crate) ruby_line_work: crate::ruby::line_work::LineWork,
    /// Style metrics of earlier paragraphs, reused while their font
    /// collection is unchanged.
    pub(crate) style_metrics: crate::line::font_metrics::StyleMetricsMemo,
    /// The style and limits of the paragraph built last, shared with the
    /// next paragraph that is given the same ones.
    pub(crate) paragraph_inputs: crate::paragraph::SharedInputs,
    pub(crate) compact: crate::paragraph::compact::Scratch,
    /// Admit every ruby probe: tests that sweep every range of a paragraph
    /// in one operation (not a layout call) check reuse exactness alone.
    #[cfg(test)]
    pub(crate) ruby_line_work_disabled: bool,
    /// The ruby line-measurement work state of every operation that charged
    /// any, as it was when the next one began.
    #[cfg(test)]
    pub(crate) ruby_line_work_log: Vec<crate::ruby::line_work::LineWork>,
    #[cfg(test)]
    pub(crate) cache_visits: usize,
    /// Deep copies made to retain a raw line scan for a later retry.
    #[cfg(test)]
    pub(crate) raw_scan_clones: usize,
    #[cfg(test)]
    pub(crate) cache_prepare_visits: usize,
    #[cfg(test)]
    pub(crate) float_search_visits: usize,
    #[cfg(test)]
    pub(crate) ruby_measure_visits: usize,
    #[cfg(test)]
    pub(crate) ruby_lane_visits: usize,
    #[cfg(test)]
    pub(crate) ruby_column_visits: usize,
    /// Measure every ruby candidate in full: the reference path that each
    /// reuse path must match exactly.
    #[cfg(test)]
    pub(crate) ruby_reference: bool,
    /// Make the next `PartialLine::index` fail after its probes.
    #[cfg(test)]
    pub(crate) fail_next_index: bool,
    /// `PartialLine::index` failures handled by a fresh scan.
    #[cfg(test)]
    pub(crate) index_failures: usize,
    /// Containers re-applied or visited by `ruby::memo::advance` walks.
    #[cfg(test)]
    pub(crate) ruby_walk_steps: u64,
    /// Units of immutable width tables prepared during paragraph finalization.
    #[cfg(test)]
    pub(crate) ruby_range_build_units: usize,
    /// Units advanced by a selected-width cursor, including caller atomics.
    #[cfg(test)]
    pub(crate) width_unit_visits: usize,
    /// Calls of `line::range::width` (ruby range widths).
    #[cfg(test)]
    pub(crate) ruby_width_calls: usize,
    /// Calls of `line::metric_index::scalar::measure`.
    #[cfg(test)]
    pub(crate) ruby_scalar_calls: usize,
    /// Styled-break eligibility decisions made by the metric index.
    #[cfg(test)]
    pub(crate) ruby_break_credit_queries: usize,
    /// Selected line profiles measured by `metric_index::content_shared`.
    #[cfg(test)]
    pub(crate) ruby_profile_selects: usize,
    /// `line::replay::replay` calls refused by the gate (not counting
    /// measurements that never recorded effects because they warned).
    #[cfg(test)]
    pub(crate) ruby_replay_refusals: usize,
    /// Ruby candidate cores answered from `ruby_memo`.
    #[cfg(test)]
    pub(crate) ruby_memo_hits: usize,
    /// Containers measured by `ruby::measure::measure_one`.
    #[cfg(test)]
    pub(crate) ruby_container_measures: usize,
    /// Mismatches between live measurements and reused accumulator entries.
    #[cfg(test)]
    pub(crate) ruby_oracle_misses: Vec<String>,
    /// Containers answered by an accumulator segment replay.
    #[cfg(test)]
    pub(crate) ruby_replayed_containers: usize,
    /// Accumulator dirty marks by reason (`ruby::accumulate::Dirty`).
    #[cfg(test)]
    pub(crate) ruby_dirty: [usize; 7],
    /// Accumulators reset at the end of a step that could not keep them.
    #[cfg(test)]
    pub(crate) ruby_accumulator_resets: usize,
    /// Use the per-through memo without the accumulator.
    #[cfg(test)]
    pub(crate) ruby_accumulate_disabled: bool,
    /// Measure clean accumulator positions live and compare them with
    /// their stored entries.
    #[cfg(test)]
    pub(crate) ruby_accumulate_verify: bool,
    /// Override of `ruby::accumulate::MAX_CONTAINERS`.
    #[cfg(test)]
    pub(crate) ruby_accumulate_cap: Option<usize>,
    /// Live comparisons of clean entries that would otherwise be reused.
    #[cfg(test)]
    pub(crate) ruby_oracle_checks: usize,
    /// Accumulator replays whose saturation guard failed, so the run's
    /// adjustments were added one at a time.
    #[cfg(test)]
    pub(crate) ruby_sequential_replays: usize,
    /// Accumulator replays of a run with more profile calls than positions
    /// while the step's profile charged reshape bytes (the `m > 1` case of
    /// the detached profile contract).
    #[cfg(test)]
    pub(crate) ruby_repeated_profile_replays: usize,
    /// Reads of completed descendants by an enclosing container: one per
    /// read the accumulator's segment tree answers, one per position or
    /// fragment iterated otherwise (its fallback loop, and the reference
    /// path's `measure::Completed`). Counted apart from general visits.
    #[cfg(test)]
    pub(crate) ruby_descendant_reads: usize,
    /// Detached profile measurements (`metric_index::content_shared`) that
    /// warned, so the step kept no fixed profile.
    #[cfg(test)]
    pub(crate) ruby_profile_warnings: usize,
}

impl LayoutContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drains warnings from measurement and line layout across all paragraphs
    /// processed with this context since the last call. Call after each
    /// operation to keep diagnostics separate. Build warnings are available
    /// through [`crate::Paragraph::warnings`].
    pub fn take_warnings(&mut self) -> Vec<Warning> {
        self.warnings.take()
    }

    #[cfg(feature = "bench-counters")]
    pub fn reset_ruby_descendant_counters(&mut self) {
        self.ruby_descendant_counters = RubyDescendantCounters::default();
    }

    #[cfg(feature = "bench-counters")]
    pub fn ruby_descendant_counters(&self) -> RubyDescendantCounters {
        self.ruby_descendant_counters
    }

    /// Start one `next_line` or `intrinsic_sizes` operation: reset the edge
    /// reshape budget, the ruby line-measurement work and every
    /// per-operation reuse state bounded by them.
    pub(crate) fn begin_reshape_operation(&mut self) {
        self.edge_reshape_spent = 0;
        self.reshape_log.clear();
        self.ruby_memo.clear();
        #[cfg(test)]
        if self.ruby_line_work != Default::default() {
            self.ruby_line_work_log.push(self.ruby_line_work.clone());
        }
        self.ruby_line_work.clear();
    }

    /// Whether measurements may be reused within an operation. Tests switch
    /// reuse off to obtain the reference path.
    pub(crate) fn reuse_enabled(&self) -> bool {
        #[cfg(test)]
        {
            !self.ruby_reference
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    /// Whether adjustment-only candidates may use the container accumulator
    /// (`ruby::accumulate`). Tests switch it off to obtain the through-memo
    /// path alone.
    pub(crate) fn accumulate_enabled(&self) -> bool {
        #[cfg(test)]
        {
            self.reuse_enabled() && !self.ruby_accumulate_disabled
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    /// Drops scratch that exceeds the current shaping window's conservative cap.
    pub(crate) fn bound_shaping_scratch(&mut self, limits: &crate::limits::Limits) {
        if let Some(bytes) = limits.max_shaping_run_bytes {
            let cap = usize::try_from(bytes)
                .unwrap_or(usize::MAX)
                .max(1)
                .saturating_mul(128);
            if self.scratch_bytes > cap {
                self.scratch = None;
                self.scratch_bytes = 0;
            }
        }
    }

    /// Releases shaping plans and bounds the combined accounted storage of
    /// shaping scratch and partial-line buffers by `bytes`. Context-owned ruby
    /// scalar, metric and neighbor indexes are released on every explicit
    /// shrink, as are cached instances, punctuation geometry and line-edge windows.
    /// Immutable width tables belong to retained paragraphs and remain with
    /// those owners; shrinking releases only context-owned scalar width state.
    /// Every explicit shrink also drops completed rejected lines and the
    /// context's cached references to paragraph styles and limits.
    /// `shrink_to(0)` also releases any partial line's paragraph reference.
    pub fn shrink_to(&mut self, bytes: usize) {
        // Harfrust does not expose a plan's heap size; dropping the bounded
        // cache conservatively releases all of it on an explicit shrink.
        self.plans.clear();
        // A rejected completed line can prolong shared paragraph/font owners.
        // Release it conservatively on any explicit shrink.
        self.completed = None;
        self.paragraph_inputs = Default::default();
        self.compact = Default::default();
        self.ruby_ranges = Default::default();
        self.ruby_memo = Default::default();
        self.edge_shapes.clear();
        self.window_instances.clear();
        self.punctuation_geometry = Default::default();
        if bytes == 0 || self.scratch_bytes > bytes {
            self.scratch = None;
            self.scratch_bytes = 0;
        }
        let remaining = bytes.saturating_sub(self.scratch_bytes);
        if self.partial.as_ref().is_some_and(|p| p.bytes() > remaining) {
            self.partial = None;
        }
    }
}

#[cfg(test)]
mod tests;

//! Associative visual boundary costs and an online UAX #9 level stack.
//! A candidate folds at most 127 frames (implicit levels 0–126); it never
//! reorders its whole prefix.
use crate::geometry::{LayoutUnit, Saturation};
use crate::paragraph::ParagraphData;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Text,
    Cursive,
    Atomic,
    Barrier,
}

/// Marks an edge with no punctuation entry (a marker, atomic or barrier).
const NO_PUNCTUATION: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Edge {
    pub(super) tracking: i32,
    pub(super) kind: Kind,
    pub(super) unit: u32,
    pub(super) box_node: u32,
    pub(super) class: super::autospace::Class,
    /// Index into `ParagraphData::punctuation`. Edges are copied on every
    /// join, so they refer to the entry instead of carrying a 28-byte copy.
    pub(super) punct: u32,
}

impl Default for Edge {
    fn default() -> Self {
        Self {
            tracking: 0,
            kind: Kind::default(),
            unit: 0,
            box_node: 0,
            class: Default::default(),
            punct: NO_PUNCTUATION,
        }
    }
}

impl Edge {
    pub(super) fn punctuation(&self, data: &ParagraphData) -> super::punctuation::Punctuation {
        // An edge is always resolved against the data whose units produced it;
        // the default below is for edges that have no entry, not for a
        // mismatched paragraph.
        debug_assert!(
            self.punct == NO_PUNCTUATION || (self.punct as usize) < data.punctuation.len(),
            "punctuation index {} outside {} entries",
            self.punct,
            data.punctuation.len()
        );
        data.punctuation
            .get(self.punct as usize)
            .copied()
            .unwrap_or_default()
    }
}

pub(super) fn allowed(a: Edge, b: Edge) -> bool {
    !(a.kind == Kind::Barrier
        || b.kind == Kind::Barrier
        || a.kind == b.kind && matches!(a.kind, Kind::Cursive | Kind::Atomic))
}

pub(super) fn gap(a: Edge, b: Edge) -> i64 {
    if !allowed(a, b) {
        0
    } else {
        (i64::from(a.tracking) + i64::from(b.tracking)) / 2
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(super) first: Option<Edge>,
    pub(super) last: Option<Edge>,
    pub(super) cost: i64,
    pub(super) before: bool,
    pub(super) after: bool,
    pub(super) hang_before: bool,
    pub(super) hang_after: bool,
    /// A U+200B before (after) the edges separates them from the preceding
    /// (following) unit for text-autospace only. Tracking and punctuation
    /// spacing still see the neighboring edges as adjacent.
    pub(super) autospace_before: bool,
    pub(super) autospace_after: bool,
}

impl Summary {
    pub(super) fn leaf(edge: Edge, data: Option<&ParagraphData>) -> Self {
        let (left, right) = data.map_or((LayoutUnit::ZERO, LayoutUnit::ZERO), |d| {
            edge.punctuation(d).own_blanks()
        });
        Self {
            first: Some(edge),
            last: Some(edge),
            cost: -i64::from(left.raw()) - i64::from(right.raw()),
            before: false,
            after: false,
            hang_before: false,
            hang_after: false,
            autospace_before: false,
            autospace_after: false,
        }
    }

    pub(super) fn barrier() -> Self {
        Self {
            before: true,
            after: true,
            hang_before: true,
            hang_after: true,
            ..Default::default()
        }
    }

    pub(super) fn join(self, other: Self, data: Option<&ParagraphData>) -> Self {
        let boundary = |d: &ParagraphData, a: Edge, b: Edge| {
            let blocked = self.after || other.before;
            let (right, left) = super::punctuation::boundary(d, a, b, blocked);
            let autospace_blocked = blocked || self.autospace_after || other.autospace_before;
            super::autospace::gap(d, a, b, autospace_blocked)
                - i64::from(right.raw())
                - i64::from(left.raw())
        };
        let open_start = self.first.is_none();
        let open_end = other.last.is_none();
        Self {
            first: self.first.or(other.first),
            last: other.last.or(self.last),
            cost: self.cost
                + other.cost
                + self.last.zip(other.first).map_or(0, |(a, b)| {
                    gap(a, b)
                        + data.map_or(0, |d| {
                            // Without spacing, `spacing::needed` has checked
                            // that no unit edge has an ideograph class or a
                            // punctuation blank that a pair could use, and
                            // that there are no autospace spaces, so the
                            // boundary term is zero. That holds only for edges
                            // of `d` itself: intrinsic sizing carries a cursor
                            // from the first-line dataset into the normal one,
                            // so a paragraph with a first line keeps the term.
                            if d.needs_spacing || d.first_line.is_some() {
                                boundary(d, a, b)
                            } else {
                                debug_assert_eq!(boundary(d, a, b), 0);
                                0
                            }
                        })
                }),
            // A side's flags pass through a part without an edge on it.
            before: self.before || open_start && other.before,
            after: other.after || open_end && self.after,
            hang_before: self.hang_before || open_start && other.hang_before,
            hang_after: other.hang_after || open_end && self.hang_after,
            autospace_before: self.autospace_before || open_start && other.autospace_before,
            autospace_after: other.autospace_after || open_end && self.autospace_after,
        }
    }

    fn reverse(self) -> Self {
        Self {
            first: self.last,
            last: self.first,
            before: self.after,
            after: self.before,
            hang_before: self.hang_after,
            hang_after: self.hang_before,
            autospace_before: self.autospace_after,
            autospace_after: self.autospace_before,
            ..self
        }
    }

    pub(super) fn width(self, sat: &mut Saturation) -> LayoutUnit {
        raw(self.cost, sat)
    }
}

pub(super) fn raw(value: i64, sat: &mut Saturation) -> LayoutUnit {
    let clamped = value.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    if clamped != value {
        sat.saturated += 1;
    }
    LayoutUnit::from_raw(clamped as i32)
}

#[derive(Clone, Copy, Debug)]
struct Frame {
    level: u8,
    summary: Summary,
}

#[derive(Clone)]
pub(super) struct Cursor<'a> {
    // The stack always has a current frame. Only deeper embeddings
    // need storage for the suspended outer frames.
    current: Frame,
    outer: Vec<Frame>,
    // Retain the immutable context borrow so pointer identity cannot be reused
    // or the context mutated while a cached result may still be read.
    cached: std::cell::Cell<Option<(Option<&'a ParagraphData>, Summary)>>,
    #[cfg(test)]
    visits: std::cell::Cell<usize>,
}

impl Default for Cursor<'_> {
    fn default() -> Self {
        Self {
            current: Frame {
                level: 0,
                summary: Summary::default(),
            },
            outer: Vec::new(),
            cached: std::cell::Cell::new(None),
            #[cfg(test)]
            visits: std::cell::Cell::new(0),
        }
    }
}

impl std::fmt::Debug for Cursor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut result = f.debug_struct("Cursor");
        result
            .field("outer", &self.outer)
            .field("current", &self.current);
        #[cfg(test)]
        result.field("visits", &self.visits);
        result.finish()
    }
}

impl<'a> Cursor<'a> {
    fn append(frame: &mut Frame, summary: Summary, data: Option<&ParagraphData>) {
        frame.summary = if frame.level.is_multiple_of(2) {
            frame.summary.join(summary, data)
        } else {
            summary.join(frame.summary, data)
        };
    }

    /// Append one zero-cost, zero-tracking leaf without expanding a Summary
    /// or joining/revising the embedding stack. The caller has proved that
    /// its paragraph needs no boundary spacing and has no first-line dataset.
    /// Level changes and a nonzero prior cost/tracking fall back.
    pub(super) fn push_neutral_leaf(&mut self, level: u8, edge: Edge) -> bool {
        let frame = &mut self.current;
        if frame.level != level {
            return false;
        }
        let summary = &mut frame.summary;
        let adjacent = if level.is_multiple_of(2) {
            summary.last
        } else {
            summary.first
        };
        if summary.cost != 0 || adjacent.is_some_and(|previous| previous.tracking != 0) {
            return false;
        }
        debug_assert_eq!(edge.tracking, 0);
        self.cached.set(None);
        if level.is_multiple_of(2) {
            if summary.first.is_none() {
                summary.first = Some(edge);
            }
            summary.last = Some(edge);
            summary.after = false;
            summary.hang_after = false;
            summary.autospace_after = false;
        } else {
            summary.first = Some(edge);
            if summary.last.is_none() {
                summary.last = Some(edge);
            }
            summary.before = false;
            summary.hang_before = false;
            summary.autospace_before = false;
        }
        true
    }

    pub(super) fn push(&mut self, level: u8, summary: Summary, data: Option<&ParagraphData>) {
        // A transparent marker can open or close embedding levels, but
        // folding those frames in the same context gives the same result.
        // Keep the levels for later text and reuse the current summary.
        let empty = summary == Summary::default();
        if !empty || self.cached_for(data).is_none() {
            self.cached.set(None);
        }
        #[cfg(test)]
        self.visits.set(self.visits.get() + 1);
        let mut carry = None;
        while self.current.level > level {
            #[cfg(test)]
            self.visits.set(self.visits.get() + 1);
            let parent = self.outer.pop().expect("level zero cannot be popped");
            let mut popped = std::mem::replace(&mut self.current, parent);
            if let Some(summary) = carry {
                Self::append(&mut popped, summary, data);
            }
            carry = Some(popped.summary);
        }
        if self.current.level < level {
            self.outer.push(self.current);
            self.current = Frame {
                level,
                summary: Summary::default(),
            };
        }
        let frame = &mut self.current;
        if let Some(summary) = carry {
            Self::append(frame, summary, data);
        }
        if !empty {
            Self::append(
                frame,
                if level.is_multiple_of(2) {
                    summary
                } else {
                    summary.reverse()
                },
                data,
            );
        }
    }

    fn cached_for(&self, data: Option<&ParagraphData>) -> Option<Summary> {
        let (cached_data, value) = self.cached.get()?;
        match (cached_data, data) {
            (None, None) => Some(value),
            (Some(a), Some(b)) if std::ptr::eq(a, b) => Some(value),
            _ => None,
        }
    }

    pub(super) fn summary(&self, data: Option<&'a ParagraphData>) -> Summary {
        if let Some(value) = self.cached_for(data) {
            return value;
        }
        // Folding the innermost frame into an empty carry returns that
        // frame's summary unchanged (for either direction), so start from it.
        // The common single-level paragraph then needs no joins at all.
        #[cfg(test)]
        self.visits.set(self.visits.get() + 1);
        let mut carry = self.current.summary;
        for frame in self.outer.iter().rev() {
            #[cfg(test)]
            self.visits.set(self.visits.get() + 1);
            let mut frame = *frame;
            Self::append(&mut frame, carry, data);
            carry = frame.summary;
        }
        self.cached.set(Some((data, carry)));
        carry
    }
}

/// A balanced range index inside each UAX #9 embedding group. Internal nodes
/// retain the exact same associative visual boundary costs as Cursor. Clipping
/// a range preserves embedding groups and never scans its complete prefix.
#[derive(Debug, Default)]
pub(super) struct RangeIndex {
    nodes: Vec<RangeNode>,
    /// Span from the first through the last non-identity leaf. Empty markers
    /// still participate in bidi grouping and can receive a replacement.
    active: std::ops::Range<usize>,
    #[cfg(test)]
    visits: std::sync::atomic::AtomicUsize,
}

#[derive(Debug)]
struct RangeNode {
    range: std::ops::Range<usize>,
    summary: Summary,
    children: Option<(usize, usize)>,
    reversed: bool,
}

impl RangeIndex {
    pub(super) fn new(
        values: impl Iterator<Item = (u8, Summary)>,
        data: Option<&ParagraphData>,
    ) -> Self {
        Self::with_units(
            values
                .enumerate()
                .map(|(i, (level, summary))| (i, level, summary)),
            data,
        )
    }

    fn with_units(
        values: impl Iterator<Item = (usize, u8, Summary)>,
        data: Option<&ParagraphData>,
    ) -> Self {
        struct Group {
            level: u8,
            children: Vec<usize>,
        }
        let mut result = Self::default();
        let mut groups = vec![Group {
            level: 0,
            children: Vec::new(),
        }];
        for (i, level, summary) in values {
            if summary != Summary::default() {
                if result.active.is_empty() {
                    result.active.start = i;
                }
                result.active.end = i + 1;
            }
            let mut carry = None;
            while groups.last().unwrap().level > level {
                let mut group = groups.pop().unwrap();
                if let Some(node) = carry {
                    group.children.push(node);
                }
                carry = result.balance(&group.children, group.level % 2 == 1, data);
            }
            if groups.last().unwrap().level < level {
                groups.push(Group {
                    level,
                    children: Vec::new(),
                });
            }
            let group = groups.last_mut().unwrap();
            if let Some(node) = carry {
                group.children.push(node);
            }
            let node = result.nodes.len();
            result.nodes.push(RangeNode {
                range: i..i + 1,
                summary: if level % 2 == 1 {
                    summary.reverse()
                } else {
                    summary
                },
                children: None,
                reversed: level % 2 == 1,
            });
            group.children.push(node);
        }
        let mut carry = None;
        while let Some(mut group) = groups.pop() {
            if let Some(node) = carry {
                group.children.push(node);
            }
            carry = result.balance(&group.children, group.level % 2 == 1, data);
        }
        debug_assert_eq!(carry, result.root());
        crate::paragraph::trim(&mut result.nodes);
        result
    }

    // Each group emits its parent last. A singleton reuses its only child,
    // which is already the last node. No separate root slot is needed.
    fn root(&self) -> Option<usize> {
        self.nodes.len().checked_sub(1)
    }

    fn balance(
        &mut self,
        children: &[usize],
        reversed: bool,
        data: Option<&ParagraphData>,
    ) -> Option<usize> {
        if children.is_empty() {
            return None;
        }
        if children.len() == 1 {
            return Some(children[0]);
        }
        let half = children.len() / 2;
        let left = self.balance(&children[..half], reversed, data).unwrap();
        let right = self.balance(&children[half..], reversed, data).unwrap();
        let summary = if reversed {
            self.nodes[right]
                .summary
                .join(self.nodes[left].summary, data)
        } else {
            self.nodes[left]
                .summary
                .join(self.nodes[right].summary, data)
        };
        let range = self.nodes[left].range.start..self.nodes[right].range.end;
        let node = self.nodes.len();
        self.nodes.push(RangeNode {
            range,
            summary,
            children: Some((left, right)),
            reversed,
        });
        Some(node)
    }

    pub(super) fn query(
        &self,
        range: std::ops::Range<usize>,
        data: Option<&ParagraphData>,
    ) -> Summary {
        self.query_replace(range, None, data)
    }

    /// Replace one source leaf for an accepted discretionary glyph. Only the
    /// leaf's path and the selected range edges are visited; other nodes reuse
    /// their exact visual summaries.
    pub(super) fn query_replace(
        &self,
        range: std::ops::Range<usize>,
        replacement: Option<(usize, Summary)>,
        data: Option<&ParagraphData>,
    ) -> Summary {
        let Some(root) = self.root() else {
            return Summary::default();
        };
        // Nested ruby bases can add many embedding groups around the same
        // text. Clipping only identity leaves preserves the visual summary.
        // A replacement may turn one of those leaves into a visible glyph.
        if replacement.is_none() {
            if range.end <= self.active.start || self.active.end <= range.start {
                return Summary::default();
            }
            if range.start <= self.active.start && self.active.end <= range.end {
                return self.nodes[root].summary;
            }
        }
        self.query_node(root, &range, replacement, data)
    }

    #[cfg(test)]
    pub(super) fn take_visits(&self) -> usize {
        self.visits.swap(0, std::sync::atomic::Ordering::Relaxed)
    }

    fn query_node(
        &self,
        mut i: usize,
        range: &std::ops::Range<usize>,
        replacement: Option<(usize, Summary)>,
        data: Option<&ParagraphData>,
    ) -> Summary {
        loop {
            #[cfg(test)]
            {
                self.visits
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let node = &self.nodes[i];
            if range.start >= node.range.end || range.end <= node.range.start {
                return Summary::default();
            }
            if range.start <= node.range.start
                && node.range.end <= range.end
                && replacement.is_none_or(|(at, _)| !node.range.contains(&at))
            {
                return node.summary;
            }
            let Some((a, b)) = node.children else {
                return replacement
                    .filter(|(at, _)| node.range.contains(at))
                    .map_or(node.summary, |(_, summary)| {
                        if node.reversed {
                            summary.reverse()
                        } else {
                            summary
                        }
                    });
            };
            // Children are ordered by source position even in reversed groups.
            // A disjoint child contributes the identity summary. Keep the overlap
            // check above because rendered units can leave gaps in source indices.
            let split = self.nodes[a].range.end;
            if range.end <= split {
                i = a;
                continue;
            }
            if range.start >= split {
                i = b;
                continue;
            }
            let left = self.query_node(a, range, replacement, data);
            let right = self.query_node(b, range, replacement, data);
            return if node.reversed {
                right.join(left, data)
            } else {
                left.join(right, data)
            };
        }
    }
}

/// Indexed visual events around a source-contiguous isolated ruby fragment.
/// The embedding tree preserves the actual UAX #9 order of clipped ranges.
#[derive(Debug)]
pub(crate) struct VisualNeighbors(RangeIndex);

#[derive(Default)]
struct Neighbors {
    first: Option<u32>,
    last: Option<u32>,
    target: bool,
    before: Option<u32>,
    after: Option<u32>,
}
impl Neighbors {
    fn join(self, other: Self) -> Self {
        let before = if self.target {
            self.before
        } else if other.target {
            other.before.or(self.last)
        } else {
            None
        };
        let after = if other.target {
            other.after
        } else if self.target {
            self.after.or(other.first)
        } else {
            None
        };
        Self {
            first: self.first.or(other.first),
            last: other.last.or(self.last),
            target: self.target || other.target,
            before,
            after,
        }
    }
}
impl VisualNeighbors {
    pub(crate) fn new(events: impl Iterator<Item = (u8, bool)>) -> Self {
        Self::rendered(
            events
                .enumerate()
                .map(|(unit, (level, event))| (unit, level, event)),
        )
    }

    /// Source indices survive removal of non-rendered bidi controls.
    pub(crate) fn rendered(events: impl Iterator<Item = (usize, u8, bool)>) -> Self {
        Self(RangeIndex::with_units(
            events.map(|(unit, level, event)| {
                (
                    unit,
                    level,
                    if event {
                        Summary::leaf(
                            Edge {
                                unit: unit as u32,
                                ..Default::default()
                            },
                            None,
                        )
                    } else {
                        Summary::default()
                    },
                )
            }),
            None,
        ))
    }

    pub(crate) fn edges(
        &self,
        range: std::ops::Range<usize>,
        rtl: bool,
    ) -> (Option<usize>, Option<usize>) {
        let summary = self.0.query(range, None);
        let pair = (
            summary.first.map(|e| e.unit as usize),
            summary.last.map(|e| e.unit as usize),
        );
        if rtl { (pair.1, pair.0) } else { pair }
    }

    pub(crate) fn around(
        &self,
        selected: &std::ops::Range<usize>,
        target: &std::ops::Range<usize>,
        rtl: bool,
    ) -> (Option<usize>, Option<usize>) {
        let result = self.0.root().map_or_else(Neighbors::default, |root| {
            self.around_node(root, selected, target)
        });
        let pair = (
            result.before.map(|i| i as usize),
            result.after.map(|i| i as usize),
        );
        if rtl { (pair.1, pair.0) } else { pair }
    }

    fn around_node(
        &self,
        index: usize,
        selected: &std::ops::Range<usize>,
        target: &std::ops::Range<usize>,
    ) -> Neighbors {
        #[cfg(test)]
        self.0
            .visits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let node = &self.0.nodes[index];
        if selected.end <= node.range.start || node.range.end <= selected.start {
            return Neighbors::default();
        }
        let outside = target.end <= node.range.start || node.range.end <= target.start;
        let inside = target.start <= node.range.start && node.range.end <= target.end;
        if outside || inside {
            let summary = self.0.query_node(index, selected, None, None);
            return Neighbors {
                first: summary.first.map(|e| e.unit),
                last: summary.last.map(|e| e.unit),
                target: inside,
                ..Default::default()
            };
        }
        let (left, right) = node.children.expect("partly intersected node has children");
        let a = self.around_node(left, selected, target);
        let b = self.around_node(right, selected, target);
        if node.reversed { b.join(a) } else { a.join(b) }
    }

    #[cfg(test)]
    pub(crate) fn take_visits(&self) -> usize {
        self.0.take_visits()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod size_tests;

//! One cumulative ledger for paragraph, first-line and nested ruby producers.

use super::{LimitExceeded, LimitKind, Limits};
use crate::builder::RawItem;
use crate::ruby::builder::{Boundary, RubyInput};

pub(crate) type ScopeId = usize;
pub(crate) type FrameId = usize;

#[path = "ledger_cost.rs"]
mod cost;
use cost::Cost;

struct Scope {
    caps: Cost,
    max_shaped_glyphs: Option<u64>,
    max_shaping_run_bytes: u64,
    spent: Cost,
    // Until the first flush, inclusive charges stay at their owner.
    // Direct charges are always recorded in spent.
    pending_chain: Cost,
    pending_local: Cost,
    /// Depth within this paragraph. Annotation paragraphs start again at 0.
    local_depth: usize,
    parent: Option<ScopeId>,
    /// Output byte positions available during whitespace processing. A base
    /// occupies one contiguous interval, including the bytes of its children.
    text_window: std::ops::Range<u32>,
    snapshot: Option<usize>,
}

#[derive(Clone)]
struct Base {
    scope: ScopeId,
    styles: u64,
    indices: Vec<u32>,
    style_bytes: [u64; 2],
}

#[derive(Clone)]
struct Frame {
    paragraph: ScopeId,
    bases: Vec<Vec<Option<ScopeId>>>,
    local: Vec<Base>,
    containers: Vec<ScopeId>,
    items: Vec<(usize, ScopeId)>,
    item_count: usize,
    stack: Vec<ScopeId>,
    current: ScopeId,
    shaping_start: Vec<(ScopeId, u64)>,
    trial_peak: u64,
}

#[derive(Clone, Copy)]
enum Reach {
    Chain,
    Local,
    Direct,
}

#[derive(Clone, Copy)]
struct Charge {
    owner: ScopeId,
    kind: LimitKind,
    amount: u64,
    shape_items: bool,
    reach: Reach,
}

struct Snapshot {
    owner: ScopeId,
    previous: Cost,
    previous_snapshot: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Checkpoint {
    charges: usize,
    snapshots: usize,
}

/// Detached producer reservations from an unselected or reusable trial.
pub(crate) struct Reservations(Vec<Charge>);

pub(crate) struct Capture(Vec<(ScopeId, Cost)>);

/// Only a live capture consumes omissions from the per-scope totals.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Replay {
    Idle,
    Recording,
    Excluding,
}

/// A single owner-indexed admission ledger; paragraph frames contain no budgets.
pub(crate) struct LimitsLedger {
    scopes: Vec<Scope>,
    // Some only while we can defer ancestor updates. With no ruby
    // inputs there is only one scope and no benefit to deferring.
    room: Option<Cost>,
    frames: Vec<Frame>,
    frame: FrameId,
    journal: Vec<Charge>,
    snapshots: Vec<Snapshot>,
    checkpoints: Vec<Checkpoint>,
    replay: Replay,
    capture_omissions: crate::hashing::FastMap<ScopeId, Cost>,
}

/// Work done by one `can_charge_shaped_glyphs` call: charges inspected, the
/// deepest owning chain walked, and charge iterations plus scope visits.
#[derive(Clone, Copy, Debug, Default)]
#[cfg(test)]
pub(crate) struct PreflightOps {
    pub(crate) charges: usize,
    pub(crate) depth: usize,
    pub(crate) steps: usize,
}

#[cfg(not(test))]
#[derive(Default)]
struct PreflightOps {}

#[cfg(test)]
impl PreflightOps {
    fn charge(&mut self) {
        self.charges += 1;
        self.steps += 1;
    }

    fn scope(&mut self) {
        self.steps += 1;
        self.depth += 1;
    }

    fn record(self) {
        if PREFLIGHT_OPS_ENABLED.with(std::cell::Cell::get) {
            PREFLIGHT_OPS.with(|log| log.borrow_mut().push(self));
        }
    }
}

#[cfg(not(test))]
impl PreflightOps {
    fn charge(&mut self) {}
    fn scope(&mut self) {}
    fn record(self) {}
}

#[cfg(test)]
std::thread_local! {
    static SCOPE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static PREFLIGHT_OPS: std::cell::RefCell<Vec<PreflightOps>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Tests that inspect `PREFLIGHT_OPS` enable recording explicitly.
    pub(crate) static PREFLIGHT_OPS_ENABLED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn take_scope_visits() -> usize {
    SCOPE_VISITS.replace(0)
}

#[inline]
fn visit_scope() {
    #[cfg(test)]
    SCOPE_VISITS.set(SCOPE_VISITS.get() + 1);
}

impl LimitsLedger {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self::with_bases(limits, &[], false)
    }

    pub(crate) fn with_bases(limits: &Limits, inputs: &[RubyInput], first_line: bool) -> Self {
        // First-line styles share the root scope but need a second frame.
        // Ruby paragraphs grow normally on first push for nested owners.
        let (scopes, frames) = if inputs.is_empty() {
            (1, 1 + usize::from(first_line))
        } else {
            (0, 0)
        };
        let mut result = Self {
            scopes: Vec::with_capacity(scopes),
            room: (!inputs.is_empty()).then(|| Cost::caps(limits)),
            frames: Vec::with_capacity(frames),
            frame: 0,
            journal: Vec::new(),
            snapshots: Vec::new(),
            checkpoints: Vec::new(),
            replay: Replay::Idle,
            capture_omissions: crate::hashing::FastMap::default(),
        };
        let root = result.add_scope(limits, None);
        result.add_frame(root, inputs);
        result
    }

    pub(crate) fn add_scope(&mut self, limits: &Limits, parent: Option<ScopeId>) -> ScopeId {
        let id = self.scopes.len();
        // While glyphs are deferred, remaining_glyphs uses the root as
        // the tightest window. A different cap needs the exact chain.
        if self.room.is_some()
            && let Some(root) = self.scopes.first()
            && (parent.is_none() || root.max_shaped_glyphs != limits.max_shaped_glyphs)
        {
            self.flush();
        }
        let caps = Cost::caps(limits);
        if let Some(room) = &mut self.room {
            room.include(caps);
        }
        self.scopes.push(Scope {
            caps,
            max_shaped_glyphs: limits.max_shaped_glyphs,
            max_shaping_run_bytes: limits.max_shaping_run_bytes.unwrap_or(u64::MAX),
            pending_chain: Cost::default(),
            pending_local: Cost::default(),
            local_depth: parent.map_or(0, |p| self.scopes[p].local_depth + 1),
            spent: Cost::default(),
            parent,
            text_window: 0..u32::try_from(caps.get(LimitKind::TextBytes)).unwrap_or(u32::MAX),
            snapshot: None,
        });
        id
    }

    fn add_frame(&mut self, paragraph: ScopeId, inputs: &[RubyInput]) -> FrameId {
        self.scopes[paragraph].local_depth = 0;
        let mut bases = Vec::new();
        let mut local = Vec::new();
        for input in inputs {
            let mut columns = Vec::new();
            for base in &input.normalized.bases {
                columns.push(base.limits.as_ref().map(|limits| {
                    let scope = self.add_scope(limits, Some(paragraph));
                    local.push(Base {
                        scope,
                        styles: base.retained_styles,
                        indices: base.retained_style_indices.clone(),
                        style_bytes: [0; 2],
                    });
                    scope
                }));
            }
            bases.push(columns);
        }
        let frame = self.frames.len();
        self.frames.push(Frame {
            paragraph,
            bases,
            local,
            containers: vec![paragraph; inputs.len()],
            items: Vec::new(),
            item_count: 0,
            stack: Vec::new(),
            current: paragraph,
            shaping_start: Vec::new(),
            trial_peak: 0,
        });
        frame
    }

    pub(crate) fn paragraph(
        &mut self,
        limits: &Limits,
        inputs: &[RubyInput],
        parent: ScopeId,
    ) -> FrameId {
        let paragraph = self.add_scope(limits, Some(parent));
        let id = self.add_frame(paragraph, inputs);
        self.frame = id;
        id
    }

    pub(crate) fn frame(&self) -> FrameId {
        self.frame
    }
    pub(crate) fn select_frame(&mut self, frame: FrameId) {
        self.frame = frame;
    }
    pub(crate) fn clone_item_owners(&mut self, normal: FrameId) {
        self.frames[self.frame].items = self.frames[normal].items.clone();
        self.frames[self.frame].item_count = self.frames[normal].item_count;
    }
    pub(crate) fn alternate_frame(&mut self) -> FrameId {
        let mut frame = self.frames[self.frame].clone();
        frame.items.clear();
        frame.item_count = 0;
        frame.stack.clear();
        frame.current = frame.paragraph;
        let id = self.frames.len();
        self.frames.push(frame);
        self.frame = id;
        id
    }

    #[cfg(test)]
    pub(crate) fn used(&mut self, scope: ScopeId, kind: LimitKind) -> u64 {
        self.flush();
        self.scopes[scope].spent.get(kind)
    }

    pub(crate) fn check_scope(
        &mut self,
        owner: ScopeId,
        kind: LimitKind,
        amount: u64,
    ) -> Result<(), LimitExceeded> {
        let charge = Charge {
            owner,
            kind,
            amount,
            shape_items: false,
            reach: Reach::Chain,
        };
        if self.admit(charge, false) {
            return Ok(());
        }
        self.check_charge(charge)
    }

    /// Every charge consumes at most its amount at any single scope. Taking
    /// the minimum on scope creation and subtracting every accepted amount
    /// therefore gives a lower bound on the room left at *every* owner.
    /// A tight bound can only send us to the exact owner-first check.
    fn admit(&mut self, charge: Charge, commit: bool) -> bool {
        let Some(room) = &mut self.room else {
            return false;
        };
        if charge.kind == LimitKind::ShapedGlyphs && !matches!(charge.reach, Reach::Chain) {
            self.flush();
            return false;
        }
        let Some(remaining) = room.remaining(charge) else {
            self.flush();
            return false;
        };
        if charge.amount > *remaining {
            self.flush();
            return false;
        }
        visit_scope();
        if commit {
            *remaining -= charge.amount;
            // capture() always flushes first. Replay exclusions before
            // capture are discarded, so no omission journal is needed here.
            let scope = &mut self.scopes[charge.owner];
            charge.add_to(match charge.reach {
                Reach::Chain => &mut scope.pending_chain,
                Reach::Local => &mut scope.pending_local,
                Reach::Direct => &mut scope.spent,
            });
        }
        true
    }

    /// Materialize all previously admitted charges once. A scope's parent
    /// precedes it in the input, so reverse order folds every subtree into
    /// its parent. Local charges stop just before the paragraph scope.
    /// Captures and reversible trials always use the eager ledger.
    fn flush(&mut self) {
        if self.room.take().is_none() {
            return;
        }
        for i in (0..self.scopes.len()).rev() {
            visit_scope();
            let scope = &mut self.scopes[i];
            let chain = scope.pending_chain;
            let local = scope.pending_local;
            scope.spent.absorb(chain);
            scope.spent.absorb(local);
            if let Some(parent) = scope.parent {
                debug_assert!(parent < i);
                let parent = &mut self.scopes[parent];
                parent.pending_chain.absorb(chain);
                if parent.local_depth != 0 {
                    parent.pending_local.absorb(local);
                }
            }
        }
    }

    fn check_charge(&self, charge: Charge) -> Result<(), LimitExceeded> {
        let mut cursor = Some(charge.owner);
        while let Some(i) = cursor {
            visit_scope();
            charge.check(&self.scopes[i])?;
            cursor = self.next_owner(i, charge.reach);
        }
        Ok(())
    }

    fn next_owner(&self, owner: ScopeId, reach: Reach) -> Option<ScopeId> {
        match reach {
            Reach::Chain => self.scopes[owner].parent,
            Reach::Direct => None,
            Reach::Local => self.scopes[owner]
                .parent
                .filter(|&i| i != self.frames[self.frame].paragraph),
        }
    }

    fn apply(&mut self, charge: Charge) -> Result<(), LimitExceeded> {
        if self.admit(charge, true) {
            return Ok(());
        }
        // A root has no ancestor that could still reject the charge. With
        // no trial or replay exclusion, its spent counters are the only state.
        let scope = &mut self.scopes[charge.owner];
        if scope.parent.is_none() && self.checkpoints.is_empty() && self.replay != Replay::Excluding
        {
            charge.check(scope)?;
            charge.add_to(&mut scope.spent);
            return Ok(());
        }
        self.check_charge(charge)?;
        self.apply_unchecked(charge);
        Ok(())
    }

    fn apply_unchecked(&mut self, charge: Charge) {
        let checkpoint = self.checkpoints.last().copied();
        let mut cursor = Some(charge.owner);
        while let Some(i) = cursor {
            visit_scope();
            let scope = &mut self.scopes[i];
            if let Some(checkpoint) = checkpoint
                && scope
                    .snapshot
                    .is_none_or(|index| index < checkpoint.snapshots)
            {
                let index = self.snapshots.len();
                self.snapshots.push(Snapshot {
                    owner: i,
                    previous: scope.spent,
                    previous_snapshot: scope.snapshot,
                });
                scope.snapshot = Some(index);
            }
            charge.add_to(&mut scope.spent);
            if self.replay == Replay::Excluding {
                charge.add_to(self.capture_omissions.entry(i).or_default());
            }
            cursor = self.next_owner(i, charge.reach);
        }
        if checkpoint.is_some() {
            self.journal.push(charge);
        }
    }

    pub(crate) fn charge_scope(
        &mut self,
        owner: ScopeId,
        kind: LimitKind,
        amount: u64,
    ) -> Result<(), LimitExceeded> {
        self.apply(Charge {
            owner,
            kind,
            amount,
            shape_items: false,
            reach: Reach::Chain,
        })
    }
    pub(crate) fn check(&mut self, kind: LimitKind, amount: u64) -> Result<(), LimitExceeded> {
        self.check_scope(self.frames[self.frame].paragraph, kind, amount)
    }
    pub(crate) fn current(&mut self, kind: LimitKind, amount: u64) -> Result<(), LimitExceeded> {
        self.charge_scope(self.frames[self.frame].current, kind, amount)
    }
    pub(crate) fn charge(&mut self, kind: LimitKind, amount: u64) -> Result<(), LimitExceeded> {
        self.charge_scope(self.frames[self.frame].paragraph, kind, amount)
    }
    pub(crate) fn item(
        &mut self,
        item: usize,
        kind: LimitKind,
        amount: u64,
    ) -> Result<(), LimitExceeded> {
        self.charge_scope(self.item_owner(item), kind, amount)
    }
    fn item_owner(&self, item: usize) -> ScopeId {
        let frame = &self.frames[self.frame];
        if item >= frame.item_count {
            return frame.paragraph;
        }
        let through = frame.items.partition_point(|&(start, _)| start <= item);
        through
            .checked_sub(1)
            .map_or(frame.paragraph, |i| frame.items[i].1)
    }
    pub(crate) fn container_owner(&self, container: usize) -> ScopeId {
        self.frames[self.frame].containers[container]
    }
    pub(crate) fn container_cost(
        &mut self,
        container: usize,
        kind: LimitKind,
        amount: u64,
    ) -> Result<(), LimitExceeded> {
        self.charge_scope(self.container_owner(container), kind, amount)
    }
    pub(crate) fn container(&mut self, container: usize, amount: u64) -> Result<(), LimitExceeded> {
        self.container_cost(container, LimitKind::Items, amount)
    }
    pub(crate) fn shape_item(&mut self, item: usize) -> Result<(), LimitExceeded> {
        self.apply(Charge {
            owner: self.item_owner(item),
            kind: LimitKind::Items,
            amount: 1,
            shape_items: true,
            reach: Reach::Chain,
        })
    }
    pub(crate) fn check_current_item(&mut self) -> Result<(), LimitExceeded> {
        self.check_scope(self.frames[self.frame].current, LimitKind::Items, 1)
    }
    pub(crate) fn record_item(&mut self) -> Result<(), LimitExceeded> {
        let owner = self.frames[self.frame].current;
        self.charge_scope(owner, LimitKind::Items, 1)?;
        let frame = &mut self.frames[self.frame];
        let previous = frame
            .items
            .last()
            .map_or(frame.paragraph, |&(_, owner)| owner);
        if previous != owner {
            frame.items.push((frame.item_count, owner));
        }
        frame.item_count += 1;
        Ok(())
    }

    pub(crate) fn before_raw(&mut self, item: &RawItem) {
        if let RawItem::RubyBoundary { ruby, boundary, .. } = item {
            let frame = &mut self.frames[self.frame];
            match boundary {
                Boundary::BaseClose(_) => {
                    frame.current = frame.stack.pop().expect("balanced imported base")
                }
                Boundary::ContainerOpen => frame.containers[*ruby as usize] = frame.current,
                _ => {}
            }
        }
    }
    pub(crate) fn after_raw(&mut self, item: &RawItem, output_pos: u32) {
        if let RawItem::RubyBoundary {
            ruby,
            boundary: Boundary::BaseOpen(column),
            ..
        } = item
        {
            let frame = &mut self.frames[self.frame];
            frame.stack.push(frame.current);
            if let Some(scope) = frame.bases[*ruby as usize][*column] {
                // The raw traversal binds a base before its first inclusive
                // charge. A non-preorder import cannot use a reverse fold.
                let parent = frame.current;
                frame.current = scope;
                if parent >= scope {
                    self.flush();
                }
                // A base has one parent across the raw and first-line passes.
                // Its output offset, however, must be rebound on each pass.
                let ancestor = &self.scopes[parent];
                let depth = ancestor.local_depth + 1;
                let run = ancestor.max_shaping_run_bytes;
                let end = ancestor.text_window.end;
                let base = &mut self.scopes[scope];
                base.parent = Some(parent);
                base.local_depth = depth;
                base.max_shaping_run_bytes = base.max_shaping_run_bytes.min(run);
                let cap = u32::try_from(base.caps.get(LimitKind::TextBytes)).unwrap_or(u32::MAX);
                base.text_window = output_pos..end.min(output_pos.saturating_add(cap));
            }
        }
    }
    pub(crate) fn start_pass(&mut self, alternate: bool) -> Result<(), LimitExceeded> {
        // The initial pass starts on fresh local bases. Alternate
        // styles need their cumulative costs from the first pass.
        if alternate {
            self.flush();
        }
        let frame = &mut self.frames[self.frame];
        frame.items.clear();
        frame.item_count = 0;
        frame.stack.clear();
        frame.current = frame.paragraph;
        for base in &frame.local {
            let scope = &mut self.scopes[base.scope];
            for (kind, amount) in [
                (LimitKind::Styles, base.styles),
                (
                    LimitKind::StyleBytes,
                    base.style_bytes[usize::from(alternate)],
                ),
            ] {
                Limits::check(
                    Some(scope.caps.get(kind)),
                    kind,
                    scope.spent.get(kind).saturating_add(amount),
                )?;
                scope.spent.add(kind, amount);
                // The initial retained styles are direct base charges.
                if let Some(room) = &mut self.room {
                    room.restrict(
                        kind,
                        scope.caps.get(kind).saturating_sub(scope.spent.get(kind)),
                    );
                }
            }
        }
        Ok(())
    }
    pub(crate) fn check_style_sets(&self, alternate: bool) -> Result<(), LimitExceeded> {
        for base in &self.frames[self.frame].local {
            let scope = &self.scopes[base.scope];
            Limits::check(
                Some(scope.caps.get(LimitKind::Styles)),
                LimitKind::Styles,
                base.styles.saturating_mul(if alternate { 2 } else { 1 }),
            )?;
        }
        Ok(())
    }
    pub(crate) fn check_style_bytes(
        &mut self,
        normal: &[crate::style::InlineStyle],
        alternate_sizes: Option<&[u64]>,
    ) -> Result<(), LimitExceeded> {
        for base in &mut self.frames[self.frame].local {
            let mut bytes = [0u64; 2];
            for &i in &base.indices {
                bytes[0] =
                    bytes[0].saturating_add(crate::style::memory::inline(&normal[i as usize]));
                if let Some(sizes) = alternate_sizes {
                    bytes[1] = bytes[1].saturating_add(sizes[i as usize]);
                }
            }
            Limits::check(
                Some(self.scopes[base.scope].caps.get(LimitKind::StyleBytes)),
                LimitKind::StyleBytes,
                bytes[0].saturating_add(bytes[1]),
            )?;
            base.style_bytes = bytes;
        }
        Ok(())
    }
    /// The processor checks the u32 output limit first. The innermost
    /// window includes every local cap, so accepted characters need one read.
    pub(crate) fn check_transient_text(&self, end: u32) -> Result<(), LimitExceeded> {
        let frame = &self.frames[self.frame];
        let mut cursor = frame.current;
        visit_scope();
        if end <= self.scopes[cursor].text_window.end {
            return Ok(());
        }
        // One scalar can cross several caps. Report the first failing owner
        // with its original cap and local byte count, as in the eager walk.
        loop {
            visit_scope();
            let scope = &self.scopes[cursor];
            Limits::check(
                Some(scope.caps.get(LimitKind::TextBytes)),
                LimitKind::TextBytes,
                u64::from(end - scope.text_window.start),
            )?;
            if cursor == frame.paragraph {
                return Ok(());
            }
            cursor = scope.parent.expect("local scope belongs to paragraph");
        }
    }
    pub(crate) fn remaining_glyphs(&self, item: usize) -> (u64, u64) {
        // All glyph charges reach the root and all caps agree during
        // deferral. No descendant can have less room. A tie also has the
        // same usage, which is observable in expansion errors.
        if let Some(room) = &self.room {
            return self.scopes[0]
                .max_shaped_glyphs
                .map_or((u64::MAX, 0), |cap| {
                    let remaining = room.get(LimitKind::ShapedGlyphs);
                    (remaining, cap - remaining)
                });
        }
        let mut used = 0;
        let mut remaining = u64::MAX;
        let mut owner = Some(self.item_owner(item));
        while let Some(i) = owner {
            let scope = &self.scopes[i];
            if let Some(cap) = scope.max_shaped_glyphs {
                let available = cap.saturating_sub(scope.spent.get(LimitKind::ShapedGlyphs));
                if available < remaining {
                    remaining = available;
                    used = scope.spent.get(LimitKind::ShapedGlyphs);
                }
            }
            owner = scope.parent;
        }
        (remaining, used)
    }

    pub(crate) fn shaping_run_bytes(&self, item: usize, parent: u64) -> u64 {
        visit_scope();
        parent.min(self.scopes[self.item_owner(item)].max_shaping_run_bytes)
    }
    pub(crate) fn begin_shaping_trials(&mut self) {
        self.flush();
        let mut start = Vec::new();
        let mut cursor = Some(self.frames[self.frame].paragraph);
        while let Some(i) = cursor {
            start.push((i, self.scopes[i].spent.get(LimitKind::ShapedGlyphs)));
            cursor = self.scopes[i].parent;
        }
        self.frames[self.frame].shaping_start = start;
        self.frames[self.frame].trial_peak = 0;
    }

    pub(crate) fn trials_fit(&mut self, frame: FrameId) -> bool {
        self.check(LimitKind::ShapedGlyphs, self.frames[frame].trial_peak)
            .is_ok()
    }

    pub(crate) fn shaped_glyphs(
        &mut self,
        item: usize,
        amount: u64,
        trial_total: Option<u64>,
    ) -> Result<(), LimitExceeded> {
        let charge = Charge {
            owner: self.item_owner(item),
            kind: LimitKind::ShapedGlyphs,
            amount,
            shape_items: false,
            reach: Reach::Chain,
        };
        let Some(total) = trial_total else {
            return self.apply(charge);
        };
        debug_assert!(self.room.is_none(), "trials start with an exact ledger");
        self.frames[self.frame].trial_peak = self.frames[self.frame].trial_peak.max(total);
        // Include local caps and output committed since shaping began, and
        // preserve the ordinary owner-first error before the snapshot check.
        self.check_charge(charge)?;
        for &(i, initial) in &self.frames[self.frame].shaping_start {
            let scope = &self.scopes[i];
            Limits::check(
                scope.max_shaped_glyphs,
                LimitKind::ShapedGlyphs,
                initial.saturating_add(total),
            )?;
        }
        self.apply_unchecked(charge);
        Ok(())
    }

    pub(crate) fn mapping_record(&mut self, bytes: u64) -> Result<(), LimitExceeded> {
        self.current(LimitKind::MappingBytes, bytes)
    }

    /// Root/ancestor reservation was made by the whole-table producer; add the
    /// local inclusive part without reserving it twice at the paragraph owner.
    fn local(&mut self, owner: ScopeId, kind: LimitKind, bytes: u64) -> Result<(), LimitExceeded> {
        if owner == self.frames[self.frame].paragraph {
            return Ok(());
        }
        self.apply(Charge {
            owner,
            kind,
            amount: bytes,
            shape_items: false,
            reach: Reach::Local,
        })
    }
    /// Reserve repeated owner walks before the first raw analysis charge.
    /// Each imported base adds one owner for the item and its text. Charging
    /// by source bytes also covers text split into many separate shape items.
    pub(crate) fn admit_base_work(&mut self, bytes: u64) -> Result<(), LimitExceeded> {
        let depth = self.frames[self.frame].stack.len() as u64;
        if depth > 0 {
            self.current(
                LimitKind::RubyCutWork,
                depth.saturating_mul(bytes.saturating_add(1)),
            )?;
        }
        Ok(())
    }

    pub(crate) fn analysis_raw(&mut self, bytes: u64) -> Result<(), LimitExceeded> {
        self.local(
            self.frames[self.frame].current,
            LimitKind::AnalysisBytes,
            bytes,
        )
    }
    pub(crate) fn analysis_item(&mut self, item: usize, bytes: u64) -> Result<(), LimitExceeded> {
        self.local(self.item_owner(item), LimitKind::AnalysisBytes, bytes)
    }
    pub(crate) fn analysis_styles(
        &mut self,
        styles: &[crate::style::InlineStyle],
        bytes: impl Fn(&crate::style::InlineStyle) -> u64,
    ) -> Result<(), LimitExceeded> {
        for index in 0..self.frames[self.frame].local.len() {
            let base = &self.frames[self.frame].local[index];
            let added = base.indices.iter().fold(0u64, |sum, &i| {
                sum.saturating_add(bytes(&styles[i as usize]))
            });
            self.apply(Charge {
                owner: base.scope,
                kind: LimitKind::AnalysisBytes,
                amount: added,
                shape_items: false,
                reach: Reach::Direct,
            })?;
        }
        Ok(())
    }

    /// Shared tables and per-dataset work still consume their full budgets.
    /// Only a capture needs to subtract them from the costs to replay.
    pub(crate) fn record_replay(&mut self, record: bool) {
        if self.replay != Replay::Idle {
            self.replay = if record {
                Replay::Recording
            } else {
                Replay::Excluding
            };
        }
    }

    pub(crate) fn capture(&mut self) -> Capture {
        self.flush();
        self.replay = Replay::Recording;
        self.capture_omissions.clear();
        let frame = &self.frames[self.frame];
        let mut costs = Vec::with_capacity(frame.local.len() + 1);
        let mut cursor = Some(frame.paragraph);
        while let Some(i) = cursor {
            costs.push((i, self.scopes[i].spent));
            cursor = self.scopes[i].parent;
        }
        costs.extend(
            frame
                .local
                .iter()
                .map(|base| (base.scope, self.scopes[base.scope].spent)),
        );
        Capture(costs)
    }

    pub(crate) fn captured(&mut self, capture: Capture) -> Reservations {
        let mut charges = Vec::new();
        for (owner, initial) in capture.0 {
            let scope = &self.scopes[owner];
            let omissions = self
                .capture_omissions
                .get(&owner)
                .copied()
                .unwrap_or_default();
            for kind in [
                LimitKind::TextBytes,
                LimitKind::Items,
                LimitKind::Styles,
                LimitKind::StyleBytes,
                LimitKind::MappingBytes,
                LimitKind::AnalysisBytes,
                LimitKind::ShapedGlyphs,
                LimitKind::RubyCutWork,
            ] {
                let amount = scope
                    .spent
                    .get(kind)
                    .saturating_sub(initial.get(kind))
                    .saturating_sub(omissions.get(kind));
                if amount > 0 {
                    charges.push(Charge {
                        owner,
                        kind,
                        amount,
                        shape_items: false,
                        reach: Reach::Direct,
                    });
                }
            }
            let amount = scope
                .spent
                .shape_items()
                .saturating_sub(initial.shape_items())
                .saturating_sub(omissions.shape_items());
            if amount > 0 {
                charges.push(Charge {
                    owner,
                    kind: LimitKind::Items,
                    amount,
                    shape_items: true,
                    reach: Reach::Direct,
                });
            }
        }
        self.capture_omissions.clear();
        self.replay = Replay::Idle;
        Reservations(charges)
    }

    pub(crate) fn can_commit(&mut self, reservations: &Reservations) -> bool {
        self.flush();
        if reservations
            .0
            .iter()
            .all(|charge| matches!(charge.reach, Reach::Direct))
        {
            return reservations
                .0
                .iter()
                .all(|&charge| self.check_charge(charge).is_ok());
        }
        let checkpoint = self.checkpoint();
        let fits = reservations
            .0
            .iter()
            .all(|&charge| self.apply(charge).is_ok());
        self.rollback(checkpoint);
        fits
    }

    pub(crate) fn checkpoint(&mut self) -> Checkpoint {
        self.flush();
        let checkpoint = Checkpoint {
            charges: self.journal.len(),
            snapshots: self.snapshots.len(),
        };
        self.checkpoints.push(checkpoint);
        checkpoint
    }
    pub(crate) fn rollback(&mut self, checkpoint: Checkpoint) -> Reservations {
        let active = self.checkpoints.pop();
        debug_assert_eq!(active, Some(checkpoint));
        for snapshot in self.snapshots.drain(checkpoint.snapshots..).rev() {
            let scope = &mut self.scopes[snapshot.owner];
            scope.spent = snapshot.previous;
            scope.snapshot = snapshot.previous_snapshot;
        }
        Reservations(self.journal.drain(checkpoint.charges..).collect())
    }
    pub(crate) fn commit(&mut self, reservations: Reservations) -> Result<(), LimitExceeded> {
        self.flush();
        if self.checkpoints.is_empty()
            && let Some(first) = reservations.0.first().copied()
            && first.kind == LimitKind::ShapedGlyphs
            && reservations.0.iter().all(|charge| {
                charge.owner == first.owner
                    && charge.kind == first.kind
                    && matches!(charge.reach, Reach::Chain)
            })
        {
            let mut ops = PreflightOps::default();
            let amount = reservations.0.iter().fold(0u64, |sum, charge| {
                ops.charge();
                sum.saturating_add(charge.amount)
            });
            let mut cursor = Some(first.owner);
            while let Some(i) = cursor {
                ops.scope();
                cursor = self.scopes[i].parent;
            }
            ops.record();
            let aggregate = Charge { amount, ..first };
            if self.check_charge(aggregate).is_ok() {
                self.apply_unchecked(aggregate);
                return Ok(());
            }
        }
        // On failure keep the original producer boundaries and owner-first
        // precedence; no glyph production is needed to recover the error.
        for charge in reservations.0 {
            self.apply(charge)?;
        }
        Ok(())
    }

    pub(crate) fn index(&mut self, containers: usize, leaves: usize) -> Result<(), LimitExceeded> {
        self.charge(LimitKind::Items, (leaves as u64).saturating_mul(2))?;
        let owner = self.index_node(0, leaves, containers)?;
        self.local(owner, LimitKind::Items, 1)
    }
    fn index_node(
        &mut self,
        start: usize,
        end: usize,
        count: usize,
    ) -> Result<ScopeId, LimitExceeded> {
        let paragraph = self.frames[self.frame].paragraph;
        if start >= count {
            return Ok(paragraph);
        }
        let owner = if end - start == 1 {
            self.container_owner(start)
        } else {
            let middle = start + (end - start) / 2;
            let left = self.index_node(start, middle, count)?;
            let right = self.index_node(middle, end, count)?;
            if middle >= count {
                left
            } else {
                self.common_owner(left, right)
            }
        };
        self.local(owner, LimitKind::Items, 1)?;
        Ok(owner)
    }
    fn common_owner(&self, mut a: ScopeId, mut b: ScopeId) -> ScopeId {
        // Both owners belong to this frame. Only ascend the deeper chain
        // until they meet, regardless of the order of the imported IDs.
        while a != b {
            visit_scope();
            if self.scopes[a].local_depth < self.scopes[b].local_depth {
                std::mem::swap(&mut a, &mut b);
            }
            a = self.scopes[a].parent.expect("owners share root");
        }
        a
    }
}

#[cfg(test)]
#[path = "ledger_tests.rs"]
mod tests;

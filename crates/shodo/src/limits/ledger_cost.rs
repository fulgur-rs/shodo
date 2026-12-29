//! Cumulative resources charged to a paragraph or imported base.
use super::{Charge, LimitKind, Limits};

// Items and shaping items have independent usage under the same public cap.
const SHAPE_ITEMS: usize = 9;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(super) struct Cost([u64; 10]);

fn slot(kind: LimitKind) -> Option<usize> {
    Some(match kind {
        LimitKind::TextBytes => 0,
        LimitKind::Items => 1,
        LimitKind::Styles => 2,
        LimitKind::StyleBytes => 3,
        LimitKind::MappingBytes => 4,
        LimitKind::AnalysisBytes => 5,
        LimitKind::DecorationWork => 6,
        LimitKind::ShapedGlyphs => 7,
        LimitKind::RubyCutWork => 8,
        _ => return None,
    })
}

impl Cost {
    /// A saturating cumulative check cannot exceed u64::MAX. Keep the
    /// optional glyph cap separately for the remaining-glyph window.
    pub(super) fn caps(limits: &Limits) -> Self {
        let mut caps = Self::default();
        for (kind, limit) in [
            (LimitKind::TextBytes, limits.max_text_bytes),
            (LimitKind::Items, limits.max_items),
            (LimitKind::Styles, limits.max_styles),
            (LimitKind::StyleBytes, limits.max_style_bytes),
            (LimitKind::MappingBytes, limits.max_mapping_bytes),
            (LimitKind::AnalysisBytes, limits.max_analysis_bytes),
            (LimitKind::DecorationWork, limits.max_decoration_work),
            (LimitKind::ShapedGlyphs, limits.max_shaped_glyphs),
            (LimitKind::RubyCutWork, limits.max_ruby_cut_work),
        ] {
            caps.add(kind, limit.unwrap_or(u64::MAX));
        }
        caps.0[SHAPE_ITEMS] = caps.get(LimitKind::Items);
        caps
    }

    pub(super) fn get(&self, kind: LimitKind) -> u64 {
        slot(kind).map_or(0, |index| self.0[index])
    }

    pub(super) fn shape_items(&self) -> u64 {
        self.0[SHAPE_ITEMS]
    }

    pub(super) fn add(&mut self, kind: LimitKind, amount: u64) {
        if let Some(index) = slot(kind) {
            self.0[index] = self.0[index].saturating_add(amount);
        }
    }

    pub(super) fn restrict(&mut self, kind: LimitKind, remaining: u64) {
        if let Some(index) = slot(kind) {
            self.0[index] = self.0[index].min(remaining);
        }
    }

    pub(super) fn include(&mut self, caps: Self) {
        for (room, cap) in self.0.iter_mut().zip(caps.0) {
            *room = (*room).min(cap);
        }
    }

    pub(super) fn absorb(&mut self, other: Self) {
        for (used, added) in self.0.iter_mut().zip(other.0) {
            *used = used.saturating_add(added);
        }
    }

    pub(super) fn remaining(&mut self, charge: Charge) -> Option<&mut u64> {
        charge.slot().map(|index| &mut self.0[index])
    }
}

impl Charge {
    fn slot(self) -> Option<usize> {
        if self.shape_items {
            Some(SHAPE_ITEMS)
        } else {
            slot(self.kind)
        }
    }

    pub(super) fn check(self, scope: &super::Scope) -> Result<(), super::LimitExceeded> {
        let Some(index) = self.slot() else {
            return Ok(());
        };
        Limits::check(
            Some(scope.caps.0[index]),
            self.kind,
            scope.spent.0[index].saturating_add(self.amount),
        )
    }

    pub(super) fn add_to(self, cost: &mut Cost) {
        if let Some(index) = self.slot() {
            cost.0[index] = cost.0[index].saturating_add(self.amount);
        }
    }
}

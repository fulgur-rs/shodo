//! Requested owned storage; shared paragraph/font/run owners are excluded.
use super::Line;
use crate::shape::{ByteBasis, GlyphStore};

struct Budget {
    remaining: usize,
}
impl Budget {
    fn charge(&mut self, count: usize, size: usize) -> Option<()> {
        self.remaining = self.remaining.checked_sub(count.checked_mul(size)?)?;
        Some(())
    }
    fn vec<T>(&mut self, v: &Vec<T>) -> Option<()> {
        self.charge(v.capacity(), std::mem::size_of::<T>())
    }
    fn slice<T>(&mut self, v: &[T]) -> Option<()> {
        self.charge(v.len(), std::mem::size_of::<T>())
    }
    fn store(&mut self, g: &GlyphStore) -> Option<()> {
        self.charge(1, g.retained_bytes(ByteBasis::Capacity))
    }
    fn line(&mut self, l: &Line, depth: usize) -> Option<()> {
        // Cache eligibility must not introduce unbounded recursive stack use.
        if depth >= 64 {
            return None;
        }
        if let Some(extra) = &l.extras.0 {
            self.charge(1, std::mem::size_of::<super::LineExtras>())?;
            self.vec(&extra.ruby)?;
            self.vec(&extra.emphasis_offsets)?;
            self.vec(&extra.ruby_caret_gaps)?;
            self.vec(&extra.displaced)?;
            self.vec(&extra.combinations)?;
        }
        if let super::Records::List {
            records,
            tabs,
            pending,
            ..
        } = &l.fragments
        {
            self.vec(tabs)?;
            self.vec(records)?;
            self.vec(pending)?;
            for overlay in pending {
                self.store(&overlay.store)?;
                self.vec(&overlay.runs)?;
            }
        }
        if let std::borrow::Cow::Owned(shifts) = &l.block_shifts {
            self.vec(shifts)?;
        }
        if let Some((_, v)) = &l.positions {
            self.vec(v)?;
        }
        if let Some((_, v)) = &l.glyph_spacing {
            self.vec(v)?;
        }
        if let Some(store) = &l.overlay {
            self.charge(1, std::mem::size_of::<GlyphStore>())?;
            self.store(store)?;
        }
        self.slice(&l.overlay_clusters)?;
        self.slice(&l.overlay_runs)?;
        for ruby in &l.extras.ruby {
            self.vec(&ruby.base_nodes)?;
            // Ruby record capacity already includes its embedded Line header.
            self.line(&ruby.line, depth + 1)?;
        }
        Some(())
    }
}
impl Line {
    /// Heap only: callers charge the enclosing header/key exactly once.
    pub(crate) fn owned_heap_bytes(&self, limit: usize) -> Option<usize> {
        let mut b = Budget { remaining: limit };
        b.line(self, 0)?;
        Some(limit - b.remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn glyph_retained_bytes_counts_len_or_capacity_per_basis() {
        let mut id = Vec::with_capacity(8);
        id.extend([1u32, 2]);
        let mut leading = Vec::with_capacity(4);
        leading.push(crate::geometry::LayoutUnit::ZERO);
        let store = GlyphStore {
            id,
            flags: Vec::with_capacity(3),
            leading: Some(leading),
            ..Default::default()
        };
        assert_eq!(store.retained_bytes(ByteBasis::Len), 2 * 4 + 4);
        assert_eq!(store.retained_bytes(ByteBasis::Capacity), 8 * 4 + 3 + 4 * 4);
    }

    #[test]
    fn glyph_capacity_charges_unused_storage_and_both_optional_spacing_vectors() {
        let store = GlyphStore {
            id: Vec::with_capacity(3),
            advance: Vec::with_capacity(5),
            pen: Vec::with_capacity(7),
            offsets: Vec::with_capacity(12),
            cluster: Vec::with_capacity(17),
            flags: Vec::with_capacity(19),
            spacing: Some(Vec::with_capacity(23)),
            leading: Some(Vec::with_capacity(29)),
            ..Default::default()
        };
        // Independent requested backing sizes: six 4-byte vectors, 12 offset pairs and 19 flags.
        let mut b = Budget { remaining: 451 };
        assert!(b.store(&store).is_some());
        assert_eq!(b.remaining, 0);
        assert!(Budget { remaining: 450 }.store(&store).is_none());
        assert!(
            Budget {
                remaining: usize::MAX
            }
            .charge(usize::MAX, 2)
            .is_none()
        );
    }
}

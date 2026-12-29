//! Geometry shared by selected ranges that clip the same inline boxes.
use super::content::profile_edges;
use super::scalar::Bounds;
use super::{LayoutUnit, MetricIndex, ParagraphData, RecordProfile, Saturation};

#[derive(Debug)]
pub(super) struct BoxGeometry {
    // Inline boxes have neither emphasis marks nor glyph stacking bounds.
    pub(super) content: [f64; 2],
    pub(super) paint: [f64; 2],
    /// Inclusive bounds up through the top/bottom group, or the root if
    /// ungrouped. The parent of a group starts the ungrouped part of the path.
    pub(super) bounds: Bounds,
    pub(super) active: bool,
    subtree_end: usize,
}

pub(super) fn prepare(
    data: &ParagraphData,
    profiles: &[RecordProfile],
    sat: &mut Saturation,
) -> Vec<BoxGeometry> {
    let mut result: Vec<BoxGeometry> = Vec::with_capacity(profiles.len());
    // Box IDs are assigned in preorder. Extend the already computed path of
    // the parent only while its bounds are placed in the same group.
    for (i, (&p, b)) in profiles.iter().zip(&data.boxes).enumerate() {
        let (a, d) = crate::ruby::geometry::font_extents(data, b.style, sat);
        let content = profile_edges(data, p, a, d);
        let e = b.edges;
        let a = a.add(
            LayoutUnit::from_f32_round(e.padding.block_start + e.border.block_start, sat),
            sat,
        );
        let d = d.add(
            LayoutUnit::from_f32_round(e.padding.block_end + e.border.block_end, sat),
            sat,
        );
        let mut path = Bounds {
            top: p.top,
            bottom: p.bottom,
        };
        let mut active = (e.padding.block_start + e.padding.block_end) != 0.0
            || (e.border.block_start + e.border.block_end) != 0.0;
        if let Some(parent) = b.parent.map(|id| id as usize)
            && profiles[parent].group == p.group
        {
            let ancestor = &result[parent];
            path.top = path.top.min(ancestor.bounds.top);
            path.bottom = path.bottom.max(ancestor.bounds.bottom);
            active |= ancestor.active;
        }
        result.push(BoxGeometry {
            content,
            paint: profile_edges(data, p, a, d),
            bounds: path,
            active,
            subtree_end: i + 1,
        });
    }
    // Each subtree is a contiguous interval. Its final child is complete
    // before its parent in reverse preorder.
    for (i, b) in data.boxes.iter().enumerate().rev() {
        if let Some(parent) = b.parent {
            let end = result[i].subtree_end;
            let ancestor = &mut result[parent as usize];
            ancestor.subtree_end = ancestor.subtree_end.max(end);
        }
    }
    result
}

impl MetricIndex {
    pub(super) fn includes_box(&self, ancestor: u32, b: u32) -> bool {
        #[cfg(test)]
        super::PAINT_ANCESTORS.set(super::PAINT_ANCESTORS.get() + 1);
        ancestor <= b && (b as usize) < self.box_geometry[ancestor as usize].subtree_end
    }
}

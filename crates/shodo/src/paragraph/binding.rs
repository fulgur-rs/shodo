use super::*;

pub(crate) struct BoundParagraph {
    pub(super) base: ParagraphRepr,
    pub(super) id: u64,
    delta: i64,
    pub(crate) mapping: Option<OffsetMapping>,
}

impl Paragraph {
    /// Shares this paragraph's layout data with a new set of node IDs.
    ///
    /// The caller must ensure that only node IDs change. Text, DOM offsets,
    /// styles, fonts and limits must still apply. The callback may visit an
    /// ID repeatedly and must return the same result each time.
    ///
    /// Returns `None` if any ID is missing, the displacement is not a
    /// uniform signed 64-bit value, or the paragraph is ineligible. Only
    /// original, non-stale text paragraphs with simple inline boxes and
    /// at least one owner are supported. Fall back to building on a miss.
    ///
    /// The result has its own break tokens and offset mapping, when enabled.
    /// It does not participate in completed-line retention.
    pub fn try_rebind_nodes(&self, mut map: impl FnMut(NodeId) -> Option<NodeId>) -> Option<Self> {
        let p = &self.data;
        if p.binding().is_some() || self.font_is_stale() {
            return None;
        }
        let mut delta = None;
        let mut validate = |node: NodeId| {
            let target = map(node)?;
            let shift = i64::try_from(i128::from(target.0) - i128::from(node.0)).ok()?;
            (*delta.get_or_insert(shift) == shift).then_some(target)
        };
        let mapping = if let Some(c) = p.compact() {
            validate(c.source.node())?;
            // A mapping makes the same owner visible a second time.
            if c.mapping_enabled {
                let owner = validate(c.source.node())?;
                Some(OffsetMapping::single(
                    c.source_at(owner, 0),
                    c.text.len() as u32,
                ))
            } else {
                None
            }
        } else {
            if p.first_line.is_some()
                || p.edge_template.is_some()
                || !p.warnings.is_empty()
                || !p.baselines.is_empty()
                || !p.floats.is_empty()
            {
                return None;
            }
            for item in &p.items {
                if !matches!(
                    item.kind,
                    ItemKind::Text
                        | ItemKind::OpenInline { .. }
                        | ItemKind::CloseInline
                        | ItemKind::Tab
                        | ItemKind::BidiControl
                ) {
                    return None;
                }
                if let Some(node) = item.node {
                    validate(node)?;
                }
            }
            for info in &p.boxes {
                validate(info.node)?;
            }
            match &p.mapping {
                Some(mapping) => Some(mapping.rebind_nodes(validate)?),
                None => None,
            }
        };
        let binding = BoundParagraph {
            base: p.clone(),
            delta: delta?,
            id: NEXT_PARAGRAPH_ID.fetch_add(1, Ordering::Relaxed),
            mapping,
        };
        Some(Self {
            data: ParagraphRepr::Bound(Arc::new(binding)),
        })
    }
}

impl crate::Line {
    pub(crate) fn local_owner(&self, node: NodeId) -> NodeId {
        // Every item and inline box was checked before publishing the binding.
        self.data
            .binding()
            .map_or(node, |b| NodeId(node.0.wrapping_add_signed(b.delta)))
    }
}

#[cfg(test)]
mod tests;

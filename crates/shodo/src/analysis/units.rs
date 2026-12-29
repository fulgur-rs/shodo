//! Units: the sequence line breaking walks. There is one unit per cluster
//! (a base character with its combining marks) and one per non-text item.
//! Combined text keeps selectable source parts here, owned by one external
//! composition unit (`CombineSpan::units`) with a single layout advance.

use std::ops::Range;
use std::sync::Arc;

use super::breaks::BreakAnalysis;
use super::{Item, ItemKind};
use crate::node::{InlineEdges, NodeId, OutOfFlowKind};
use crate::shape::{GlyphStore, ShapedRun};

/// CSS-tailored line break opportunity after a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BreakClass {
    Prohibited,
    Allowed,
    Mandatory,
    Emergency,
    /// A `normal` opportunity inside a Japanese `auto-phrase` phrase, taken
    /// before any emergency break when no phrase break fits the line.
    Fallback,
    Hyphen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnitKind {
    Cluster {
        run: u32,
        glyphs: Range<u32>,
        space: bool,
    },
    Open {
        box_index: u32,
    },
    Close {
        box_index: u32,
    },
    Atomic {
        node: NodeId,
    },
    Float {
        node: NodeId,
        ordinal: u32,
    },
    Absolute {
        node: NodeId,
    },
    BlockInInline {
        node: NodeId,
        /// The box's own lines follow as lines of the paragraph, so a first
        /// line starting at the box continues after it.
        holds_lines: bool,
    },
    ForcedBreak,
    Tab,
    BidiControl,
}

#[derive(Debug)]
pub(crate) struct SharedCluster {
    pub(crate) text: Range<u32>,
    pub(crate) glyphs: Range<u32>,
    pub(crate) units: Range<usize>,
    /// Text slices only; transparent markers can occur between them.
    pub(crate) slices: Vec<usize>,
}

/// Line-end properties of the final source slice, independent of line width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrailingSpace {
    pub(crate) hangable: bool,
    pub(crate) transparent: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Unit {
    pub(crate) trailing_space: TrailingSpace,
    /// Index of the external composition unit owning this source part.
    pub(crate) combine: Option<u32>,
    /// Selectable source slices share one unbroken shaping-cluster owner.
    pub(crate) shared_cluster: Option<Arc<SharedCluster>>,
    /// A shared cluster's shaping contribution, or the external composition
    /// cost assigned once to its last selectable source part.
    pub(crate) slice_advance: crate::geometry::LayoutUnit,
    pub(crate) unsafe_to_break: bool,
    pub(crate) unsafe_to_concat: bool,
    pub(crate) kind: UnitKind,
    pub(crate) item: u32,
    pub(crate) text: Range<u32>,
    pub(crate) break_after: BreakClass,
    pub(crate) emergency_min_content: bool,
    /// A slice ending at a cut that only exists so a first line from the
    /// alternate style set can resume here; normal lines never end at it.
    pub(crate) first_line_cursor: bool,
    pub(crate) level: u8,
    /// Innermost inline box containing the unit (for `Open`/`Close`, the
    /// box's parent).
    pub(crate) parent_box: Option<u32>,
}

impl Unit {
    pub(crate) fn shares_cluster(&self, other: &Self) -> bool {
        self.shared_cluster
            .as_ref()
            .zip(other.shared_cluster.as_ref())
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    }

    pub(crate) fn shaping_text(&self) -> &Range<u32> {
        self.shared_cluster
            .as_ref()
            .map_or(&self.text, |cluster| &cluster.text)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct InlineBoxInfo {
    pub(crate) node: NodeId,
    pub(crate) style: u32,
    pub(crate) edges: InlineEdges,
    /// Inline sides whose edges include a percentage; see
    /// [`crate::node::InlineEdgePercents::inline_sides`].
    pub(crate) percent_sides: u8,
    pub(crate) parent: Option<u32>,
    /// Innermost Clone box in this box's inclusive ancestor chain.
    /// Finalized independently for each paragraph style set at build time.
    pub(crate) nearest_clone: Option<u32>,
    /// Index into the paragraph's Clone-only decoration summaries.
    pub(crate) clone_width_index: u32,
}

pub(crate) struct UnitList {
    pub(crate) units: Vec<Unit>,
    pub(crate) boxes: Vec<InlineBoxInfo>,
}

/// Whether a unit's innermost enclosing box (`b`) is `target` or nested
/// inside it.
fn inside(boxes: &[InlineBoxInfo], mut b: Option<u32>, target: u32) -> bool {
    while let Some(x) = b {
        if x == target {
            return true;
        }
        b = boxes[x as usize].parent;
    }
    false
}

pub(crate) fn build_units(
    text: &str,
    items: &[Item],
    runs: &[ShapedRun],
    glyphs: &GlyphStore,
    levels: &[u8],
    base_level: u8,
    breaks: &BreakAnalysis,
) -> UnitList {
    // Within one text run a new unit needs both a glyph and a
    // grapheme boundary. A glyphless run still emits one cursor.
    // All other items need at most one additional unit each.
    let capacity = if runs.len() == 1 {
        glyphs
            .len()
            .min(breaks.graphemes.len().saturating_sub(1))
            .max(1)
            + (items.len() - 1)
    } else {
        glyphs.len() + items.len()
    };
    let mut units: Vec<Unit> = Vec::with_capacity(capacity);
    let mut boxes: Vec<InlineBoxInfo> = Vec::new();
    let mut stack: Vec<u32> = Vec::new();
    let mut float_count = 0u32;
    let mut run_index = 0usize;
    let mut grapheme_cursor = 0;
    let mut break_cursor = 0;
    for (index, item) in items.iter().enumerate() {
        let index = index as u32;
        let parent_box = stack.last().copied();
        let node = item.node.unwrap_or(NodeId(0));
        let mut push = |kind: UnitKind, break_after: BreakClass, parent_box: Option<u32>| {
            units.push(Unit {
                trailing_space: TrailingSpace::default(),
                combine: None,
                shared_cluster: None,
                slice_advance: crate::geometry::LayoutUnit::ZERO,
                unsafe_to_break: false,
                unsafe_to_concat: false,
                kind,
                item: index,
                text: item.text.clone(),
                break_after,
                emergency_min_content: false,
                first_line_cursor: false,
                level: base_level,
                parent_box,
            });
        };
        match &item.kind {
            // A zero-width transparent unit gives anonymous/empty bases their
            // own retry-safe cursor without inventing source nodes or glyphs.
            ItemKind::RubyBoundary { .. } => {
                push(UnitKind::BidiControl, BreakClass::Prohibited, parent_box)
            }
            ItemKind::Text => {
                while run_index < runs.len() && runs[run_index].item == index {
                    let run = &runs[run_index];
                    if run.glyphs.is_empty() {
                        let opportunity = breaks.at(run.text.end);
                        units.push(Unit {
                            trailing_space: TrailingSpace::default(),
                            combine: None,
                            shared_cluster: None,
                            slice_advance: crate::geometry::LayoutUnit::ZERO,
                            unsafe_to_break: false,
                            unsafe_to_concat: false,
                            kind: UnitKind::Cluster {
                                run: run_index as u32,
                                glyphs: run.glyphs.clone(),
                                space: false,
                            },
                            item: index,
                            text: run.text.clone(),
                            break_after: opportunity.class,
                            emergency_min_content: opportunity.min_content,
                            first_line_cursor: false,
                            level: base_level,
                            parent_box,
                        });
                        run_index += 1;
                        continue;
                    }
                    // All shaping paths store clusters in logical ascending order,
                    // including RTL storage splits (whose glyphs share a cluster).
                    let mut begin = run.glyphs.start;
                    while begin < run.glyphs.end {
                        let cluster = glyphs.cluster[begin as usize];
                        let mut group_end = begin + 1;
                        while group_end < run.glyphs.end
                            && glyphs.cluster[group_end as usize] == cluster
                        {
                            group_end += 1;
                        }
                        let end = if group_end < run.glyphs.end {
                            glyphs.cluster[group_end as usize]
                        } else {
                            run.text.end
                        };
                        let c = text[cluster as usize..].chars().next().unwrap_or(' ');
                        // Invariant for every glyph of the cluster group.
                        let grapheme = crate::sorted::partition(
                            &breaks.graphemes,
                            &mut grapheme_cursor,
                            |offset| offset < cluster,
                        );
                        let inside_grapheme = breaks.graphemes.get(grapheme) != Some(&cluster);
                        let boundary = crate::sorted::partition(
                            &breaks.opportunities,
                            &mut break_cursor,
                            |o| o.offset < end,
                        );
                        let opportunity = breaks
                            .opportunities
                            .get(boundary)
                            .filter(|o| o.offset == end)
                            .copied()
                            .unwrap_or_else(|| breaks.at(end));
                        debug_assert_eq!(
                            inside_grapheme,
                            breaks.graphemes.binary_search(&cluster).is_err()
                        );
                        debug_assert_eq!(opportunity.class, breaks.at(end).class);
                        debug_assert_eq!(opportunity.min_content, breaks.at(end).min_content);
                        // All glyphs in the group share the cluster and break.
                        // Merge or emit the entire range in one step.
                        if (inside_grapheme
                            || units.last().is_some_and(|u| u.text.start == cluster))
                            && let Some(last) = units.last_mut()
                            && let UnitKind::Cluster {
                                run: r,
                                glyphs: range,
                                ..
                            } = &mut last.kind
                            && *r == run_index as u32
                        {
                            range.end = group_end;
                            last.text.end = end;
                            last.break_after = opportunity.class;
                            last.emergency_min_content = opportunity.min_content;
                        } else {
                            let space = c == ' ';
                            units.push(Unit {
                                trailing_space: TrailingSpace::default(),
                                combine: None,
                                shared_cluster: None,
                                slice_advance: crate::geometry::LayoutUnit::ZERO,
                                unsafe_to_break: false,
                                unsafe_to_concat: false,
                                kind: UnitKind::Cluster {
                                    run: run_index as u32,
                                    glyphs: begin..group_end,
                                    space,
                                },
                                item: index,
                                text: cluster..end,
                                break_after: opportunity.class,
                                emergency_min_content: opportunity.min_content,
                                first_line_cursor: false,
                                level: base_level,
                                parent_box,
                            });
                        }
                        begin = group_end;
                    }
                    run_index += 1;
                }
            }
            ItemKind::OpenInline {
                edges,
                percent_sides,
            } => {
                let box_index = boxes.len() as u32;
                boxes.push(InlineBoxInfo {
                    node,
                    style: item.style,
                    edges: *edges,
                    percent_sides: *percent_sides,
                    parent: parent_box,
                    nearest_clone: None,
                    clone_width_index: 0,
                });
                push(
                    UnitKind::Open { box_index },
                    BreakClass::Prohibited,
                    parent_box,
                );
                stack.push(box_index);
            }
            ItemKind::CloseInline => {
                if let Some(box_index) = stack.pop() {
                    push(
                        UnitKind::Close { box_index },
                        BreakClass::Prohibited,
                        stack.last().copied(),
                    );
                }
            }
            ItemKind::Atomic { .. } => {
                let opportunity = breaks.at(item.text.end);
                units.push(Unit {
                    trailing_space: TrailingSpace::default(),
                    combine: None,
                    shared_cluster: None,
                    slice_advance: crate::geometry::LayoutUnit::ZERO,
                    unsafe_to_break: false,
                    unsafe_to_concat: false,
                    kind: UnitKind::Atomic { node },
                    item: index,
                    text: item.text.clone(),
                    break_after: opportunity.class,
                    emergency_min_content: opportunity.min_content,
                    first_line_cursor: false,
                    level: base_level,
                    parent_box,
                });
            }
            ItemKind::OutOfFlow { kind } => {
                let unit = match kind {
                    OutOfFlowKind::Float => {
                        float_count += 1;
                        UnitKind::Float {
                            node,
                            ordinal: float_count - 1,
                        }
                    }
                    OutOfFlowKind::Absolute => UnitKind::Absolute { node },
                };
                push(unit, BreakClass::Prohibited, parent_box);
            }
            ItemKind::BlockInInline { holds_lines, .. } => push(
                UnitKind::BlockInInline {
                    node,
                    holds_lines: *holds_lines,
                },
                BreakClass::Prohibited,
                parent_box,
            ),
            ItemKind::ForcedBreak => push(UnitKind::ForcedBreak, BreakClass::Mandatory, parent_box),
            ItemKind::Tab => push(UnitKind::Tab, breaks.at(item.text.end).class, parent_box),
            ItemKind::BidiControl => {
                push(UnitKind::BidiControl, BreakClass::Prohibited, parent_box)
            }
        }
    }
    let glyphs_store_flags = |g: u32| glyphs.flags[g as usize];
    let level_at = |pos: u32| levels.get(pos as usize).copied();

    let mut previous_cluster: Option<usize> = None;
    for i in 0..units.len() {
        if let UnitKind::Cluster { ref glyphs, .. } = units[i].kind {
            let flags = glyphs
                .clone()
                .fold(0, |flags, g| flags | glyphs_store_flags(g));
            units[i].unsafe_to_concat = flags & 2 != 0;
            if let Some(previous) = previous_cluster {
                units[previous].unsafe_to_break = flags & 1 != 0;
                if units[previous].text.start == units[i].text.start {
                    // A resource split inside one shaping cluster is storage
                    // only; it must never create a selectable line break.
                    units[previous].break_after = BreakClass::Prohibited;
                    units[previous].emergency_min_content = false;
                }
            }
            previous_cluster = Some(i);
        } else if matches!(
            units[i].kind,
            UnitKind::ForcedBreak
                | UnitKind::Atomic { .. }
                | UnitKind::BlockInInline { .. }
                | UnitKind::Tab
        ) {
            previous_cluster = None;
        }

        // An opening or closing box's own unit sits at the text position of an
        // injected bidi control (LRE/RLE/LRI/RLI/FSI on open, PDF/PDI on
        // close), which UAX #9 gives the level in effect *outside* the isolate
        // or embedding, not the level established just inside it (X5a-c, X6a).
        // Skip past bidi controls (and the box's own matching edge, which
        // means it has no content) to the next unit and use its level instead:
        // a following unit's control, if any, sits at the position of *its
        // own* boundary character, which UAX #9 gives the level in effect just
        // outside it — exactly the level established inside this box. A box
        // with no content of its own falls back to the level at the control's
        // text position, as before.
        //
        // A found unit that is itself a nested box's `Close` needs its
        // boundary character's position, one byte before its marker (built
        // after the character, unlike `Open`'s marker, built before) — the
        // same adjustment the fallback below makes for this box's own `Close`.
        // Neighbors contribute only their kind, position and ancestry. No
        // lookup reads a previously assigned unit level.
        let unit = &units[i];
        let level = match unit.kind {
            UnitKind::Open { box_index } => {
                let mut content = None;
                for u in &units[i + 1..] {
                    match &u.kind {
                        UnitKind::BidiControl => continue,
                        UnitKind::Close { box_index: b } if *b == box_index => break,
                        _ => {
                            if inside(&boxes, u.parent_box, box_index) {
                                content = level_at(u.text.start);
                            }
                            break;
                        }
                    }
                }
                content.or_else(|| level_at(unit.text.start))
            }
            UnitKind::Close { box_index } => {
                let mut content = None;
                for u in units[..i].iter().rev() {
                    match &u.kind {
                        UnitKind::BidiControl => continue,
                        UnitKind::Open { box_index: b } if *b == box_index => break,
                        UnitKind::Close { .. } => {
                            if inside(&boxes, u.parent_box, box_index) {
                                content = u.text.start.checked_sub(1).and_then(level_at);
                            }
                            break;
                        }
                        _ => {
                            if inside(&boxes, u.parent_box, box_index) {
                                content = level_at(u.text.start);
                            }
                            break;
                        }
                    }
                }
                content.or_else(|| unit.text.start.checked_sub(1).and_then(level_at))
            }
            _ => level_at(unit.text.start),
        };
        units[i].level = level.unwrap_or(base_level);
    }
    UnitList { units, boxes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::FontFaceDescriptor;
    use crate::limits::Limits;
    use crate::node::TextSource;
    use crate::style::{FontFamily, InlineStyle, ParagraphStyle};

    #[test]
    fn nested_isolate_edges_use_control_levels_outside_the_inner_box() {
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        let mut builder = crate::ParagraphBuilder::new(&ParagraphStyle::default(), &limits);
        let isolate = |direction| InlineStyle {
            direction,
            unicode_bidi: crate::style::UnicodeBidi::Isolate,
            ..Default::default()
        };
        builder
            .open_inline(
                NodeId(1),
                &isolate(crate::geometry::Direction::Rtl),
                InlineEdges::default(),
            )
            .open_inline(
                NodeId(2),
                &isolate(crate::geometry::Direction::Ltr),
                InlineEdges::default(),
            )
            .push_text(TextSource::Generated { node: NodeId(3) }, "a")
            .close_inline()
            .close_inline();
        let p = builder
            .build(&mut crate::LayoutContext::new(), &fonts)
            .unwrap();
        // Outer edges see the inner isolate's controls, not its resolved edges.
        let levels = p
            .data
            .units
            .iter()
            .filter(|u| !matches!(u.kind, UnitKind::BidiControl))
            .map(|u| u.level)
            .collect::<Vec<_>>();
        assert_eq!(levels, [1, 2, 2, 2, 1]);
    }

    #[test]
    fn cluster_end_lookahead_preserves_matched_and_missing_font_graphemes() {
        let limits = Limits::default();
        let fonts = crate::test_support::fonts::collection(&limits);
        for (family, bytes) in [
            ("Latin", crate::test_support::fonts::LATIN),
            ("Arabic", crate::test_support::fonts::ARABIC),
        ] {
            fonts
                .register_face(
                    bytes.to_vec(),
                    0,
                    FontFaceDescriptor {
                        family: family.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let missing = crate::test_support::fonts::collection(&limits);
        for (text, family, want) in [
            ("ab", "Latin", vec![(0, 1), (1, 2)]),
            ("a\u{301}b", "Latin", vec![(0, 3), (3, 4)]),
            ("\u{644}\u{627}", "Arabic", vec![(0, 4)]),
            ("a\u{301}b", "Missing", vec![(0, 3), (3, 4)]),
        ] {
            let ps = ParagraphStyle {
                root: InlineStyle {
                    font_families: vec![FontFamily::Named(family.into())],
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut builder = crate::ParagraphBuilder::new(&ps, &limits);
            builder.push_text(TextSource::Generated { node: NodeId(1) }, text);
            let p = builder
                .build(
                    &mut crate::LayoutContext::new(),
                    if family == "Missing" {
                        &missing
                    } else {
                        &fonts
                    },
                )
                .unwrap();
            let ranges = p
                .data
                .units
                .iter()
                .filter(|u| matches!(u.kind, UnitKind::Cluster { .. }))
                .map(|u| (u.text.start, u.text.end))
                .collect::<Vec<_>>();
            assert_eq!(ranges, want, "{family}: {text:?}");
            assert!(p.data.runs.iter().all(|r| {
                p.data.glyphs.cluster[r.glyphs.start as usize..r.glyphs.end as usize]
                    .windows(2)
                    .all(|w| w[0] <= w[1])
            }));
        }
    }
}

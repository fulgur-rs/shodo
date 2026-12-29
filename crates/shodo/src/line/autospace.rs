//! CSS Text4 classes and indexed ownership/edge tests for visual boundaries.
use super::spacing_summary::Edge;
use crate::geometry::{Direction, LayoutUnit, Saturation, WritingMode};
use crate::paragraph::ParagraphData;
use crate::shape::orientation::{RunOrientation, resolve};
use crate::style::{TextAutospace, TextOrientation};
use icu_properties::{
    CodePointMapData,
    props::{EastAsianWidth, GeneralCategory, Script},
    script::ScriptWithExtensions,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Class {
    #[default]
    Other,
    Ideograph,
    Letter,
    Digit,
}

/// Whether a BCP 47 tag is a Chinese language: the `zh` macrolanguage or
/// one of its ISO 639-3 member languages (UTR #59 Conditional resolution).
pub(crate) fn chinese(language: Option<&str>) -> bool {
    const MEMBERS: [&str; 17] = [
        "zh", "cdo", "cjy", "cmn", "cnp", "cpx", "csp", "czh", "czo", "gan", "hak", "hsn", "lzh",
        "mnp", "nan", "wuu", "yue",
    ];
    language
        .and_then(|tag| tag.split('-').next())
        .is_some_and(|primary| MEMBERS.iter().any(|m| primary.eq_ignore_ascii_case(m)))
}

/// UTR #59 East_Asian_Spacing=Conditional: Other_Punctuation that is not
/// East Asian Fullwidth, Halfwidth or Wide, minus a few marks that never
/// take inter-script spacing.
fn conditional(ch: char, gc: GeneralCategory) -> bool {
    gc == GeneralCategory::OtherPunctuation
        && !matches!(
            CodePointMapData::<EastAsianWidth>::new().get(ch),
            EastAsianWidth::Fullwidth | EastAsianWidth::Halfwidth | EastAsianWidth::Wide
        )
        && !matches!(
            ch,
            '"' | '\'' | '*' | '/' | '\u{b7}' | '\u{2020}' | '\u{2021}' | '\u{2026}'
        )
}

/// `chinese` is the character's own content language; under it UTR #59
/// Conditional punctuation is spaced like a non-ideographic letter.
pub(crate) fn classify(
    ch: char,
    gc: GeneralCategory,
    mode: WritingMode,
    orientation: TextOrientation,
    chinese: bool,
) -> Class {
    // ASCII letters and digits have fixed base classes. Punctuation can
    // still depend on the content language, even in ASCII.
    let class = if ch.is_ascii_alphabetic() {
        Class::Letter
    } else if ch.is_ascii_digit() {
        Class::Digit
    } else {
        classify_character(ch, gc, chinese)
    };
    // CSS Text 4 §8.4.1 excludes non-ideographic letters and numerals
    // typeset upright in vertical text. The shaping resolver is the source
    // of the used orientation, including `mixed` and sideways writing modes.
    if matches!(class, Class::Letter | Class::Digit)
        && resolve(mode, orientation, ch) == RunOrientation::Upright
    {
        Class::Other
    } else {
        class
    }
}

fn classify_character(ch: char, gc: GeneralCategory, chinese: bool) -> Class {
    if chinese && conditional(ch, gc) {
        return Class::Letter;
    }
    // Punctuation and separators interrupt the boundary even when Han is
    // among Script_Extensions (e.g. CJK punctuation shared by several scripts).
    if matches!(
        gc,
        GeneralCategory::ConnectorPunctuation
            | GeneralCategory::DashPunctuation
            | GeneralCategory::OpenPunctuation
            | GeneralCategory::ClosePunctuation
            | GeneralCategory::InitialPunctuation
            | GeneralCategory::FinalPunctuation
            | GeneralCategory::OtherPunctuation
            | GeneralCategory::SpaceSeparator
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    ) {
        return Class::Other;
    }
    if ('\u{3041}'..='\u{30ff}').contains(&ch)
        || ('\u{31c0}'..='\u{31ff}').contains(&ch)
        || ScriptWithExtensions::new().has_script(ch, Script::Han)
    {
        return Class::Ideograph;
    }
    let width = CodePointMapData::<EastAsianWidth>::new().get(ch);
    if gc == GeneralCategory::DecimalNumber && width != EastAsianWidth::Fullwidth {
        return Class::Digit;
    }
    if !matches!(width, EastAsianWidth::Wide | EastAsianWidth::Fullwidth)
        && matches!(
            gc,
            GeneralCategory::UppercaseLetter
                | GeneralCategory::LowercaseLetter
                | GeneralCategory::TitlecaseLetter
                | GeneralCategory::ModifierLetter
                | GeneralCategory::OtherLetter
                | GeneralCategory::NonspacingMark
                | GeneralCategory::SpacingMark
                | GeneralCategory::EnclosingMark
        )
    {
        Class::Letter
    } else {
        Class::Other
    }
}

#[derive(Clone, Copy, Default)]
struct Node {
    depth: u32,
    // Boundary tests compare ancestor prefixes. Hanging only needs to
    // know whether any cloned edge blocks that side back to the root.
    left: u32,
    right: u32,
    blocks_left: bool,
    blocks_right: bool,
    has_content: bool,
}

#[derive(Default)]
pub(crate) struct Tree {
    nodes: Vec<Node>,
    jumps: Vec<Vec<usize>>,
    item_nodes: Vec<u32>,
}

impl Tree {
    pub(super) fn has_content(&self, node: usize) -> bool {
        self.nodes[node].has_content
    }

    pub(super) fn item_node(&self, item: usize) -> u32 {
        if self.item_nodes.is_empty() {
            0
        } else {
            self.item_nodes[item]
        }
    }

    /// Clone edges exist on every fragment. Slice edges are represented by
    /// their actual Open/Close markers in the candidate's visual summary.
    pub(super) fn cloned_outer_clear(&self, node: usize, left: bool) -> bool {
        if node == 0 {
            return true;
        }
        if left {
            !self.nodes[node].blocks_left
        } else {
            !self.nodes[node].blocks_right
        }
    }
    pub(super) fn unobstructed(&self, left: usize, right: usize) -> bool {
        self.unobstructed_ancestor(left, right).is_some()
    }

    fn unobstructed_ancestor(&self, left: usize, right: usize) -> Option<usize> {
        if left == right {
            return Some(left);
        }
        let common = self.common(left, right);
        (self.nodes[left].right == self.nodes[common].right
            && self.nodes[right].left == self.nodes[common].left)
            .then_some(common)
    }

    pub(crate) fn build(data: &ParagraphData) -> Self {
        // Without inline boxes every item belongs to the root, which has no
        // edges. Only non-root nodes are queried for content.
        if data.boxes.is_empty() {
            return Self::default();
        }
        let n = data.boxes.len() + 1;
        let mut tree = Self {
            nodes: Vec::with_capacity(n),
            jumps: Vec::new(),
            item_nodes: vec![0; data.items.len()],
        };
        tree.nodes.push(Node::default()); // Root.
        let parent_of = |node: usize| {
            if node == 0 {
                return 0;
            }
            data.boxes[node - 1].parent.map_or(0, |p| p as usize + 1)
        };
        let mut max_depth = 0;
        for (i, b) in data.boxes.iter().enumerate() {
            let parent = tree.nodes[parent_of(i + 1)];
            let e = b.edges;
            let start = [
                e.margin.inline_start,
                e.border.inline_start,
                e.padding.inline_start,
            ]
            .iter()
            .any(|v| *v != 0.0);
            let end = [
                e.margin.inline_end,
                e.border.inline_end,
                e.padding.inline_end,
            ]
            .iter()
            .any(|v| *v != 0.0);
            let rtl = data.styles[b.style as usize].direction == Direction::Rtl;
            let cloned = data.styles[b.style as usize].box_decoration_break
                == crate::style::BoxDecorationBreak::Clone;
            let hang_start = cloned && super::quirk::start_edge(data, i as u32);
            let hang_end = cloned && super::quirk::end_edge(data, i as u32);
            let depth = parent.depth + 1;
            max_depth = max_depth.max(depth);
            tree.nodes.push(Node {
                depth,
                left: parent.left + u32::from(if rtl { end } else { start }),
                right: parent.right + u32::from(if rtl { start } else { end }),
                blocks_left: parent.blocks_left || if rtl { hang_end } else { hang_start },
                blocks_right: parent.blocks_right || if rtl { hang_start } else { hang_end },
                has_content: false,
            });
        }
        let mut current = 0u32;
        let mut next_box = 1u32;
        for (index, item) in data.items.iter().enumerate() {
            use crate::analysis::ItemKind;
            match item.kind {
                ItemKind::OpenInline { .. } => {
                    current = next_box;
                    next_box += 1;
                }
                ItemKind::CloseInline => {
                    current = parent_of(current as usize) as u32;
                }
                _ => {}
            }
            tree.item_nodes[index] = current;
            let content = match item.kind {
                ItemKind::Text => data.text[item.text.start as usize..item.text.end as usize]
                    .chars()
                    .any(|ch| {
                        !matches!(
                            CodePointMapData::<GeneralCategory>::new().get(ch),
                            GeneralCategory::Format | GeneralCategory::Control
                        )
                    }),
                ItemKind::Atomic { .. } | ItemKind::Tab => true,
                _ => false,
            };
            tree.nodes[current as usize].has_content |= content;
        }
        for node in (1..n).rev() {
            let parent = parent_of(node);
            tree.nodes[parent].has_content |= tree.nodes[node].has_content;
        }
        // Distinct nodes in a flat tree always meet at the root.
        if max_depth <= 1 {
            return tree;
        }
        let levels = max_depth.ilog2() as usize + 1;
        tree.jumps.reserve_exact(levels);
        tree.jumps.push((0..n).map(parent_of).collect());
        while tree.jumps.len() < levels {
            let previous = tree.jumps.last().unwrap();
            tree.jumps
                .push(previous.iter().map(|p| previous[*p]).collect());
        }
        tree
    }

    pub(super) fn common(&self, mut a: usize, mut b: usize) -> usize {
        if a == b {
            return a;
        }
        if self.jumps.is_empty() {
            return 0;
        }
        if self.nodes[a].depth < self.nodes[b].depth {
            std::mem::swap(&mut a, &mut b);
        }
        let difference = self.nodes[a].depth - self.nodes[b].depth;
        for (level, jumps) in self.jumps.iter().enumerate() {
            if difference & (1 << level) != 0 {
                a = jumps[a];
            }
        }
        if a == b {
            return a;
        }
        for jumps in self.jumps.iter().rev() {
            if jumps[a] != jumps[b] {
                a = jumps[a];
                b = jumps[b];
            }
        }
        self.jumps[0][a]
    }
}

pub(crate) fn inter_script(a: Class, b: Class, spacing: TextAutospace) -> bool {
    let (alpha, numeric, _) = classes(spacing);
    let other = beside_ideograph(a, b);
    (other == Class::Letter && alpha) || (other == Class::Digit && numeric)
}

fn beside_ideograph(a: Class, b: Class) -> Class {
    match (a, b) {
        (Class::Ideograph, other) | (other, Class::Ideograph) => other,
        _ => Class::Other,
    }
}

/// Arguments are in physical left→right visual order, independent of block
/// direction. Prefix edge counts prevent a repeated ancestor walk per gap.
pub(super) fn gap(data: &ParagraphData, a: Edge, b: Edge, blocked: bool) -> i64 {
    if blocked {
        return 0;
    }
    let other = beside_ideograph(a.class, b.class);
    if !matches!(other, Class::Letter | Class::Digit) && data.autospace_spaces.is_empty() {
        return 0;
    }
    let style = boundary_style(data, a, b);
    let Some(style) = style else { return 0 };
    let spacing = data.styles[style].text_autospace;
    let (_, _, punctuation) = classes(spacing);
    let amount = if punctuation && let Some(space) = french_space(data, a, b) {
        let (word, narrow) = data.autospace_spaces[style];
        if space {
            narrow
        } else {
            word + data.styles[style].used_word_spacing(data.style_metrics[style].space)
        }
    } else if inter_script(a.class, b.class, spacing) {
        data.style_metrics[style].ic * 0.125
    } else {
        0.0
    };
    i64::from(LayoutUnit::from_f32_round(amount, &mut Saturation::default()).raw())
}

/// The innermost containing element controls both the selected classes and
/// French content language, even if a descendant has another language.
fn boundary_style(data: &ParagraphData, a: Edge, b: Edge) -> Option<usize> {
    let tree = &data.spacing_tree;
    let left = a.box_node as usize;
    let right = b.box_node as usize;
    let common = tree.unobstructed_ancestor(left, right)?;
    Some(if common == 0 {
        0
    } else {
        data.boxes[common - 1].style as usize
    })
}

fn classes(value: TextAutospace) -> (bool, bool, bool) {
    match value {
        TextAutospace::Normal | TextAutospace::Auto => (true, true, false),
        TextAutospace::NoAutospace => (false, false, false),
        TextAutospace::Custom {
            ideograph_alpha,
            ideograph_numeric,
            punctuation,
        } => (ideograph_alpha, ideograph_numeric, punctuation),
    }
}

pub(crate) fn french_punctuation(style: &crate::style::InlineStyle) -> bool {
    classes(style.text_autospace).2
        && style
            .lang
            .as_deref()
            .and_then(|tag| tag.split('-').next())
            .is_some_and(|primary| primary.eq_ignore_ascii_case("fr"))
}

/// `false` denotes NBSP; `true` denotes narrow NBSP. These spaces are layout
/// reservations, never characters inserted into the source or mapping.
fn french_space(data: &ParagraphData, a: Edge, b: Edge) -> Option<bool> {
    use super::spacing_summary::Kind;
    if !matches!(a.kind, Kind::Text | Kind::Cursive)
        || !matches!(b.kind, Kind::Text | Kind::Cursive)
    {
        return None;
    }
    let style = boundary_style(data, a, b)?;
    if !french_punctuation(&data.styles[style]) {
        return None;
    }
    let character = |edge: Edge| {
        data.breaks
            .typographic_starts()
            .get(edge.punct as usize)
            .and_then(|offset| data.text[*offset as usize..].chars().next())
            .map(|ch| {
                // Use the guillemet's displayed shape after bidi mirroring.
                if data.units[edge.unit as usize].level % 2 == 1 {
                    match ch {
                        '«' => '»',
                        '»' => '«',
                        _ => ch,
                    }
                } else {
                    ch
                }
            })
    };
    let (a, b) = (character(a)?, character(b)?);
    let gc = CodePointMapData::<GeneralCategory>::new();
    let separator = |ch| {
        matches!(
            gc.get(ch),
            GeneralCategory::SpaceSeparator
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        )
    };
    if separator(a) || separator(b) || a == '\u{200b}' || b == '\u{200b}' {
        return None;
    }
    // A punctuation sequence (e.g. ?!) takes one preceding thin space;
    // an empty pair of guillemets has no quoted content to space.
    if matches!(b, ';' | '!' | '?') && !matches!(a, ';' | '!' | '?' | '«') {
        Some(true)
    } else if b == ':' || b == '»' && a != '«' || a == '«' && b != '»' {
        Some(false)
    } else {
        None
    }
}

/// Resolve additional font probes only when French punctuation is selected.
/// Normal inter-script spacing retains its existing metric cache and cost.
pub(crate) fn initialize(data: &mut ParagraphData, warnings: &mut crate::limits::WarningSink) {
    if !data.styles.iter().any(french_punctuation) {
        return;
    }
    data.autospace_spaces = data
        .styles
        .iter()
        .enumerate()
        .map(|(index, style)| {
            if french_punctuation(style) {
                super::font_metrics::autospace_spaces(
                    &data.fonts,
                    style,
                    data.style_metrics[index],
                    warnings,
                )
            } else {
                (0.0, 0.0)
            }
        })
        .collect();
    // Protect the source boundary corresponding to every potential French
    // gap, including emergency breaks and source splits inside ligatures.
    // Transparent inline/bidi markers do not reset the previous character.
    let mut previous: Option<(Edge, u8)> = None;
    let mut item = 0;
    let mut cuts = Vec::new();
    let mut marker = 0;
    let mut unit_cursor = 0;
    for (index, &offset) in data.breaks.typographic_starts().iter().enumerate() {
        let Some(ch) = data.text[offset as usize..].chars().next() else {
            continue;
        };
        while item < data.items.len() && data.items[item].text.end <= offset {
            item += 1;
        }
        if item == data.items.len() {
            break;
        }
        // Empty boxes with edges block spacing just like visible boxes.
        while marker < item {
            let candidate = &data.items[marker];
            if matches!(candidate.kind, crate::analysis::ItemKind::OpenInline { .. }) {
                let node = data.spacing_tree.item_node(marker) as usize;
                if node != 0 && !data.spacing_tree.has_content(node) {
                    let edges = data.boxes[node - 1].edges;
                    if [
                        edges.margin.inline_start,
                        edges.margin.inline_end,
                        edges.border.inline_start,
                        edges.border.inline_end,
                        edges.padding.inline_start,
                        edges.padding.inline_end,
                    ]
                    .iter()
                    .any(|v| *v != 0.0)
                    {
                        previous = None;
                    }
                }
            }
            marker += 1;
        }
        if matches!(
            data.items[item].kind,
            crate::analysis::ItemKind::OutOfFlow { .. }
        ) {
            continue;
        }
        if !matches!(data.items[item].kind, crate::analysis::ItemKind::Text) {
            previous = None;
            continue;
        }
        let gc = CodePointMapData::<GeneralCategory>::new().get(ch);
        if matches!(gc, GeneralCategory::Control) {
            previous = None;
            continue;
        }
        if gc == GeneralCategory::Format && ch != '\u{200b}' {
            continue;
        }
        while unit_cursor < data.units.len() && data.units[unit_cursor].text.end <= offset {
            unit_cursor += 1;
        }
        let level = data
            .units
            .get(unit_cursor)
            .map_or(data.base_level, |unit| unit.level);
        let edge = Edge {
            unit: unit_cursor as u32,
            punct: index as u32,
            box_node: data.spacing_tree.item_node(item),
            ..Default::default()
        };
        if let Some((prev, previous_level)) = previous
            && data.combine_at_text(offset).is_none()
        {
            // The lower embedding level controls the source pair's order,
            // including a nested LTR run inside an RTL paragraph.
            let space = if previous_level.min(level) % 2 == 1 {
                french_space(data, edge, prev)
            } else {
                french_space(data, prev, edge)
            };
            if space.is_some() {
                cuts.push(
                    data.breaks.graphemes[prev.punct as usize + 1]..=data.breaks.graphemes[index],
                );
            }
        }
        previous = if data.combine_at_text(offset).is_some() {
            None
        } else {
            Some((edge, level))
        };
    }
    let protected = |offset| {
        let index = cuts.partition_point(|range| *range.end() < offset);
        cuts.get(index).is_some_and(|range| range.contains(&offset))
    };
    for opportunity in &mut data.breaks.opportunities {
        if protected(opportunity.offset) {
            opportunity.class = crate::analysis::units::BreakClass::Prohibited;
            opportunity.min_content = false;
        }
    }
    for unit in &mut data.units {
        if protected(unit.text.end) {
            unit.break_after = crate::analysis::units::BreakClass::Prohibited;
            unit.emergency_min_content = false;
        }
    }
}

/// Space reserved after a visual unit, owned by its common ancestor with
/// the following unit. Descendant borders must exclude this reservation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Gap {
    pub(crate) assigned: u32,
    pub(crate) owner: usize,
    pub(crate) amount: LayoutUnit,
}

pub(super) fn owner(data: &ParagraphData, a: Edge, b: Edge) -> usize {
    data.spacing_tree
        .common(a.box_node as usize, b.box_node as usize)
}

pub(crate) fn exclude_from_boxes(
    data: &ParagraphData,
    records: &mut [super::fragments::FragmentRecord],
    gaps: &[Gap],
    sat: &mut Saturation,
) {
    use super::fragments::RecordKind;
    // Without gaps no box has a delta, so nothing below would change.
    if gaps.is_empty() {
        return;
    }
    let mut deltas = crate::hashing::FastMap::<usize, LayoutUnit>::default();
    for gap in gaps {
        let assigned = data.units[gap.assigned as usize]
            .parent_box
            .map_or(0, |b| b as usize + 1);
        if assigned == gap.owner {
            continue;
        }
        let value = deltas.entry(assigned).or_default();
        *value = value.add(gap.amount, sat);
        let value = deltas.entry(gap.owner).or_default();
        *value = value.sub(gap.amount, sat);
    }
    let mut boxes: Vec<_> = records
        .iter()
        .filter_map(|r| {
            if let RecordKind::InlineBox { box_index, .. } = r.kind {
                Some(box_index as usize + 1)
            } else {
                None
            }
        })
        .collect();
    boxes.sort_unstable();
    boxes.dedup();
    for &node in boxes.iter().rev() {
        if let Some(delta) = deltas.get(&node).copied() {
            let parent = data.boxes[node - 1].parent.map_or(0, |p| p as usize + 1);
            let value = deltas.entry(parent).or_default();
            *value = value.add(delta, sat);
        }
    }
    for record in records {
        if let RecordKind::InlineBox { box_index, .. } = record.kind
            && let Some(delta) = deltas.get(&(box_index as usize + 1))
        {
            record.inline_size = record.inline_size.sub(*delta, sat);
        }
    }
}

#[cfg(test)]
mod tests;

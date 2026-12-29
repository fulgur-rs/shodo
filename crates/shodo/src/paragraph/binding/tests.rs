use super::*;
use crate::accessibility::AccessibleLayout;
use crate::node::{InlineEdges, TextSource};
use crate::output::Fragment;
use crate::style::FontFamily;
use crate::{LayoutContext, ParagraphBuilder};

fn build(mapping: bool, source: TextSource, forced: bool) -> Paragraph {
    let limits = Limits::default();
    let fonts = crate::test_support::fonts::collection(&limits);
    fonts
        .register(crate::test_support::fonts::LATIN.to_vec())
        .unwrap();
    let mut style = ParagraphStyle::default();
    style.root.font_families = vec![FontFamily::Named("Noto Sans".into())];
    let mut builder = ParagraphBuilder::new(&style, &limits);
    builder
        .with_offset_mapping(mapping)
        .open_inline(NodeId(10), &style.root, InlineEdges::default())
        .push_text(source, "hello world")
        .close_inline();
    if forced {
        builder.push_forced_break(NodeId(12));
    }
    builder.build(&mut LayoutContext::new(), &fonts).unwrap()
}

fn dom() -> TextSource {
    TextSource::Dom {
        node: NodeId(11),
        offset: 4,
    }
}

#[test]
fn shared_data_has_independent_owners_and_tokens() {
    let original = build(true, dom(), false);
    let mapping = original.offset_mapping().unwrap();
    assert!(mapping.dom_to_text(NodeId(11), 4).is_some());
    let bound = original
        .try_rebind_nodes(|n| Some(NodeId(n.0 - 5)))
        .unwrap();
    assert!(Arc::ptr_eq(&original.data, &bound.data));
    assert_ne!(bound.id(), original.id());
    let mut cx = LayoutContext::new();
    for (p, other, node) in [
        (&original, &bound, 11),
        (&bound, &original, 6),
        (&original, &bound, 11),
    ] {
        let lines = p.break_all(&mut cx, &Default::default(), 48., &AtomicSizes::EMPTY);
        assert!(lines.len() > 1);
        assert!(matches!(
            other.next_line(
                &mut cx,
                lines[0].break_token(),
                &Default::default(),
                &LineConstraint::new(48.),
                &AtomicSizes::EMPTY
            ),
            LineResult::InvalidToken
        ));
        let owner = NodeId(node);
        assert_eq!(lines[0].owners().next().unwrap().0, owner);
        assert!(p.offset_mapping().unwrap().dom_to_text(owner, 4).is_some());
        assert!(
            lines[0]
                .fragments()
                .any(|f| matches!(f,Fragment::InlineBox(b) if b.node == NodeId(node-1)))
        );
        assert!(lines[0].fragments().any(|f| matches!(f,Fragment::GlyphRun(g) if g.node()==Some(owner) && g.source().unwrap().node()==owner)));
        assert_eq!(lines[0].paint_spans()[0].node, Some(owner));
        assert_eq!(
            AccessibleLayout::new(&lines).lines()[0].runs[0].node,
            Some(owner)
        );
        assert!(lines.iter().all(|line| line.break_token().para == p.id()));
    }
    assert_eq!(mapping.dom_to_text(NodeId(6), 4), None);
}

#[test]
fn generated_and_unmapped_text_keep_their_source_kind() {
    for mapping in [true, false] {
        let original = build(mapping, TextSource::Generated { node: NodeId(11) }, false);
        let p = original
            .try_rebind_nodes(|n| Some(NodeId(n.0 + 10)))
            .unwrap();
        let lines = p.break_all(
            &mut LayoutContext::new(),
            &Default::default(),
            200.,
            &AtomicSizes::EMPTY,
        );
        assert_eq!(lines[0].offset_mapping().is_some(), mapping);
        let glyph = lines[0]
            .fragments()
            .find_map(|f| {
                if let Fragment::GlyphRun(g) = f {
                    Some(g)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(glyph.node(), Some(NodeId(21)));
        assert_eq!(
            glyph.source(),
            mapping.then_some(TextSource::Generated { node: NodeId(21) })
        );
    }
}

#[test]
fn rejects_unsupported_or_inconsistent_owners() {
    let p = build(true, dom(), false);
    assert!(p.try_rebind_nodes(|n| (n.0 != 10).then_some(n)).is_none());
    assert!(p.try_rebind_nodes(|_| Some(NodeId(8))).is_none());
    assert!(
        p.try_rebind_nodes(|n| Some(NodeId(u64::MAX - 20 + n.0)))
            .is_none()
    );
    assert!(
        p.try_rebind_nodes(Some)
            .unwrap()
            .try_rebind_nodes(Some)
            .is_none()
    );
    assert!(build(true, dom(), true).try_rebind_nodes(Some).is_none());
}

#[test]
fn rejected_line_does_not_cross_bindings_on_retry() {
    let original = build(true, dom(), false);
    let rebound = original
        .try_rebind_nodes(|n| Some(NodeId(n.0 + 20)))
        .unwrap();
    let mut cx = LayoutContext::new();
    let mut constraint = LineConstraint::new(120.);
    let options = Default::default();
    for (trial, accepted, owner) in [
        (&original, &rebound, 31),
        (&rebound, &original, 11),
        (&rebound, &rebound, 31),
    ] {
        constraint.max_block_size = Some(0.);
        assert!(matches!(
            trial.next_line(
                &mut cx,
                trial.start_token(),
                &options,
                &constraint,
                &AtomicSizes::EMPTY
            ),
            LineResult::BlockSizeExceeded { .. }
        ));
        if trial.data.binding().is_some() {
            assert!(cx.completed.is_none());
        }
        constraint.max_block_size = None;
        let LineResult::Line(line) = accepted.next_line(
            &mut cx,
            accepted.start_token(),
            &options,
            &constraint,
            &AtomicSizes::EMPTY,
        ) else {
            panic!("expected an accepted line")
        };
        assert_eq!(line.owners().next().unwrap().0, NodeId(owner));
        assert_eq!(line.break_token().para, accepted.id());
    }
}

#[test]
fn font_change_requires_rebuilding() {
    let p = build(true, dom(), false);
    p.data
        .fonts
        .register(crate::test_support::fonts::ARABIC.to_vec())
        .unwrap();
    assert!(p.font_is_stale());
    assert!(p.try_rebind_nodes(Some).is_none());
}

#[test]
fn retained_line_owns_the_rebound_dataset_across_threads() {
    assert_eq!(size_of::<Paragraph>(), 2 * size_of::<usize>());
    let line = {
        let original = build(true, dom(), false);
        let p = original
            .try_rebind_nodes(|n| Some(NodeId(n.0 + 8)))
            .unwrap();
        p.break_all(
            &mut LayoutContext::new(),
            &Default::default(),
            200.,
            &AtomicSizes::EMPTY,
        )
        .pop()
        .unwrap()
    };
    std::thread::spawn(move || {
        let run = line
            .fragments()
            .find_map(|f| match f {
                Fragment::GlyphRun(g) => Some(g),
                _ => None,
            })
            .unwrap();
        assert_eq!(run.node(), Some(NodeId(19)));
        assert_eq!(
            run.source(),
            Some(TextSource::Dom {
                node: NodeId(19),
                offset: 4
            })
        );
        assert!(run.font_data().is_some());
        assert_eq!(line.text(), "hello world");
        assert!(run.glyphs().next().is_some());
        assert!(run.clusters().next().is_some());
    })
    .join()
    .unwrap();
}

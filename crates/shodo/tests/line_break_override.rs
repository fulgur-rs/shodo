mod common;

use common::*;
use shodo::geometry::WritingMode;
use shodo::node::{NodeId, TextSource};
use shodo::style::LineOptions;
use shodo::style::{
    InlineStyle, OverflowWrap, ParagraphStyle, TextCombineUpright, TextTransform, TextWrapMode,
    WhiteSpaceCollapse,
};
use shodo::{
    AtomicIntrinsics, AtomicSizes, LayoutContext, LineBreakOverride, LineConstraint, LineResult,
    ParagraphBuilder, SoftBreakOpportunity,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[test]
fn added_breaks_feed_layout_and_intrinsic_widths() {
    let plain = paragraph("abcd");
    let custom = build(&style(), |builder| {
        builder.with_line_break_override(|context| {
            if context.offset < context.text.len() {
                LineBreakOverride::Allow
            } else {
                LineBreakOverride::UseStandard
            }
        });
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
    });
    let options = LineOptions::default();
    let intrinsic = |paragraph: &shodo::Paragraph| {
        paragraph
            .intrinsic_sizes(
                &mut LayoutContext::new(),
                &options,
                &AtomicIntrinsics::EMPTY,
            )
            .min_content
    };
    assert_eq!(intrinsic(&plain), 40.0);
    assert_eq!(intrinsic(&custom), 10.0);
    assert_eq!(
        plain
            .break_all(
                &mut LayoutContext::new(),
                &options,
                15.0,
                &AtomicSizes::EMPTY
            )
            .len(),
        1
    );
    assert_eq!(
        custom
            .break_all(
                &mut LayoutContext::new(),
                &options,
                15.0,
                &AtomicSizes::EMPTY
            )
            .iter()
            .map(|line| line.text_range())
            .collect::<Vec<_>>(),
        vec![0..1, 1..2, 2..3, 3..4]
    );
}

#[test]
fn suppressing_a_standard_break_updates_intrinsic_width_and_layout() {
    let plain = paragraph("aa bb");
    let custom = build(&style(), |builder| {
        builder.with_line_break_override(|_| LineBreakOverride::Prohibit);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "aa bb");
    });
    let min = |paragraph: &shodo::Paragraph| {
        paragraph
            .intrinsic_sizes(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                &AtomicIntrinsics::EMPTY,
            )
            .min_content
    };
    assert_eq!(min(&plain), 20.0);
    assert_eq!(min(&custom), 50.0);
    assert_eq!(
        plain
            .break_all(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                25.0,
                &AtomicSizes::EMPTY,
            )
            .len(),
        2
    );
    assert_eq!(
        custom
            .break_all(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                25.0,
                &AtomicSizes::EMPTY,
            )
            .len(),
        1
    );
}

#[test]
fn delegation_preserves_standard_breaks() {
    let plain = paragraph("aa bb cc");
    let custom = build(&style(), |builder| {
        builder.with_line_break_override(|_| LineBreakOverride::UseStandard);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "aa bb cc");
    });
    let ranges = |paragraph: &shodo::Paragraph| {
        paragraph
            .break_all(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                25.0,
                &AtomicSizes::EMPTY,
            )
            .iter()
            .map(|line| line.text_range())
            .collect::<Vec<_>>()
    };
    assert_eq!(ranges(&plain), ranges(&custom));
}

#[test]
fn forced_break_and_nowrap_take_priority() {
    let mut no_wrap = style();
    no_wrap.root.text_wrap_mode = TextWrapMode::NoWrap;
    let nowrap = build(&no_wrap, |builder| {
        builder.with_line_break_override(|_| LineBreakOverride::Allow);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
    });
    assert_eq!(
        nowrap
            .break_all(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                15.0,
                &AtomicSizes::EMPTY,
            )
            .len(),
        1
    );

    let mut preserved = style();
    preserved.root.white_space_collapse = WhiteSpaceCollapse::Preserve;
    let forced = build(&preserved, |builder| {
        builder.with_line_break_override(|_| LineBreakOverride::Prohibit);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a\nb");
    });
    let lines = forced.break_all(
        &mut LayoutContext::new(),
        &LineOptions::default(),
        100.0,
        &AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].break_reason(), shodo::BreakReason::Forced);
}

#[test]
fn callback_only_sees_complete_graphemes_and_indivisible_transforms() {
    let visited = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::clone(&visited);
    let grapheme = build(&style(), |builder| {
        builder.with_line_break_override(move |context| {
            records.lock().unwrap().push(context.offset);
            LineBreakOverride::Allow
        });
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "a\u{301}b");
    });
    assert_eq!(*visited.lock().unwrap(), vec![3]);
    assert_eq!(
        grapheme
            .break_all(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                15.0,
                &AtomicSizes::EMPTY,
            )
            .iter()
            .map(|line| line.text_range())
            .collect::<Vec<_>>(),
        vec![0..3, 3..4]
    );

    let mut uppercase = style();
    uppercase.root.text_transform = TextTransform::Uppercase;
    let visited = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::clone(&visited);
    let transformed = build(&uppercase, |builder| {
        builder.with_line_break_override(move |context| {
            records.lock().unwrap().push(context.offset);
            LineBreakOverride::Allow
        });
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "ßa");
    });
    assert_eq!(transformed.text(), "SSA");
    assert_eq!(*visited.lock().unwrap(), vec![2]);
}

#[test]
fn first_line_alternate_uses_the_same_override() {
    let mut root = style();
    let mut first = root.root.clone();
    first.text_transform = TextTransform::Lowercase;
    root.first_line = Some(first);
    let visited = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::clone(&visited);
    let custom = build(&root, |builder| {
        builder.with_line_break_override(move |context| {
            records
                .lock()
                .unwrap()
                .push((context.text.to_owned(), context.offset));
            LineBreakOverride::Allow
        });
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "İa");
    });
    assert_eq!(custom.text(), "İa");
    assert_eq!(
        *visited.lock().unwrap(),
        vec![("İa".to_owned(), 2), ("i\u{307}a".to_owned(), 3)]
    );
    let options = LineOptions::default();
    let greedy = custom.break_all(
        &mut LayoutContext::new(),
        &options,
        15.0,
        &AtomicSizes::EMPTY,
    );
    assert_eq!(greedy.len(), 2);
    let plan = custom.plan_breaks(
        &mut LayoutContext::new(),
        &options,
        15.0,
        &AtomicSizes::EMPTY,
    );
    let mut constraint = LineConstraint::new(15.0);
    constraint.break_plan = Some(&plan);
    let LineResult::Line(planned) = custom.next_line(
        &mut LayoutContext::new(),
        custom.start_token(),
        &options,
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("expected first line");
    };
    assert_eq!(planned.break_token(), greedy[0].break_token());
}

#[test]
fn combined_text_has_no_internal_override_boundary() {
    let mut root = style();
    root.writing_mode = WritingMode::VerticalRl;
    root.root.text_combine_upright = TextCombineUpright::All;
    let visited = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::clone(&visited);
    let combined = build(&root, |builder| {
        builder.with_line_break_override(move |context| {
            records.lock().unwrap().push(context.offset);
            LineBreakOverride::Allow
        });
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "12");
    });
    assert!(visited.lock().unwrap().is_empty());
    let lines = combined.break_all(
        &mut LayoutContext::new(),
        &LineOptions::default(),
        5.0,
        &AtomicSizes::EMPTY,
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text_range(), 0..2);
    assert_eq!(lines[0].inline_size(), 10.0);
}

#[test]
fn emergency_breaks_can_be_suppressed_without_changing_the_default() {
    let mut root = style();
    root.root.overflow_wrap = OverflowWrap::Anywhere;
    let plain = build(&root, |builder| {
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
    });
    let visited = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::clone(&visited);
    let custom = build(&root, |builder| {
        builder.with_line_break_override(move |context| {
            records.lock().unwrap().push(context.standard);
            LineBreakOverride::Prohibit
        });
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
    });
    assert!(
        visited
            .lock()
            .unwrap()
            .contains(&SoftBreakOpportunity::Emergency)
    );
    let count = |paragraph: &shodo::Paragraph| {
        paragraph
            .break_all(
                &mut LayoutContext::new(),
                &LineOptions::default(),
                15.0,
                &AtomicSizes::EMPTY,
            )
            .len()
    };
    assert_eq!(count(&plain), 4);
    assert_eq!(count(&custom), 1);
}

#[test]
fn layout_cache_and_break_plans_keep_paragraphs_separate() {
    let plain = paragraph("abcd");
    let custom = build(&style(), |builder| {
        builder.with_line_break_override(|_| LineBreakOverride::Allow);
        builder.push_text(TextSource::Generated { node: NodeId(1) }, "abcd");
    });
    let options = LineOptions::default();
    let mut cx = LayoutContext::new();
    for (paragraph, expected) in [(&plain, 1), (&custom, 4), (&plain, 1)] {
        assert_eq!(
            paragraph
                .break_all(&mut cx, &options, 15.0, &AtomicSizes::EMPTY)
                .len(),
            expected
        );
    }
    let plan = custom.plan_breaks(&mut cx, &options, 15.0, &AtomicSizes::EMPTY);
    let mut constraint = LineConstraint::new(15.0);
    constraint.break_plan = Some(&plan);
    let LineResult::Line(line) = custom.next_line(
        &mut cx,
        custom.start_token(),
        &options,
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("expected custom line");
    };
    assert_eq!(line.text_range(), 0..1);
    let LineResult::Line(line) = plain.next_line(
        &mut cx,
        plain.start_token(),
        &options,
        &constraint,
        &AtomicSizes::EMPTY,
    ) else {
        panic!("expected plain line");
    };
    assert_eq!(line.text_range(), 0..4);
}

#[test]
fn first_line_break_analysis_runs_during_context_free_analysis() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let style = ParagraphStyle {
        first_line: Some(InlineStyle::default()),
        ..Default::default()
    };
    let mut builder = ParagraphBuilder::new(&style, &Default::default());
    builder.with_line_break_override(move |_| {
        observed.fetch_add(1, Ordering::Relaxed);
        LineBreakOverride::UseStandard
    });
    builder.push_text(TextSource::Generated { node: NodeId(1) }, "a b");

    let _analysis = builder.analyze().unwrap();

    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[test]
fn contexts_tell_out_of_flow_boxes_from_atomic_inlines() {
    // A length-changing transform moves the objects in the processed text,
    // and a `::first-line` alternate builds its own text.
    let mut uppercase = style();
    uppercase.root.text_transform = TextTransform::Uppercase;
    let mut first_line = style();
    let mut first = first_line.root.clone();
    first.text_transform = TextTransform::Uppercase;
    first_line.first_line = Some(first);
    for (paragraph, texts) in [
        (style(), vec!["ß\u{FFFC}\u{FFFC}b\u{FFFC}c"]),
        (uppercase, vec!["SS\u{FFFC}\u{FFFC}B\u{FFFC}C"]),
        (
            first_line,
            vec![
                "ß\u{FFFC}\u{FFFC}b\u{FFFC}c",
                "SS\u{FFFC}\u{FFFC}B\u{FFFC}C",
            ],
        ),
    ] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        build(&paragraph, move |builder| {
            builder.with_line_break_override(move |context| {
                let objects: Vec<_> = context
                    .text
                    .char_indices()
                    .filter(|(_, c)| *c == '\u{FFFC}')
                    .map(|(i, _)| context.is_out_of_flow(i))
                    .collect();
                record
                    .lock()
                    .unwrap()
                    .push((context.text.to_owned(), objects));
                LineBreakOverride::UseStandard
            });
            builder.push_text(TextSource::Generated { node: NodeId(1) }, "ß");
            builder.push_out_of_flow(NodeId(2), shodo::node::OutOfFlowKind::Float);
            builder.push_atomic(NodeId(3), &style().root, Default::default());
            builder.push_text(TextSource::Generated { node: NodeId(4) }, "b");
            builder.push_out_of_flow(NodeId(5), shodo::node::OutOfFlowKind::Absolute);
            builder.push_text(TextSource::Generated { node: NodeId(6) }, "c");
        });
        let seen = seen.lock().unwrap();
        let mut seen_texts: Vec<_> = seen.iter().map(|(text, _)| text.as_str()).collect();
        seen_texts.dedup();
        assert_eq!(seen_texts, texts);
        for (_, objects) in seen.iter() {
            assert_eq!(objects, &[true, false, true]);
        }
    }
}

#[test]
fn a_new_context_has_no_out_of_flow_boxes() {
    let text = "a\u{FFFC}b";
    let context = shodo::LineBreakContext::new(text, 1, SoftBreakOpportunity::Prohibited);
    assert_eq!(context.text, text);
    assert_eq!(context.offset, 1);
    assert_eq!(context.standard, SoftBreakOpportunity::Prohibited);
    assert!(!context.is_out_of_flow(1));
    let starts = [1];
    let context = context.with_out_of_flow(&starts);
    assert!(context.is_out_of_flow(1));
    assert!(!context.is_out_of_flow(0));
    assert_eq!(context.offset, 1);
}

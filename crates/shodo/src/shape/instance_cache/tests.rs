use super::*;
use crate::font::FontCollection;
use crate::limits::Limits;
use std::cell::Cell;

fn found() -> FontMatch {
    FontMatch {
        id: FontCollection::new(&Limits::default()).primary_font(),
        variations: vec![],
        embolden: false,
        skew: None,
    }
}

fn prepared(style: &InlineStyle) -> Resolved {
    (
        skrifa::instance::Location::default(),
        Arc::new(RunInstance {
            language: style.lang.clone(),
            ..Default::default()
        }),
        style.font_size,
    )
}

#[test]
fn instance_style_keys_keep_signed_zero_and_nan_payloads() {
    let found = found();
    for (a, b, expected) in [
        (0.0, -0.0, false),
        (f32::NAN, f32::NAN, true),
        (f32::NAN, f32::from_bits(0x7fc0_0001), false),
    ] {
        let a = InlineStyle {
            font_size: a,
            ..Default::default()
        };
        let b = InlineStyle {
            font_size: b,
            ..Default::default()
        };
        assert_eq!(
            Key {
                found: &found,
                style: a.instance_inputs(),
                script: *b"Latn"
            }
            .matches(Key {
                found: &found,
                style: b.instance_inputs(),
                script: *b"Latn"
            }),
            expected
        );
    }
}

#[test]
fn entry_limit_evicts_and_cache_drop_releases_retained_instances() {
    let found = found();
    let styles: Vec<_> = (0..9)
        .map(|i| InlineStyle {
            font_size: 16.0 + i as f32,
            ..Default::default()
        })
        .collect();
    let features = Arc::default();
    let mut warnings = WarningSink::default();
    let mut cache = InstanceCache::default();
    let mut weak = Vec::new();
    for style in &styles {
        let value = cache.resolve(
            Key {
                found: &found,
                style: style.instance_inputs(),
                script: *b"Latn",
            },
            &features,
            &mut warnings,
            || (prepared(style), None, true),
        );
        weak.push(Arc::downgrade(&value.1));
    }
    assert!(weak[0].upgrade().is_none());
    assert!(weak[1..].iter().all(|value| value.upgrade().is_some()));
    assert_eq!(cache.entries.iter().flatten().count(), 8);
    drop(cache);
    assert!(weak.iter().all(|value| value.upgrade().is_none()));
}

#[test]
fn byte_limit_evicts_before_entry_limit_and_oversized_results_are_not_retained() {
    let found = found();
    let styles: Vec<_> = (0..3)
        .map(|i| InlineStyle {
            lang: Some(format!("{i}{}", "a".repeat(7000))),
            ..Default::default()
        })
        .collect();
    let features = Arc::default();
    let mut warnings = WarningSink::default();
    let mut cache = InstanceCache::default();
    let mut weak = Vec::new();
    for style in &styles {
        let value = cache.resolve(
            Key {
                found: &found,
                style: style.instance_inputs(),
                script: *b"Latn",
            },
            &features,
            &mut warnings,
            || (prepared(style), None, true),
        );
        weak.push(Arc::downgrade(&value.1));
        assert!(cache.bytes <= BYTES);
    }
    assert!(weak[0].upgrade().is_none());
    assert_eq!(cache.entries.iter().flatten().count(), 2);
    let large = InlineStyle {
        lang: Some("a".repeat(BYTES + 1)),
        ..Default::default()
    };
    let weak = {
        let value = cache.resolve(
            Key {
                found: &found,
                style: large.instance_inputs(),
                script: *b"Latn",
            },
            &features,
            &mut warnings,
            || (prepared(&large), None, true),
        );
        assert!(matches!(value, Cached::Owned(_)));
        Arc::downgrade(&value.1)
    };
    assert!(weak.upgrade().is_none());
    let style = InlineStyle::default();
    let features: Arc<[harfrust::Feature]> =
        vec![
            harfrust::Feature::new(harfrust::Tag::new(b"liga"), 0, ..);
            BYTES / size_of::<harfrust::Feature>() + 1
        ]
        .into();
    assert!(matches!(
        cache.resolve(
            Key {
                found: &found,
                style: style.instance_inputs(),
                script: *b"Latn"
            },
            &features,
            &mut warnings,
            || (prepared(&style), None, true)
        ),
        Cached::Owned(_)
    ));
}

#[test]
fn face_with_heap_coordinates_is_not_cached_even_when_default_slice_is_empty() {
    let found = found();
    let style = InlineStyle::default();
    let features = Arc::default();
    let calls = Cell::new(0);
    let mut cache = InstanceCache::default();
    for _ in 0..2 {
        let value = cache.resolve(
            Key {
                found: &found,
                style: style.instance_inputs(),
                script: *b"Latn",
            },
            &features,
            &mut WarningSink::default(),
            || {
                calls.set(calls.get() + 1);
                (prepared(&style), None, false)
            },
        );
        assert!(matches!(value, Cached::Owned(_)));
    }
    assert_eq!(calls.get(), 2);
    assert_eq!(cache.bytes, 0);
}

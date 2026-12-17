use shodo::font::{FontCollection, FontOptions};
use shodo::limits::Limits;

#[test]
fn document_policy_follows_the_shared_root_across_forks_and_clones() {
    let limits = Limits::default();
    for (system_fonts, bundled_only) in [(false, true), (true, false)] {
        let shared = FontCollection::with_options(
            &limits,
            FontOptions {
                system_fonts,
                ..Default::default()
            },
        );
        let document = FontCollection::for_document(&shared, &limits);
        let sibling = FontCollection::for_document(&document, &limits);
        for fonts in [shared.clone(), document, sibling] {
            assert_eq!(fonts.is_bundled_only(), bundled_only);
        }
    }
}

#[test]
fn default_policy_follows_the_system_fonts_feature() {
    let fonts = FontCollection::new(&Limits::default());
    assert_eq!(fonts.is_bundled_only(), !cfg!(feature = "system-fonts"));
}

#[test]
fn whole_pixel_metrics_follow_the_shared_root_and_round_every_face() {
    let limits = Limits::default();
    let font = include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf").to_vec();
    // The Latin fixture has hhea extents 1069/293 units at UPEM 1000, so at
    // 10px its ascent is 10.69px and its descent 2.93px.
    for (whole_pixel_metrics, expected) in [(false, (10.69, 2.93)), (true, (11.0, 3.0))] {
        let shared = FontCollection::with_options(
            &limits,
            FontOptions {
                system_fonts: false,
                whole_pixel_metrics,
                ..Default::default()
            },
        );
        let document = FontCollection::for_document(&shared, &limits);
        let id = document
            .register_face(
                font.clone(),
                0,
                shodo::font::FontFaceDescriptor {
                    family: "Fixture".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let metrics = document.metrics(id, 10.0);
        assert!(
            (metrics.ascent - expected.0).abs() < 1e-3
                && (metrics.descent - expected.1).abs() < 1e-3,
            "{whole_pixel_metrics}: {metrics:?}"
        );
    }
}

#[test]
fn shared_storage_preserves_identity_and_charges_each_registration() {
    use shodo::font::{FontFaceDescriptor, SharedFontBytes};
    use std::sync::Arc;
    let data = Arc::new(include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf").to_vec());
    let slice: Arc<[u8]> = Arc::from(data.as_slice());
    for (bytes, ptr) in [
        (SharedFontBytes::from(data.clone()), data.as_ptr()),
        (slice.clone().into(), slice.as_ptr()),
    ] {
        let limits = Limits {
            max_layer_blob_bytes: Some(2 * data.len() as u64),
            ..Default::default()
        };
        let root = FontCollection::new(&limits);
        let fonts = FontCollection::for_document(&root, &limits);
        let a = fonts.register_shared(bytes.clone()).unwrap();
        let descriptor = FontFaceDescriptor {
            family: "Latin".into(),
            ..Default::default()
        };
        let b = fonts
            .register_shared_face(bytes.clone(), 0, descriptor.clone())
            .unwrap();
        for id in [a, b] {
            assert_eq!(fonts.font_data(id).unwrap().data.data().as_ptr(), ptr);
            assert!(root.font_data(id).is_none());
        }
        let before = fonts.generations();
        assert!(fonts.register_shared_face(bytes, 0, descriptor).is_err());
        assert_eq!(before, fonts.generations());
    }
}

#[test]
fn shared_vectors_charge_capacity_but_owned_files_discard_spare_bytes() {
    use shodo::font::{FontError, FontFaceDescriptor};
    use shodo::limits::LimitKind;
    use std::sync::Arc;

    let file = include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf");
    let padded = || {
        let mut bytes = Vec::with_capacity(file.len() + 4096);
        bytes.extend_from_slice(file);
        bytes
    };
    let bytes = Arc::new(padded());
    let capacity = bytes.capacity() as u64;
    let layer = |budget| {
        let limits = Limits {
            max_layer_blob_bytes: Some(budget),
            ..Default::default()
        };
        FontCollection::for_document(&FontCollection::new(&limits), &limits)
    };
    let descriptor = || FontFaceDescriptor {
        family: "Latin".into(),
        ..Default::default()
    };
    for single in [false, true] {
        let register = |fonts: &FontCollection| {
            if single {
                fonts.register_shared_face(bytes.clone().into(), 0, descriptor())
            } else {
                fonts.register_shared(bytes.clone().into())
            }
        };
        let short = layer(capacity - 1);
        let before = short.generations();
        assert!(
            matches!(register(&short), Err(FontError::Limit(e)) if e.kind == LimitKind::LayerBlobBytes)
        );
        assert_eq!(short.generations(), before);
        let exact = layer(capacity);
        let id = register(&exact).unwrap();
        assert_eq!(
            exact.font_data(id).unwrap().data.data().as_ptr(),
            bytes.as_ptr()
        );
    }
    let owned = layer(2 * file.len() as u64);
    owned.register(padded()).unwrap();
    owned
        .register_shared_face(padded().into(), 0, descriptor())
        .unwrap();
}

use shodo::font::{FontCollection, FontFaceDescriptor, FontOptions};
use shodo::geometry::Direction;
use shodo::limits::Limits;
use shodo::style::{FontFamily, ParagraphStyle};
use shodo::{LayoutContext, RichText};

const LATIN: &[u8] = include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf");
const VARIABLE: &[u8] = include_bytes!("../../../dev/fixtures/assets/fonts/emoji-mono.ttf");
const ARABIC: &[u8] = include_bytes!("../../../dev/fixtures/assets/fonts/arabic.ttf");

fn paragraph(font: &[u8], direction: Direction, text: &str) -> shodo::Paragraph {
    let limits = Limits::default();
    let fonts = FontCollection::with_options(
        &limits,
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    fonts
        .register_face(
            font.to_vec(),
            0,
            FontFaceDescriptor {
                family: "Fixture".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut style = ParagraphStyle::default();
    style.direction = direction;
    style.root.direction = direction;
    style.root.font_families = vec![FontFamily::Named("Fixture".into())];
    RichText::with_limits(&style, &limits)
        .push(text, &style.root)
        .build(&mut LayoutContext::new(), &fonts)
        .unwrap()
}

#[test]
fn fixed_font_accepts_ascii_digits_only_when_the_measured_width_fits() {
    let p = paragraph(LATIN, Direction::Ltr, "111");
    let raw = p.direct_cells("111", 100.).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].3.len(), 3);
    let width = raw[0].2;
    assert!(p.direct_cells("111", width).is_some());
    assert!(p.direct_cells("111", width - 0.01).is_none());
}

#[test]
fn variable_face_declines_the_same_ascii_digits() {
    assert!(
        paragraph(VARIABLE, Direction::Ltr, "111")
            .direct_cells("111", 100.)
            .is_none()
    );
}

#[test]
fn rtl_declines_ascii_digits_and_arabic_text() {
    assert!(
        paragraph(LATIN, Direction::Rtl, "111")
            .direct_cells("111", 100.)
            .is_none()
    );
    assert!(
        paragraph(ARABIC, Direction::Rtl, "سلام")
            .direct_cells("سلام", 100.)
            .is_none()
    );
}

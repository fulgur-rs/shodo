use shodo::font::{FontCollection, FontFaceDescriptor, FontOptions};
use shodo::geometry::Direction;
use shodo::limits::Limits;
use shodo::style::{FontFamily, ParagraphStyle};
use shodo::{LayoutContext, RichText};

const LATIN: &[u8] = include_bytes!("../../../dev/fixtures/assets/fonts/latin.ttf");
const VARIABLE: &[u8] = include_bytes!("../../../dev/fixtures/assets/fonts/emoji-mono.ttf");
const ARABIC: &[u8] = include_bytes!("../../../dev/fixtures/assets/fonts/arabic.ttf");

fn paragraph(font: &[u8], direction: Direction, text: &str) -> shodo::Paragraph {
    styled(font, direction, text, |_| {})
}

fn styled(
    font: &[u8],
    direction: Direction,
    text: &str,
    configure: impl FnOnce(&mut ParagraphStyle),
) -> shodo::Paragraph {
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
    style.root.white_space_collapse = shodo::style::WhiteSpaceCollapse::Preserve;
    style.direction = direction;
    style.root.direction = direction;
    style.root.font_families = vec![FontFamily::Named("Fixture".into())];
    configure(&mut style);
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
    assert_eq!(raw[0].glyphs.len(), 3);
    let width = raw[0].advance;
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

#[test]
fn direct_glyphs_match_full_layout_across_forced_breaks() {
    let text = "item 12\n34";
    let p = paragraph(LATIN, Direction::Ltr, text);
    let cells = p.direct_cells(text, 100.).unwrap();
    let lines = p.break_all(
        &mut LayoutContext::new(),
        &Default::default(),
        100.,
        &shodo::AtomicSizes::EMPTY,
    );
    assert_eq!(cells.len(), 2);
    assert_eq!(cells.len(), lines.len());
    for (cell, line) in cells.iter().zip(lines) {
        assert_eq!(cell.advance, line.inline_size());
        let mut glyphs = Vec::new();
        for fragment in line.fragments() {
            if let shodo::Fragment::GlyphRun(run) = fragment {
                let face = run.font_data().unwrap();
                assert_eq!(face.index, cell.font.index);
                assert_eq!(face.data.id(), cell.font.data.id());
                glyphs.extend(run.glyphs().map(|g| (g.id, g.advance)));
            }
        }
        assert!(cell.glyphs.iter().map(|g| (g.id, g.advance)).eq(glyphs));
    }
}

#[test]
fn unsupported_cells_decline_the_entire_batch() {
    for text in [
        "aa\n",
        "aa\n b",
        "aa\nb ",
        "aa\nb!",
        "aa\n012345678901234567890123456789012",
    ] {
        assert!(
            paragraph(LATIN, Direction::Ltr, text)
                .direct_cells(text, 1000.)
                .is_none()
        );
    }
}

#[test]
fn returns_the_resolved_size_used_by_full_layout() {
    use shodo::style::{FontMetricKind, FontSizeAdjust};
    let p = styled(LATIN, Direction::Ltr, "111", |style| {
        style.root.font_size = 16.;
        style.root.font_size_adjust = Some(FontSizeAdjust {
            metric: FontMetricKind::ExHeight,
            value: 0.75,
        });
    });
    let lines = p.break_all(
        &mut LayoutContext::new(),
        &Default::default(),
        100.,
        &shodo::AtomicSizes::EMPTY,
    );
    let size = lines[0]
        .fragments()
        .find_map(|f| match f {
            shodo::Fragment::GlyphRun(r) => Some(r.font_size()),
            _ => None,
        })
        .unwrap();
    assert_ne!(size, 16.);
    assert_eq!(p.direct_cells("111", 100.).unwrap()[0].font_size, size);
}

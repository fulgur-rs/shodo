//! Export shaped glyphs to an external renderer: measure a label, lay it out
//! from the same `Paragraph`, then write an SVG from each glyph run's font
//! bytes, glyph IDs and positions. Nothing is shaped twice, so the measured
//! width, the SVG and any other backend fed from these runs agree exactly.
//!
//! ```sh
//! cargo run -p shodo --example glyph_export -- path/to/font.ttf "Hello, shodo" > out.svg
//! ```
//!
//! Without a font path the deterministic missing-font fallback is used: the
//! glyph table is still printed (to stderr), but its runs have no outlines.
use shodo::font::{FontCollection, FontFaceDescriptor, FontOptions};
use shodo::geometry::{PhysicalConverter, PhysicalSize};
use shodo::limits::Limits;
use shodo::style::{FontFamily, InlineStyle, LineOptions, ParagraphStyle};
use shodo::{AtomicIntrinsics, AtomicSizes, Fragment, LayoutContext, RichText};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::fmt::Write as _;

/// Collects an outline as SVG path data in skrifa's y-up font space.
struct SvgPen(String);

impl OutlinePen for SvgPen {
    fn move_to(&mut self, x: f32, y: f32) {
        let _ = write!(self.0, "M{x} {y}");
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let _ = write!(self.0, "L{x} {y}");
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let _ = write!(self.0, "Q{x1} {y1} {x} {y}");
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let _ = write!(self.0, "C{x1} {y1} {x2} {y2} {x} {y}");
    }
    fn close(&mut self) {
        self.0.push('Z');
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let font_path = args.next();
    let text = args.next().unwrap_or_else(|| "Hello, shodo".into());

    let limits = Limits::default();
    let fonts = FontCollection::with_options(
        &limits,
        FontOptions {
            system_fonts: false,
            ..Default::default()
        },
    );
    let mut style = InlineStyle {
        font_size: 32.0,
        ..InlineStyle::default()
    };
    if let Some(path) = font_path {
        fonts.register_face(
            std::fs::read(path)?,
            0,
            FontFaceDescriptor {
                family: "Example".into(),
                ..Default::default()
            },
        )?;
        style.font_families = vec![FontFamily::Named("Example".into())];
    }
    let paragraph_style = ParagraphStyle {
        root: style.clone(),
        ..ParagraphStyle::default()
    };

    // 1. Measure. `max_content` is the maximum inline size with soft wrapping
    // disabled and forced breaks preserved.
    let mut cx = LayoutContext::new();
    let paragraph = RichText::with_limits(&paragraph_style, &limits)
        .push(&text, &style)
        .build(&mut cx, &fonts)?;
    let options = LineOptions::default();
    let width = paragraph
        .intrinsic_sizes(&mut cx, &options, &AtomicIntrinsics::EMPTY)
        .max_content;

    // 2. Lay out the same paragraph at that width: one line, same glyphs.
    let lines = paragraph.break_all(&mut cx, &options, width, &AtomicSizes::EMPTY);
    let height: f32 = lines.iter().map(|line| line.block_size()).sum();
    let container = PhysicalSize { width, height };

    // 3. Export every glyph run. Each run has one face, size and variation
    //    location; `font_data` returns the face's bytes and collection index.
    let mut paths = String::new();
    for line in &lines {
        let converter =
            PhysicalConverter::new(line.writing_mode(), line.used_direction(), container);
        for fragment in line.fragments() {
            let Fragment::GlyphRun(run) = fragment else {
                continue;
            };
            let Some(data) = run.font_data() else {
                continue;
            };
            eprintln!(
                "run: font {:?} (face index {} in {} bytes), {} px, {} glyphs",
                run.font(),
                data.index,
                data.data.as_ref().len(),
                run.font_size(),
                run.glyphs().len(),
            );
            let font = FontRef::from_index(data.data.as_ref(), data.index)?;
            let outlines = font.outline_glyphs();
            let size = Size::new(run.font_size());
            let location = LocationRef::new(run.normalized_coords());
            // Outline axes to physical axes, the same for every glyph of the run.
            let t = run.glyph_transform();
            let (xx, xy) = converter.vector(t.inline_x, t.block_x);
            let (yx, yy) = converter.vector(t.inline_y, t.block_y);
            for (index, glyph) in run.glyphs().enumerate() {
                eprintln!(
                    "  glyph {:>5} at inline {:>8.3}, advance {:>7.3}",
                    glyph.id, glyph.inline_position, glyph.advance
                );
                let Some(outline) = outlines.get(GlyphId::new(glyph.id)) else {
                    continue;
                };
                let mut pen = SvgPen(String::new());
                outline.draw(DrawSettings::unhinted(size, location), &mut pen)?;
                if pen.0.is_empty() {
                    continue; // e.g. a space
                }
                // Includes the line's block offset; RTL and vertical flow too.
                let (x, y) = run
                    .physical_origin(index, container)
                    .expect("index is within the run");
                // skrifa outlines are y-up; shodo's outline axes are y-down.
                let _ = writeln!(
                    paths,
                    r#"  <path transform="matrix({xx} {xy} {yx} {yy} {x} {y}) scale(1 -1)" d="{}"/>"#,
                    pen.0
                );
            }
        }
    }
    println!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );
    print!("{paths}");
    println!("</svg>");
    eprintln!("measured width {width} px, {} line(s)", lines.len());
    Ok(())
}

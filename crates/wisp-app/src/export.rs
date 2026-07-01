//! Export the current note to a standalone file.
//!
//! - **Markdown**: the note's body verbatim — wisp already stores notes as
//!   plain Markdown on disk, so this is a copy-out.
//! - **HTML**: a self-contained document via [`wisp_md::to_html`].
//! - **PDF**: the note is rendered to pixels (offscreen flux surface) and
//!   embedded in a one-page PDF via [`printpdf`].
//!   
//!   These are headless paths: no window, no event loop.

use std::fs;
use std::io::BufWriter;
use std::path::Path;

use printpdf::{ImageTransform, Mm, PdfDocument};
use wisp_core::Note;
use wisp_render::{flux, ImageCache, TextEngine, Theme};

use crate::page;

/// The format the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Markdown,
    Html,
    Pdf,
}

impl Format {
    /// Parse a CLI format name (`"md"`, `"html"`, `"pdf"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "md" | "markdown" => Some(Format::Markdown),
            "html" | "htm" => Some(Format::Html),
            "pdf" => Some(Format::Pdf),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Markdown => "md",
            Format::Html => "html",
            Format::Pdf => "pdf",
        }
    }
}

/// Render the current note (or the bundled SAMPLE when `note` is None) into a
/// file at `out` in the requested `format`. Returns the byte size written.
pub fn render_to_file(note: Option<&Note>, format: Format, out: &Path) -> Result<u64, String> {
    let body = note.map(|n| n.body.as_str()).unwrap_or(page::SAMPLE);
    match format {
        Format::Markdown => {
            write_bytes(out, body.as_bytes()).map_err(|e| format!("markdown export failed: {e}"))
        }
        Format::Html => {
            let html = wisp_md::to_html(body);
            write_bytes(out, html.as_bytes()).map_err(|e| format!("html export failed: {e}"))
        }
        Format::Pdf => {
            let png = render_note_png(note).map_err(|e| format!("pdf rasterize failed: {e}"))?;
            write_pdf(out, &png, PDF_W, PDF_H).map_err(|e| format!("pdf write failed: {e}"))
        }
    }
}

/// Render a note to in-memory PNG bytes (used by the PDF exporter).
fn render_note_png(note: Option<&Note>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let body_owned: String;
    let body = match note {
        Some(n) => n.body.as_str(),
        None => {
            body_owned = page::SAMPLE.to_string();
            body_owned.as_str()
        }
    };
    let theme = Theme::light();
    let device = wisp_render::headless_device()?;
    let surface = flux::Surface::offscreen(&device, PDF_W, PDF_H)?;
    let canvas = flux::Canvas::new(&surface)?;
    let engine = TextEngine::new(&device)?;
    let images = ImageCache::new();

    let frame = surface.begin_frame()?;
    engine.frame_reset();
    canvas.begin(&frame, Some(theme.background.to_flux()))?;
    let doc = wisp_md::parse_md(body);
    page::paint_note(
        &canvas,
        &engine,
        theme,
        &doc,
        None, // no caret in export
        None, // no selection
        None, // no preedit
        &[],  // no find highlights
        &images,
        PDF_W as f32,
        0.0,
        &page::Layout::DEFAULT,
        None,
        None,
        None,
        false,
    );
    canvas.end();
    frame.submit()?;

    let mut pixels = vec![0u8; (PDF_W * PDF_H * 4) as usize];
    surface.read_pixels(&mut pixels)?;
    let mut bytes = Vec::new();
    encode_png(&pixels, PDF_W, PDF_H, &mut bytes)?;
    Ok(bytes)
}

/// PDF page dimensions, in physical pixels at the offscreen scale. The page
/// is A4-portrait-ish (1600×2200), enough for a one-pager note.
const PDF_W: u32 = 1600;
const PDF_H: u32 = 2200;

fn write_pdf(
    out: &Path,
    png_bytes: &[u8],
    w: u32,
    h: u32,
) -> Result<u64, Box<dyn std::error::Error>> {
    // Decode the PNG via printpdf's bundled `image` crate (it is a different
    // version from the `image` wisp uses elsewhere, so we round-trip through
    // the encoded PNG to avoid a type mismatch between the two).
    let dyn_img = printpdf::image_crate::load_from_memory_with_format(
        png_bytes,
        printpdf::image_crate::ImageFormat::Png,
    )?;
    let pdf_image = printpdf::Image::from_dynamic_image(&dyn_img);
    // A4 portrait: 210 x 297 mm. Margins of 10mm leave 190 x 277 mm.
    let doc = PdfDocument::empty("wisp note");
    let (page, _initial_layer) = doc.add_page(Mm(210.0), Mm(297.0), "Layer 1");
    let layer = doc.get_page(page).add_layer("Layer 1");
    // Fit the image into the margins, preserving aspect ratio.
    let max_w_mm = 190.0;
    let max_h_mm = 277.0;
    let ratio = (w as f32 / max_w_mm).max(h as f32 / max_h_mm);
    let target_w_mm = w as f32 / ratio;
    let target_h_mm = h as f32 / ratio;
    // DPI that makes the source image render at the target size on a 1x1 PDF
    // square: printpdf scales `image_pt = px / dpi * 1pt` and then we further
    // scale to the target mm.
    let dpi = 96.0;
    let image_w_pt = (w as f32) * 72.0 / dpi;
    let target_w_pt = target_w_mm * 72.0 / 25.4;
    let scale_x = target_w_pt / image_w_pt;
    let scale_y = scale_x; // aspect-preserving
    let x_offset_mm = (210.0 - target_w_mm) * 0.5;
    let y_offset_mm = (297.0 - target_h_mm) * 0.5;
    pdf_image.add_to_layer(
        layer,
        ImageTransform {
            translate_x: Some(Mm(x_offset_mm)),
            translate_y: Some(Mm(y_offset_mm)),
            rotate: None,
            scale_x: Some(scale_x),
            scale_y: Some(scale_y),
            dpi: Some(dpi),
        },
    );

    let mut writer = BufWriter::new(fs::File::create(out)?);
    doc.save(&mut writer)?;
    drop(writer);
    fs::metadata(out).map(|m| m.len()).map_err(Into::into)
}

/// PNG-encode RGBA pixels using the `png` crate.
fn encode_png(rgba: &[u8], w: u32, h: u32, out: &mut Vec<u8>) -> Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(out, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(rgba)?;
    Ok(())
}

fn write_bytes(out: &Path, data: &[u8]) -> std::io::Result<u64> {
    fs::write(out, data)?;
    fs::metadata(out).map(|m| m.len())
}

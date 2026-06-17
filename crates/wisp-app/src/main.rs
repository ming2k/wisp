//! wisp — a WYSIWYG note-taking app on the flux graphics stack.
//!
//! Usage:
//!   wisp                          open the app window (M2)
//!   wisp --png [PATH]             headless: render a sample note to a PNG (M1/M3)
//!   wisp --png-media [P]          headless: render a note with an embedded image (M6)
//!   wisp --png-chrome [P]         headless: render the chrome alone
//!   wisp --export md|html|pdf [P] export the current note (or SAMPLE) (M7)
//!
//! The windowed and headless paths share one page painter (`page`), so what
//! the PNG shows is what the window shows.

mod chrome;
mod export;
mod headless;
mod page;
mod syntax;
mod window;

use std::path::{Path, PathBuf};

use wisp_core::{Editor, Note, Store};
use wisp_render::flux;

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--png") => {
            let out = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("scratch/wisp-note.png"));
            let editor = Editor::new(Note::from_markdown(page::SAMPLE));
            if let Err(e) = headless::render_to_png(&editor, &[], &out) {
                eprintln!("wisp render failed: {e}");
                std::process::exit(1);
            }
            println!(
                "wisp: rendered note {:?} -> {}",
                editor.note().title(),
                out.display()
            );
        }
        Some("--png-media") => {
            let out = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("scratch/wisp-media.png"));
            if let Err(e) = render_media_demo(&out) {
                eprintln!("wisp media demo failed: {e}");
                std::process::exit(1);
            }
            println!(
                "wisp: rendered note with embedded image -> {}",
                out.display()
            );
        }
        Some("--export") => {
            let fmt_name = match args.next() {
                Some(s) => s,
                None => {
                    eprintln!("wisp: --export needs a format (md|html|pdf)");
                    std::process::exit(2);
                }
            };
            let fmt = match export::Format::parse(&fmt_name) {
                Some(f) => f,
                None => {
                    eprintln!("wisp: unknown export format '{fmt_name}' (use md|html|pdf)");
                    std::process::exit(2);
                }
            };
            let out = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("wisp-note.{}", fmt.extension())));
            // Export the most recent note from the user's store; fall back to
            // the bundled SAMPLE when there's no store or no notes yet.
            let note = Store::open_default()
                .ok()
                .and_then(|s| {
                    s.list()
                        .ok()
                        .and_then(|m| m.into_iter().next())
                        .and_then(|meta| s.load(meta.id).ok())
                });
            if let Some(n) = note.as_ref() {
                println!("wisp: exporting note {:?} as {}", n.title(), fmt.extension());
            } else {
                println!("wisp: no store; exporting bundled sample as {}", fmt.extension());
            }
            match export::render_to_file(note.as_ref(), fmt, &out) {
                Ok(n) => println!("wisp: wrote {} bytes -> {}", n, out.display()),
                Err(e) => {
                    eprintln!("wisp: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("--png-chrome") => {
            let out = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("scratch/wisp-chrome.png"));
            if let Err(e) = headless::render_chrome_to_png(&out) {
                eprintln!("wisp chrome render failed: {e}");
                std::process::exit(1);
            }
            println!("wisp: rendered chrome -> {}", out.display());
        }
        Some("--png-sel") => {
            // Diagnostic render: paint the SAMPLE with a fixed selection so
            // the highlight is visible without running the window.
            let out = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("scratch/wisp-sel.png"));
            let body = page::SAMPLE;
            // Select the word "Markdown" (the most prominent token in the
            // intro paragraph) by computing its byte range.
            let sel = body.find("Markdown").map(|i| (i, i + "Markdown".len()));
            if let Err(e) = render_sel_png(body, sel, &out) {
                eprintln!("wisp sel render failed: {e}");
                std::process::exit(1);
            }
            println!("wisp: rendered selection -> {}", out.display());
        }
        Some(other) => {
            eprintln!("wisp: unknown argument {other:?}\nusage: wisp [--png [PATH]]");
            std::process::exit(2);
        }
        None => {
            if let Err(e) = window::run() {
                eprintln!("wisp: {e}");
                std::process::exit(1);
            }
        }
    }
}

/// Exercise the full image path headlessly: generate a picture, store it
/// content-addressed, embed it in a note, then render the note to a PNG.
fn render_media_demo(out: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let store = Store::open("scratch/store")?;
    let png = gradient_png(280, 170)?;
    let reference = store.add_media(&png, "png")?;

    let body = format!(
        "# Trip photos\n\n\
         A shot from the hike — pasted straight in:\n\n\
         ![sunset]({reference})\n\n\
         Notes are **managed for you**; the image lives in the store next to \
         this note, content-addressed so duplicates dedupe."
    );
    let editor = Editor::new(Note::from_markdown(body));
    let media = vec![(reference.clone(), store.read_media(&reference)?)];
    headless::render_to_png(&editor, &media, out)
}

/// A small RGBA gradient encoded as PNG bytes — stand-in for a pasted image.
fn gradient_png(w: u32, h: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let r = (255 * x / w) as u8;
            let g = (255 * y / h) as u8;
            let b = 180u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgba)?;
    }
    Ok(bytes)
}

/// Diagnostic: paint `body` with the given `selection` (byte range) so the
/// selection highlight is verifiable from a headless render.
fn render_sel_png(
    body: &str,
    selection: Option<(usize, usize)>,
    out: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let theme = wisp_render::Theme::light();
    let device = wisp_render::headless_device()?;
    let surface = flux::Surface::offscreen(&device, 1000, 700)?;
    let canvas = flux::Canvas::new(&surface)?;
    let engine = wisp_render::TextEngine::new(&device)?;
    engine.set_scale(1.0);
    let images = wisp_render::ImageCache::new();

    let frame = surface.begin_frame()?;
    engine.frame_reset();
    canvas.begin(&frame, Some(theme.background.to_flux()))?;
    page::paint_note(
        &canvas,
        &engine,
        theme,
        body,
        None,
        selection,
        None,
        &images,
        1000.0,
        0.0,
        page::BODY_PX,
    );
    canvas.end();
    frame.submit()?;
    frame.present()?;

    let mut pixels = vec![0u8; (1000 * 700 * 4) as usize];
    surface.read_pixels(&mut pixels)?;
    headless::write_png(out, &pixels, 1000, 700)?;
    Ok(())
}

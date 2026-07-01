//! wisp — a WYSIWYG note-taking app on the flux graphics stack.
//!
//! CLI entry point. Argument parsing lives in [`cli`]; this file dispatches
//! to the windowed app ([`window::run`]) or one of the headless render
//! paths. Usage details: `wisp --help`.

mod chrome;
mod cli;
mod export;
mod headless;
mod page;
#[allow(dead_code)]
mod syntax;
mod window;

use std::path::Path;

use wisp_core::{Note, Store};
use wisp_render::flux;

/// Install a panic hook that writes a crash log into the wisp config dir and
/// echoes the panic to stderr. The release profile uses `panic = "abort"`,
/// but the hook still runs before the abort — so a crash is no longer silent,
/// and the user (or a bug report) can find a timestamped log next to the
/// settings file instead of the app simply vanishing.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".to_string());
        let msg = format!("wisp panicked at {location}: {payload}");

        // Always surface on stderr first (cheap, works even if the disk is
        // gone).
        eprintln!("{msg}");

        // Best-effort: drop a timestamped crash log next to the settings file
        // so the user can attach it to a bug report.
        if let Some(path) = crash_log_path() {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let entry = format!(
                "[{stamp}] {msg}\n{}",
                std::backtrace::Backtrace::force_capture()
            );
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
            let _ = std::fs::write(path.join(format!("wisp-crash-{stamp}.log")), entry);
        }
    }));
}

/// The wisp config dir, where crash logs are kept alongside `settings`.
fn crash_log_path() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "wisp").map(|d| d.config_dir().join("crashlogs"))
}

fn main() {
    // One-time logger install. `RUST_LOG=wisp=info` (or =debug, =warn)
    // controls verbosity; default is warn+error to stderr.
    let _ =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("wisp=warn"))
            .format_timestamp(None)
            .try_init();

    install_panic_hook();

    match cli::parse() {
        cli::Command::Run => {
            if let Err(e) = window::run() {
                log::error!("windowed run failed: {e}");
                std::process::exit(1);
            }
        }
        cli::Command::PngSample(out) => {
            let doc = wisp_md::parse_md(page::SAMPLE);
            let editor = wisp_doc::edit::Editor::new(doc);
            if let Err(e) = headless::render_to_png(&editor, &[], &out) {
                log::error!("render failed: {e}");
                std::process::exit(1);
            }
            log::info!(
                "rendered note {:?} -> {}",
                Note::from_markdown(editor.body()).title(),
                out.display()
            );
        }
        cli::Command::PngMedia(out) => {
            if let Err(e) = render_media_demo(&out) {
                log::error!("media demo failed: {e}");
                std::process::exit(1);
            }
            log::info!("rendered note with embedded image -> {}", out.display());
        }
        cli::Command::PngChrome(out) => {
            if let Err(e) = headless::render_chrome_to_png(&out) {
                log::error!("chrome render failed: {e}");
                std::process::exit(1);
            }
            log::info!("rendered chrome -> {}", out.display());
        }
        cli::Command::PngSelection(out) => {
            let body = page::SAMPLE;
            // Select the word "Markdown" (the most prominent token in the
            // intro paragraph) by computing its byte range.
            let sel = body.find("Markdown").map(|i| (i, i + "Markdown".len()));
            if let Err(e) = render_sel_png(body, sel, &out) {
                log::error!("selection render failed: {e}");
                std::process::exit(1);
            }
            log::info!("rendered selection -> {}", out.display());
        }
        cli::Command::Export { fmt, out } => {
            let format = match export::Format::parse(&fmt) {
                Some(f) => f,
                None => {
                    log::error!("unknown export format '{fmt}' (use md|html|pdf)");
                    std::process::exit(2);
                }
            };
            // Export the most recent note from the user's store; fall back to
            // the bundled SAMPLE when there's no store or no notes yet.
            let note = Store::open_default().ok().and_then(|s| {
                s.list(&wisp_core::Aliases::new())
                    .ok()
                    .and_then(|m| m.into_iter().next())
                    .and_then(|meta| s.load(meta.id).ok())
            });
            if let Some(n) = note.as_ref() {
                log::info!("exporting note {:?} as {}", n.title(), format.extension());
            } else {
                log::info!(
                    "no store; exporting bundled sample as {}",
                    format.extension()
                );
            }
            match export::render_to_file(note.as_ref(), format, &out) {
                Ok(n) => log::info!("wrote {} bytes -> {}", n, out.display()),
                Err(e) => {
                    log::error!("export failed: {e}");
                    std::process::exit(1);
                }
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
    let doc = wisp_md::parse_md(&body);
    let editor = wisp_doc::edit::Editor::new(doc);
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
    let doc = wisp_md::parse_md(body);
    let mut editor = wisp_doc::edit::Editor::new(doc);
    if let Some((lo, hi)) = selection {
        editor.select_range_bytes(lo, hi);
    }
    page::paint_note(
        &canvas,
        &engine,
        theme,
        editor.doc(),
        None,
        editor.selection(),
        None,
        &[],
        &images,
        1000.0,
        0.0,
        &page::Layout::DEFAULT,
        None,
        None,
        None,
        true,
    );
    canvas.end();
    frame.submit()?;
    frame.present()?;

    let mut pixels = vec![0u8; (1000 * 700 * 4) as usize];
    surface.read_pixels(&mut pixels)?;
    headless::write_png(out, &pixels, 1000, 700)?;
    Ok(())
}

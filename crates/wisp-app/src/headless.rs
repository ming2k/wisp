//! Headless render: paint a note to an offscreen flux surface and write a PNG.
//! No window, no display server — deterministic, and the basis for visual
//! tests.

use std::path::Path;

use wisp_doc::edit::Editor;
use wisp_render::{flux, ImageCache, TextEngine, Theme};

use crate::page;

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;

/// Render `editor`'s note to a PNG. `media` is a set of `(reference, bytes)`
/// pairs (e.g. from the store) to decode and upload so embedded images render.
pub fn render_to_png(
    editor: &Editor,
    media: &[(String, Vec<u8>)],
    out: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let theme = Theme::light();

    let device = wisp_render::headless_device()?;
    let surface = flux::Surface::offscreen(&device, WIDTH, HEIGHT)?;
    let canvas = flux::Canvas::new(&surface)?;
    let engine = TextEngine::new(&device)?;
    engine.set_scale(1.0);

    let mut images = ImageCache::new();
    for (key, bytes) in media {
        if let Err(e) = images.load(&device, key, bytes) {
            eprintln!("wisp: could not load image {key:?}: {e}");
        }
    }

    let frame = surface.begin_frame()?;
    engine.frame_reset();
    canvas.begin(&frame, Some(theme.background.to_flux()))?;
    page::paint_note(
        &canvas,
        &engine,
        theme,
        editor.doc(),
        Some(editor.caret()),
        None,
        None,
        &[],
        &images,
        WIDTH as f32,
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

    let mut pixels = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    surface.read_pixels(&mut pixels)?;
    write_png(out, &pixels, WIDTH, HEIGHT)?;
    Ok(())
}

/// Render the app chrome (activity strip + note-list panel) to a PNG via
/// lens, so the sidebar styling can be eyeballed without a window/display
/// server. Builds one quiescent frame (no input) over a sample note list.
pub fn render_chrome_to_png(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use iris::{Input, Rect, TextBuf, Ui};
    use wisp_core::{NoteId, Settings};

    use crate::chrome;

    const W: u32 = 760;
    const H: u32 = 940;

    let theme = Theme::dark();
    let device = wisp_render::headless_device()?;
    let surface = flux::Surface::offscreen(&device, W, H)?;
    let canvas = flux::Canvas::new(&surface)?;

    // SAFETY: the device outlives `ui` (dropped at function end, after `ui`).
    let mut ui = unsafe { Ui::with_device(device.as_raw() as *mut _)? };
    ui.set_scale(1.0);
    ui.set_theme(chrome::chrome_theme(true));

    let current = NoteId::new();
    let notes = vec![
        chrome::NoteRow {
            id: current,
            title: "Current note".to_string(),
            alias: None,
            dirty: true,
        },
        chrome::NoteRow {
            id: NoteId::new(),
            title: "Meeting notes".to_string(),
            alias: None,
            dirty: false,
        },
        chrome::NoteRow {
            id: NoteId::new(),
            title: "Grocery list".to_string(),
            alias: None,
            dirty: false,
        },
    ];
    let trash_notes = vec![(NoteId::new(), "Old scratch".to_string())];
    let mut settings = Settings::default();
    let mut view = chrome::View::Settings;
    let mut actions = Vec::new();

    let mut input = Input::default();
    input.set_display_size(W as f32, H as f32);

    // Two frames: the first establishes prev_rects, the second settles
    // hover/active animation so the steady state is what we capture.
    let mut palette = chrome::PaletteState::new();
    let mut sidebar_search = chrome::SidebarSearch::new();
    let mut sidebar_search_buf = TextBuf::new(256, "");
    let mut context_menu = chrome::ContextMenuState::new();
    let note_bodies = std::collections::HashMap::new();
    let mut find = chrome::FindState::new();
    let mut chrome_cursor_over_text = false;
    let mut panel_tab = chrome::PanelTab::Notes;
    let mut group_edit_buf = TextBuf::new(128, "");
    let mut group_edit_focused = false;
    let groups: Vec<chrome::GroupRow> = Vec::new();
    for _ in 0..2 {
        ui.frame(&input, |f| {
            let mut st = chrome::ChromeState {
                view: &mut view,
                expanded: true,
                viewport_h: H as f32,
                settings: &mut settings,
                notes: &notes,
                trash_notes: &trash_notes,
                note_bodies: &note_bodies,
                current: Some(current),
                show_new_note_placeholder: false,
                viewing_trash: false,
                data_dir: "/tmp/wisp",
                save_state: chrome::SaveState::Saved,
                notice: None,
                word_count: 42,
                char_count: 318,
                palette: &mut palette,
                sidebar_search: &mut sidebar_search,
                sidebar_search_buf: &mut sidebar_search_buf,
                panel_tab: &mut panel_tab,
                groups: groups.clone(),
                group_edit_buf: &mut group_edit_buf,
                group_edit_focused: &mut group_edit_focused,
                context_menu: &mut context_menu,
                find: &mut find,
                actions: &mut actions,
                cursor_over_text_input: &mut chrome_cursor_over_text,
                panel_menu_open: false,
                panel_menu_anchor: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                },
                cursor: (0.0, 0.0),
                first_frame: true,
            };
            chrome::build(f, &mut st);
        });
        actions.clear();
    }

    let frame = surface.begin_frame()?;
    canvas.begin(&frame, Some(theme.background.to_flux()))?;
    // SAFETY: inside the canvas envelope; `ui` was created with this device.
    unsafe { ui.render(canvas.as_raw() as *mut _)? };
    canvas.end();
    frame.submit()?;
    frame.present()?;

    let mut pixels = vec![0u8; (W * H * 4) as usize];
    surface.read_pixels(&mut pixels)?;
    write_png(out, &pixels, W, H)?;
    Ok(())
}

pub fn write_png(
    path: &Path,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::File::create(path)?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(rgba)?;
    Ok(())
}

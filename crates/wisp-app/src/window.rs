//! Windowed app: a real flux swapchain driven from a winit window, editing a
//! note from the auto-managed store, with a flux-ui chrome (collapsible
//! sidebar + settings page) composited over the same canvas.
//!
//! flux owns the Vulkan instance/device; we hand it a `VkSurfaceKHR` created
//! with `ash-window` from flux's instance. Each frame builds the chrome with
//! flux-ui, then paints: the editor region with wisp's own page painter (when
//! the editor view is active) and the chrome on top. Keyboard drives a
//! `wisp_core::Editor`; Ctrl+S saves; the sidebar lists dirty drafts and saved
//! notes separately.

use std::ffi::CStr;
use std::path::Path;
use std::time::Instant;

use ash::vk;
use ash::vk::Handle;
use ash::Entry;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton as WinitButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

use flux_ui::{Input, MouseButton};
use wisp_core::{Editor, Note, NoteId, Settings, Store};
use wisp_render::{flux, ImageCache, TextEngine, Theme};

use crate::chrome::{self, PaletteState, View};
use crate::page;

#[derive(Clone)]
struct WorkingNote {
    note: Note,
    dirty: bool,
}

/// Everything that depends on a live window + GPU surface.
struct Gfx {
    // Drop order matters (declaration order): GPU resources before the device.
    engine: TextEngine,
    images: ImageCache,
    canvas: flux::Canvas,
    surface: flux::Surface,
    device: flux::Device,
    scale: f32,
}

pub struct App {
    window: Option<Window>,
    // `ui` is declared before `gfx` so it drops first, releasing its device
    // retain before `gfx` releases the last reference.
    ui: Option<flux_ui::Ui>,
    gfx: Option<Gfx>,
    store: Option<Store>,
    editor: Editor,
    dirty: bool,
    working_notes: Vec<WorkingNote>,
    settings: Settings,
    view: View,
    sidebar_expanded: bool,
    notes: Vec<(NoteId, String)>,
    data_dir: String,
    scroll_y: f32,
    /// Cached total content height from the last paint. The wheel handler
    /// reads this so it can ignore scroll events when the content is shorter
    /// than the viewport, instead of over-scrolling and snapping back on the
    /// next redraw (which read as flicker).
    content_height: f32,
    /// Cached logical viewport height, paired with `content_height`.
    viewport_height: f32,
    /// Caret byte offset at the last paint. Caret-tracking only re-anchors
    /// scroll when the caret moved (typing, click, undo); otherwise scrolling
    /// with the wheel / scrollbar would be pulled back to keep the caret in
    /// view, which read as "scroll gets reverted".
    last_caret: usize,
    /// `Some(grab_offset_y)` while the user is dragging the scrollbar thumb;
    /// the offset is the y delta between the mouse and the thumb's top edge
    /// at the start of the drag.
    scroll_drag: Option<f32>,
    /// Cached thumb rect `(x, y, w, h)` in *editor-local* logical pixels,
    /// refreshed each paint. Used for hit-testing in the mouse handler.
    scroll_thumb: Option<(f32, f32, f32, f32)>,
    /// Note-switcher overlay state.
    palette: PaletteState,
    /// Active IME pre-edit: `(text, optional caret byte range within the text)`.
    /// `None` means no composition is in progress.
    ime_preedit: Option<(String, Option<(usize, usize)>)>,
    /// Lazily-opened system clipboard. Re-opening per keystroke was slow on
    /// Wayland (each call forks wl-copy/wl-paste), so we keep the handle.
    clipboard: Option<arboard::Clipboard>,
    // Input accumulated between frames and fed to flux-ui.
    cursor: (f32, f32),
    mouse_down: bool,
    pending_press: bool,
    pending_release: bool,
    ui_scroll: f32,
    modifiers: ModifiersState,
    /// Drag-selection is active: the next cursor move extends the selection.
    drag_selecting: bool,
    /// Last mouse press (time + position), for double/triple-click detection.
    last_click: Option<(Instant, (f32, f32), u32)>,
    last_frame: Instant,
}

/// Scrollbar visuals (editor-local logical pixels).
const SCROLLBAR_W: f32 = 10.0;
const SCROLLBAR_THUMB_MIN_H: f32 = 28.0;
const SCROLLBAR_MARGIN: f32 = 3.0;

/// Paint the scrollbar on the right edge of the editor region. Returns the
/// thumb rect `(x, y, w, h)` if the thumb was drawn, or `None` when the
/// content fits the viewport (no scrollbar shown).
#[allow(clippy::too_many_arguments)]
fn paint_scrollbar(
    canvas: &flux::Canvas,
    theme: Theme,
    editor_w: f32,
    viewport_h: f32,
    content_height: f32,
    scroll_y: f32,
) -> Option<(f32, f32, f32, f32)> {
    let max_scroll = (content_height + page::MARGIN - viewport_h).max(0.0);
    if max_scroll <= 0.5 {
        return None;
    }
    let track_h = viewport_h - SCROLLBAR_MARGIN * 2.0;
    let thumb_h = ((viewport_h / content_height.max(viewport_h)) * track_h)
        .max(SCROLLBAR_THUMB_MIN_H)
        .min(track_h);
    let thumb_y =
        SCROLLBAR_MARGIN + (scroll_y / max_scroll) * (track_h - thumb_h).max(0.0);
    let thumb_x = editor_w - SCROLLBAR_W - SCROLLBAR_MARGIN;

    // Track (faint).
    canvas.fill_rect(
        thumb_x,
        0.0,
        SCROLLBAR_W,
        viewport_h,
        theme.muted.with_alpha(20).to_flux(),
    );
    // Thumb (accent-tinted).
    canvas.fill_rect(
        thumb_x,
        thumb_y,
        SCROLLBAR_W,
        thumb_h,
        theme.muted.with_alpha(140).to_flux(),
    );
    Some((thumb_x, thumb_y, SCROLLBAR_W, thumb_h))
}

impl App {
    /// Open the user's store and the note they should land in: their most
    /// recent note, or a fresh blank one. No SAMPLE is injected — this is the
    /// real product surface.
    pub fn from_store() -> Self {
        let (store, editor) = match Store::open_default() {
            Ok(store) => {
                let editor = match store.list() {
                    Ok(list) if !list.is_empty() => store
                        .load(list[0].id)
                        .map(Editor::new)
                        .unwrap_or_else(|_| Editor::empty()),
                    _ => Editor::empty(),
                };
                (Some(store), editor)
            }
            Err(e) => {
                eprintln!("wisp: no store ({e}); editing in memory only");
                (None, Editor::empty())
            }
        };
        let settings = store
            .as_ref()
            .map(|s| s.load_settings())
            .unwrap_or_default();
        let data_dir = store
            .as_ref()
            .map(|s| s.root().display().to_string())
            .unwrap_or_else(|| "(in-memory; no store)".to_string());
        let mut app = App {
            window: None,
            ui: None,
            gfx: None,
            store,
            editor,
            dirty: false,
            working_notes: Vec::new(),
            settings,
            view: View::Editor,
            sidebar_expanded: settings.sidebar_expanded,
            notes: Vec::new(),
            data_dir,
            scroll_y: 0.0,
            content_height: 0.0,
            viewport_height: 0.0,
            last_caret: 0,
            scroll_drag: None,
            scroll_thumb: None,
            palette: PaletteState::new(),
            ime_preedit: None,
            clipboard: None,
            cursor: (0.0, 0.0),
            mouse_down: false,
            pending_press: false,
            pending_release: false,
            ui_scroll: 0.0,
            modifiers: ModifiersState::empty(),
            drag_selecting: false,
            last_click: None,
            last_frame: Instant::now(),
        };
        app.refresh_notes();
        app.sync_current_working_note();
        app
    }

    fn init_gfx(&mut self, window: &Window) -> Result<Gfx, Box<dyn std::error::Error>> {
        let (w, h): (u32, u32) = window.inner_size().into();
        let (w, h) = (w.max(1), h.max(1));

        let display_handle = window.display_handle()?.as_raw();
        let raw_exts = ash_window::enumerate_required_extensions(display_handle)?;
        let exts: Vec<&CStr> = raw_exts
            .iter()
            .map(|&p| unsafe { CStr::from_ptr(p) })
            .collect();

        let device = flux::Device::new(false, &exts, &[c"VK_KHR_swapchain"])?;

        // Wrap flux's VkInstance in an ash Instance only to create the surface;
        // `load` does not take ownership, so dropping it leaves flux's instance
        // intact.
        let entry = unsafe { Entry::load()? };
        let instance_handle = vk::Instance::from_raw(device.vk_instance() as u64);
        let instance = unsafe { ash::Instance::load(entry.static_fn(), instance_handle) };

        let window_handle = window.window_handle()?.as_raw();
        let surface_khr = unsafe {
            ash_window::create_surface(&entry, &instance, display_handle, window_handle, None)?
        };

        let surface =
            unsafe { flux::Surface::from_vk(&device, surface_khr.as_raw() as *mut _, w, h, true)? };
        let canvas = flux::Canvas::new(&surface)?;
        let engine = TextEngine::new(&device)?;
        let scale = window.scale_factor() as f32;
        // The canvas base transform stays identity: the editor scopes its own
        // scale with save/scale/restore (flux-text reads the live transform
        // scale), and flux-ui scales its own render. This lets the two
        // sub-renderers share one canvas without double-scaling.
        engine.set_scale(scale);

        // flux-ui embedded context on the same device. The raw pointer is
        // ABI-identical across the two binding crates' `sys` modules.
        let mut ui = unsafe { flux_ui::Ui::with_device(device.as_raw() as *mut _)? };
        ui.set_scale(scale);
        self.ui = Some(ui);

        Ok(Gfx {
            engine,
            images: ImageCache::new(),
            canvas,
            surface,
            device,
            scale,
        })
    }

    /// Rebuild the sidebar's note list from the store (most-recent first).
    fn refresh_notes(&mut self) {
        self.notes = self
            .store
            .as_ref()
            .and_then(|s| s.list().ok())
            .map(|list| list.into_iter().map(|m| (m.id, m.title)).collect())
            .unwrap_or_default();
    }

    fn sync_current_working_note(&mut self) {
        if !self.dirty {
            self.working_notes
                .retain(|entry| entry.note.id != self.editor.note().id);
            return;
        }
        let current = WorkingNote {
            note: self.editor.note().clone(),
            dirty: true,
        };
        match self
            .working_notes
            .iter()
            .position(|entry| entry.note.id == current.note.id)
        {
            Some(index) => self.working_notes[index] = current,
            None => self.working_notes.insert(0, current),
        }
    }

    fn stash_current_working_note(&mut self) {
        self.sync_current_working_note();
    }

    fn set_editor(&mut self, note: Note, dirty: bool) {
        self.stash_current_working_note();
        self.editor = Editor::new(note);
        self.editor.clear_history();
        self.dirty = dirty;
        self.scroll_y = 0.0;
        self.view = View::Editor;
        self.sync_current_working_note();
    }

    fn open_note(&mut self, id: NoteId) {
        if id == self.editor.note().id {
            return;
        }
        if let Some(entry) = self
            .working_notes
            .iter()
            .find(|entry| entry.note.id == id)
            .cloned()
        {
            self.set_editor(entry.note, entry.dirty);
            return;
        }
        if let Some(store) = self.store.as_ref() {
            if let Ok(note) = store.load(id) {
                self.set_editor(note, false);
            }
        }
    }

    fn new_note(&mut self) {
        let note = self
            .store
            .as_ref()
            .map(Store::create)
            .unwrap_or_else(Note::new);
        self.set_editor(note, false);
    }

    fn working_note_rows(&self) -> Vec<chrome::NoteRow> {
        let mut rows = Vec::new();
        if self.dirty {
            rows.push(chrome::NoteRow {
                id: self.editor.note().id,
                title: self.editor.note().title().to_string(),
                dirty: true,
            });
        }
        for entry in &self.working_notes {
            if entry.note.id == self.editor.note().id {
                continue;
            }
            if !entry.dirty {
                continue;
            }
            rows.push(chrome::NoteRow {
                id: entry.note.id,
                title: entry.note.title().to_string(),
                dirty: true,
            });
        }
        rows
    }

    fn history_note_rows(&self) -> Vec<(NoteId, String)> {
        self.notes.clone()
    }

    /// Apply a keystroke. Returns true if the document changed.
    fn handle_key(&mut self, key: &Key, text: Option<&str>) -> bool {
        match key {
            Key::Named(NamedKey::Enter) => {
                self.editor.newline();
                true
            }
            Key::Named(NamedKey::Backspace) => self.editor.backspace(),
            Key::Named(NamedKey::Delete) => self.editor.delete_forward(),
            Key::Named(NamedKey::Space) => {
                self.editor.insert(" ");
                true
            }
            Key::Named(NamedKey::Tab) => {
                self.editor.insert("    ");
                true
            }
            Key::Named(NamedKey::ArrowLeft) => {
                let shift = self.modifiers.shift_key();
                if self.modifiers.control_key() {
                    if shift {
                        self.editor.move_word_left_extending();
                    } else {
                        self.editor.move_word_left();
                    }
                } else if shift {
                    self.editor.move_left_extending();
                } else {
                    self.editor.move_left();
                }
                false
            }
            Key::Named(NamedKey::ArrowRight) => {
                let shift = self.modifiers.shift_key();
                if self.modifiers.control_key() {
                    if shift {
                        self.editor.move_word_right_extending();
                    } else {
                        self.editor.move_word_right();
                    }
                } else if shift {
                    self.editor.move_right_extending();
                } else {
                    self.editor.move_right();
                }
                false
            }
            Key::Named(NamedKey::ArrowUp) => {
                if self.modifiers.shift_key() {
                    self.editor.move_up_extending();
                } else {
                    self.editor.move_up();
                }
                false
            }
            Key::Named(NamedKey::ArrowDown) => {
                if self.modifiers.shift_key() {
                    self.editor.move_down_extending();
                } else {
                    self.editor.move_down();
                }
                false
            }
            Key::Named(NamedKey::Home) => {
                if self.modifiers.shift_key() {
                    self.editor.move_home_extending();
                } else {
                    self.editor.move_home();
                }
                false
            }
            Key::Named(NamedKey::End) => {
                if self.modifiers.shift_key() {
                    self.editor.move_end_extending();
                } else {
                    self.editor.move_end();
                }
                false
            }
            _ => {
                if let Some(t) = text {
                    if !t.is_empty() && !t.chars().all(|c| c.is_control()) {
                        self.editor.insert(t);
                        return true;
                    }
                }
                false
            }
        }
    }

    fn is_ctrl_shortcut(&self, key: &Key, ch: &str) -> bool {
        self.modifiers.control_key()
            && matches!(key, Key::Character(s) if s.eq_ignore_ascii_case(ch))
    }

    fn save(&mut self) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.save(self.editor.note_mut()) {
                eprintln!("wisp: save failed: {e}");
                return;
            }
        }
        self.dirty = false;
        self.sync_current_working_note();
        self.refresh_notes();
    }

    fn persist_settings(&self) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.save_settings(&self.settings) {
                eprintln!("wisp: could not save settings: {e}");
            }
        }
    }

    // ---- note-switcher palette --------------------------------------

    fn open_palette(&mut self) {
        self.palette.open = true;
        self.palette.query.clear();
        self.palette.selected = 0;
        self.refresh_palette();
    }

    fn close_palette(&mut self) {
        self.palette.open = false;
    }

    /// Re-query the store with the current palette text and rebuild the
    /// result list. The selection is clamped back into range.
    fn refresh_palette(&mut self) {
        let results: Vec<chrome::NoteRow> = self
            .store
            .as_ref()
            .and_then(|s| s.search(&self.palette.query).ok())
            .map(|metas| {
                metas
                    .into_iter()
                    .map(|m| chrome::NoteRow {
                        id: m.id,
                        title: m.title,
                        dirty: self
                            .working_notes
                            .iter()
                            .any(|w| w.note.id == m.id && w.dirty),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let max = (results.len() as i32 - 1).max(0);
        if self.palette.selected > max {
            self.palette.selected = max;
        }
        self.palette.results = results;
    }

    /// Open the highlighted palette entry, then close the palette.
    fn activate_palette(&mut self) -> Option<NoteId> {
        let entry = self
            .palette
            .results
            .get(self.palette.selected as usize)
            .map(|r| r.id);
        if let Some(id) = entry {
            self.close_palette();
            self.open_note(id);
        }
        entry
    }

    /// Handle a keystroke while the note-switcher palette is open.
    fn handle_palette_key(&mut self, key: &Key, text: Option<&str>) {
        match key {
            Key::Named(NamedKey::Escape) => {
                self.close_palette();
            }
            Key::Named(NamedKey::Enter) => {
                self.activate_palette();
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.palette.selected = self.palette.selected.saturating_sub(1);
            }
            Key::Named(NamedKey::ArrowDown) => {
                let max = (self.palette.results.len() as i32 - 1).max(0);
                if self.palette.selected < max {
                    self.palette.selected += 1;
                }
            }
            Key::Named(NamedKey::Backspace) => {
                self.palette.query.pop();
                self.refresh_palette();
            }
            _ => {
                if let Some(t) = text {
                    if !t.is_empty() && !t.chars().all(|c| c.is_control()) {
                        self.palette.query.push_str(t);
                        self.palette.selected = 0;
                        self.refresh_palette();
                    }
                }
            }
        }
    }

    /// Store `bytes` as a media blob and insert a Markdown image reference at
    /// the caret. Returns `true` on success.
    fn insert_media_bytes(&mut self, bytes: Vec<u8>, ext: &str) -> bool {
        let Some(store) = self.store.as_ref() else {
            eprintln!("wisp: cannot ingest media without a store");
            return false;
        };
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        // Only accept formats the renderer can decode.
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
            eprintln!("wisp: unsupported media extension '{ext}' (png/jpg only)");
            return false;
        }
        let ext = if ext == "jpeg" { "jpg" } else { ext.as_str() };
        match store.add_media(&bytes, ext) {
            Ok(reference) => {
                let snippet = format!("![]({reference})");
                self.editor.insert(&snippet);
                self.dirty = true;
                self.sync_current_working_note();
                true
            }
            Err(e) => {
                eprintln!("wisp: could not store media: {e}");
                false
            }
        }
    }

    /// Ingest a dropped/pasted image file from disk.
    fn ingest_image_file(&mut self, path: &Path) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("png")
                    .to_string();
                self.insert_media_bytes(bytes, &ext);
            }
            Err(e) => eprintln!("wisp: could not read dropped file {}: {e}", path.display()),
        }
    }

    /// Borrow the cached clipboard handle, opening it lazily on first use.
    /// Opening on Wayland forks `wl-copy` / `wl-paste`, so we keep the
    /// handle around instead of re-opening per keystroke.
    fn with_clipboard<R>(&mut self, f: impl FnOnce(&mut arboard::Clipboard) -> R) -> Option<R> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(c) => self.clipboard = Some(c),
                Err(e) => {
                    eprintln!("wisp: clipboard not available: {e}");
                    return None;
                }
            }
        }
        self.clipboard.as_mut().map(f)
    }

    /// Copy the active selection (if any) to the system clipboard as UTF-8
    /// text. No-op when nothing is selected.
    fn copy_selection(&mut self) {
        let Some((lo, hi)) = self.editor.selection() else {
            return;
        };
        let body = self.editor.body();
        let lo = lo.min(body.len());
        let hi = hi.min(body.len());
        if lo >= hi {
            return;
        }
        let text = body[lo..hi].to_string();
        let _ = self.with_clipboard(|c| match c.set_text(text) {
            Ok(()) => (),
            Err(e) => eprintln!("wisp: could not copy to clipboard: {e}"),
        });
    }

    /// Copy the selection to the clipboard, then delete it from the editor.
    /// No-op when nothing is selected.
    fn cut_selection(&mut self) {
        let had_selection = self.editor.selection().is_some();
        self.copy_selection();
        if had_selection {
            // `backspace` consumes the active selection and records an undo
            // step tagged as a delete.
            if self.editor.backspace() {
                self.dirty = true;
                self.sync_current_working_note();
            }
        }
    }

    /// Paste from the system clipboard: text first (the common case), then an
    /// image if the clipboard holds one and no text is available.
    fn paste_clipboard(&mut self) {
        let pasted_text: Option<String> = self
            .with_clipboard(|c| c.get_text().ok().filter(|t| !t.is_empty()))
            .flatten();
        if let Some(text) = pasted_text {
            self.editor.insert(&text);
            self.dirty = true;
            self.sync_current_working_note();
            return;
        }
        // No text on the clipboard — try an image. We have to take the
        // clipboard out of self briefly so we can also mutate self inside
        // `paste_clipboard_image`.
        let mut clipboard = match self.clipboard.take() {
            Some(c) => c,
            None => match arboard::Clipboard::new() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("wisp: clipboard not available: {e}");
                    return;
                }
            },
        };
        self.paste_clipboard_image(&mut clipboard);
        self.clipboard = Some(clipboard);
    }

    /// Read an image from the system clipboard (if any) and ingest it.
    fn paste_clipboard_image(&mut self, clipboard: &mut arboard::Clipboard) {
        use image::ImageEncoder;
        let image = match clipboard.get_image() {
            Ok(img) => img,
            Err(_) => return, // No image on the clipboard — silent no-op.
        };
        // Re-encode RGBA → PNG in memory.
        let mut png_bytes = Vec::new();
        let enc = image::codecs::png::PngEncoder::new(&mut png_bytes);
        if let Err(e) = enc.write_image(
            &image.bytes,
            image.width as u32,
            image.height as u32,
            image::ExtendedColorType::Rgba8,
        ) {
            eprintln!("wisp: clipboard image encode failed: {e}");
            return;
        }
        let _ = self.insert_media_bytes(png_bytes, "png");
    }

    fn cursor_over_editor(&self) -> bool {
        self.view == View::Editor && self.cursor.0 >= chrome::sidebar_width(self.sidebar_expanded)
    }

    /// Whether the cursor is currently on the scrollbar's x range. The thumb
    /// y range is checked separately by the press handler (we still want
    /// clicks on the empty track to page up/down).
    fn cursor_on_scrollbar_track(&self) -> bool {
        if !(self.view == View::Editor) || self.palette.open {
            return false;
        }
        let Some((tx, _ty, tw, _th)) = self.scroll_thumb else {
            return false;
        };
        let sidebar_w = chrome::sidebar_width(self.sidebar_expanded);
        let x_in_editor = self.cursor.0 - sidebar_w;
        x_in_editor >= tx - 2.0 && x_in_editor <= tx + tw + 2.0
    }

    fn update_cursor_icon(&self) {
        if let Some(window) = self.window.as_ref() {
            let icon = if self.cursor_on_scrollbar_track() {
                CursorIcon::Pointer
            } else if self.cursor_over_editor() {
                CursorIcon::Text
            } else {
                CursorIcon::Default
            };
            window.set_cursor(icon);
        }
    }

    fn editor_click_caret(&self) -> Option<usize> {
        if !self.cursor_over_editor() {
            return None;
        }
        let gfx = self.gfx.as_ref()?;
        let (sw, _) = gfx.surface.size();
        let scale = gfx.scale.max(0.1);
        let logical_w = sw as f32 / scale;
        let sidebar_w = chrome::sidebar_width(self.sidebar_expanded);
        let editor_w = (logical_w - sidebar_w).max(1.0);
        let theme = if self.settings.dark {
            Theme::dark()
        } else {
            Theme::light()
        };

        Some(page::hit_test_note(
            &gfx.engine,
            theme,
            self.editor.body(),
            &gfx.images,
            self.cursor.0 - sidebar_w,
            self.cursor.1,
            editor_w,
            self.scroll_y,
            self.settings.font_size,
        ))
    }

    /// Apply a chrome action; returns true if the document changed.
    fn apply_action(&mut self, action: chrome::Action) {
        match action {
            chrome::Action::ToggleSidebar => {
                self.sidebar_expanded = !self.sidebar_expanded;
            }
            chrome::Action::OpenNote(id) => {
                self.open_note(id);
                self.close_palette();
            }
        }
    }

    fn redraw(&mut self) {
        let mut gfx = match self.gfx.take() {
            Some(g) => g,
            None => return,
        };
        let mut ui = match self.ui.take() {
            Some(u) => u,
            None => {
                self.gfx = Some(gfx);
                return;
            }
        };

        let (sw, sh) = gfx.surface.size();
        let scale = gfx.scale.max(0.1);
        let logical_w = sw as f32 / scale;
        let logical_h = sh as f32 / scale;
        let dt = {
            let now = Instant::now();
            let dt = (now - self.last_frame).as_secs_f32();
            self.last_frame = now;
            dt
        };

        // --- 1. Build the chrome frame ------------------------------------
        let mut input = Input::default();
        input.set_display_size(logical_w, logical_h);
        input.set_dt(dt);
        input.set_cursor(self.cursor.0, self.cursor.1);
        input.set_mouse_down(MouseButton::Left, self.mouse_down);
        if self.pending_press {
            input.set_mouse_pressed(MouseButton::Left, true);
        }
        if self.pending_release {
            input.set_mouse_released(MouseButton::Left, true);
        }
        if self.ui_scroll != 0.0 {
            input.set_scroll(0.0, self.ui_scroll);
        }

        ui.set_scale(scale);
        ui.set_theme(chrome::chrome_theme(self.settings.dark));

        let mut view = self.view;
        let mut settings = self.settings;
        let working_notes = self.working_note_rows();
        let history_notes = self.history_note_rows();
        let mut actions: Vec<chrome::Action> = Vec::new();
        // Snapshot the sidebar state used to BUILD the chrome this frame. The
        // editor offset below is derived from the same snapshot, so the editor
        // region always matches the chrome we actually render — even if a
        // ToggleSidebar action flips self.sidebar_expanded afterwards (which
        // otherwise reserves panel space the chrome hasn't drawn yet).
        let expanded = self.sidebar_expanded;
        {
            let working_current = self.dirty.then_some(self.editor.note().id);
            let history_current = (!self.dirty).then_some(self.editor.note().id);
            let data_dir = self.data_dir.as_str();
            let mut palette = std::mem::take(&mut self.palette);
            ui.frame(&input, |f| {
                let mut st = chrome::ChromeState {
                    view: &mut view,
                    expanded,
                    settings: &mut settings,
                    working_notes: &working_notes,
                    history_notes: &history_notes,
                    working_current,
                    history_current,
                    data_dir,
                    palette: &mut palette,
                    actions: &mut actions,
                };
                chrome::build(f, &mut st);
            });
            self.palette = palette;
        }
        self.view = view;
        self.update_cursor_icon();
        self.pending_press = false;
        self.pending_release = false;
        self.ui_scroll = 0.0;

        // Persist a settings change (theme/font/sidebar default).
        if settings != self.settings {
            self.settings = settings;
            self.persist_settings();
        }
        // Apply deferred actions (open/new note, toggle sidebar). They mutate
        // state that is only read when the NEXT frame is built, so request a
        // redraw — otherwise (ControlFlow::Wait) the change wouldn't show until
        // some unrelated input event, which reads as a laggy toggle.
        let dirty = !actions.is_empty();
        for action in actions.drain(..) {
            self.apply_action(action);
        }
        if dirty {
            self.update_cursor_icon();
        }
        if dirty {
            if let Some(w) = self.window.as_ref() {
                w.request_redraw();
            }
        }

        // --- 2. Render ----------------------------------------------------
        let theme = if self.settings.dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let body_px = self.settings.font_size;
        let render_view = self.view;
        // Match the chrome built/rendered this frame (see the `expanded`
        // snapshot above), not the post-action state.
        let sidebar_w = chrome::sidebar_width(expanded);
        let editor_w = (logical_w - sidebar_w).max(1.0);

        let frame = match gfx.surface.begin_frame() {
            Ok(f) => f,
            Err(_) => {
                let _ = gfx.surface.resize(sw.max(1), sh.max(1));
                self.gfx = Some(gfx);
                self.ui = Some(ui);
                return;
            }
        };

        // Upload any newly-referenced images before drawing (cached).
        if render_view == View::Editor {
            for block in wisp_core::parse(self.editor.body()) {
                if let wisp_core::Block::Image { src, .. } = block {
                    if !gfx.images.contains(&src) {
                        if let Some(store) = self.store.as_ref() {
                            if let Ok(bytes) = store.read_media(&src) {
                                let _ = gfx.images.load(&gfx.device, &src, &bytes);
                            }
                        }
                    }
                }
            }
        }

        gfx.engine.frame_reset();
        let mut metrics = None;
        if gfx
            .canvas
            .begin(&frame, Some(theme.background.to_flux()))
            .is_ok()
        {
            if render_view == View::Editor && !self.palette.open {
                // Scope the editor's logical→device scale and sidebar offset to
                // this region; flux-text reads the live transform scale so the
                // glyphs stay crisp, and the canvas returns to identity for the
                // flux-ui chrome, which applies its own scale.
                let preedit = self
                    .ime_preedit
                    .as_ref()
                    .map(|(t, c)| page::Preedit { text: t.as_str(), caret: *c });
                gfx.canvas.save();
                gfx.canvas.scale(scale, scale);
                gfx.canvas.translate(sidebar_w, 0.0);
                metrics = Some(page::paint_note(
                    &gfx.canvas,
                    &gfx.engine,
                    theme,
                    self.editor.body(),
                    Some(self.editor.caret()),
                    self.editor.selection(),
                    preedit,
                    &gfx.images,
                    editor_w,
                    self.scroll_y,
                    body_px,
                ));
                // Scrollbar: drawn inside the editor's transform so its
                // coordinates are editor-local logical pixels. Cached on
                // self for the mouse handler to hit-test. Uses the cached
                // content_height (updated at the bottom of the metrics block)
                // so it stays in sync with what the wheel handler sees.
                self.scroll_thumb = paint_scrollbar(
                    &gfx.canvas,
                    theme,
                    editor_w,
                    logical_h,
                    self.content_height,
                    self.scroll_y,
                );
                gfx.canvas.restore();
            }
            let _ = unsafe { ui.render(gfx.canvas.as_raw() as *mut _) };
            gfx.canvas.end();
        }
        let _ = frame.submit();
        let _ = frame.present();

        // Clamp scroll and keep the caret in view; repaint if it moved.
        if let Some(m) = metrics {
            let max_scroll = (m.content_height + page::MARGIN - logical_h).max(0.0);
            let mut ns = self.scroll_y.clamp(0.0, max_scroll);
            // Only auto-scroll to keep the caret in view when the caret
            // actually moved since the last paint. Otherwise wheel/scrollbar
            // input would be reverted by this block on the next frame.
            let caret_moved = self.editor.caret() != self.last_caret;
            if caret_moved {
                if let Some(cy) = m.caret_y {
                    let margin = page::MARGIN * 0.5;
                    if cy < ns + margin {
                        ns = (cy - margin).max(0.0);
                    } else if cy + m.caret_h > ns + logical_h - margin {
                        ns = cy + m.caret_h + margin - logical_h;
                    }
                }
            }
            // Tell the OS where the caret is so the IME candidate window
            // follows it. winit takes a logical position + size and converts
            // internally — sent every frame so the IME tracks the live caret,
            // not just on moves.
            if let Some(cy) = m.caret_y {
                if let Some(w) = self.window.as_ref() {
                    let sidebar_w_logical = chrome::sidebar_width(expanded);
                    let pos: winit::dpi::PhysicalPosition<f64> =
                        winit::dpi::LogicalPosition::<f64>::new(
                            (sidebar_w_logical + 2.0) as f64,
                            (cy - self.scroll_y) as f64,
                        )
                        .to_physical(scale as f64);
                    let size: winit::dpi::PhysicalSize<f64> =
                        winit::dpi::LogicalSize::<f64>::new(2.0, m.caret_h.max(8.0) as f64)
                            .to_physical(scale as f64);
                    w.set_ime_cursor_area(pos, size);
                }
            }
            ns = ns.clamp(0.0, max_scroll);
            if (ns - self.scroll_y).abs() > 0.5 {
                self.scroll_y = ns;
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            // Cache the viewport + content heights so the wheel handler can
            // clamp scroll immediately, without waiting for the next paint.
            self.content_height = m.content_height;
            self.viewport_height = logical_h;
            self.last_caret = self.editor.caret();
        }

        self.gfx = Some(gfx);
        self.ui = Some(ui);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("wisp")
            .with_inner_size(winit::dpi::LogicalSize::new(960.0, 680.0));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("wisp: failed to create window: {e}");
                event_loop.exit();
                return;
            }
        };
        match self.init_gfx(&window) {
            Ok(gfx) => self.gfx = Some(gfx),
            Err(e) => {
                eprintln!("wisp: GPU init failed: {e}");
                event_loop.exit();
                return;
            }
        }
        // Enable IME so composition (CJK, dead keys, etc.) reaches the editor
        // while it has focus. The candidate window follows the caret via
        // `set_ime_cursor_area` (see `redraw`).
        window.set_ime_allowed(true);
        window.request_redraw();
        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gfx) = self.gfx.as_ref() {
                    let _ = gfx.surface.resize(size.width.max(1), size.height.max(1));
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let s = scale_factor as f32;
                if let Some(gfx) = self.gfx.as_mut() {
                    gfx.scale = s;
                    gfx.engine.set_scale(s);
                }
                if let Some(ui) = self.ui.as_mut() {
                    ui.set_scale(s);
                }
            }
            WindowEvent::Focused(focused) => {
                // Re-establish IME state on focus transitions. The initial
                // `set_ime_allowed(true)` in `resumed` races the compositor
                // on some Wayland stacks; toggling it on the first
                // Focused(true) kicks the text-input protocol into life.
                if let Some(w) = self.window.as_ref() {
                    w.set_ime_allowed(focused);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0).max(0.1);
                self.cursor = (position.x as f32 / s, position.y as f32 / s);
                self.update_cursor_icon();
                if let Some(grab) = self.scroll_drag {
                    // Scrollbar drag: convert mouse y to a scroll offset.
                    if let Some((_tx, _ty, _tw, _th)) = self.scroll_thumb {
                        let max_scroll =
                            (self.content_height + page::MARGIN - self.viewport_height).max(0.0);
                        let track_h = self.viewport_height - SCROLLBAR_MARGIN * 2.0;
                        let thumb_h = ((self.viewport_height
                            / self.content_height.max(self.viewport_height))
                            * track_h)
                            .max(SCROLLBAR_THUMB_MIN_H)
                            .min(track_h);
                        let span = (track_h - thumb_h).max(1.0);
                        let mouse_y_in_editor = self.cursor.1;
                        let new_thumb_y = (mouse_y_in_editor - grab).clamp(
                            SCROLLBAR_MARGIN,
                            SCROLLBAR_MARGIN + span,
                        );
                        let new_scroll =
                            ((new_thumb_y - SCROLLBAR_MARGIN) / span) * max_scroll;
                        if (new_scroll - self.scroll_y).abs() > 0.5 {
                            self.scroll_y = new_scroll;
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                        }
                    }
                    let _ = grab;
                } else if self.drag_selecting {
                    // Drag-selecting: keep the anchor fixed and move the caret to
                    // the glyph under the cursor.
                    if let Some(caret) = self.editor_click_caret() {
                        self.editor.set_caret_extending(caret);
                    }
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if button == WinitButton::Left {
                    match state {
                        ElementState::Pressed => {
                            self.mouse_down = true;
                            self.pending_press = true;
                            // Scrollbar gets first claim on clicks in the
                            // editor area: dragging the thumb or paging
                            // when the click lands on the empty track.
                            if self.cursor_on_scrollbar_track() {
                                if let Some((tx, ty, tw, th)) = self.scroll_thumb {
                                    let sidebar_w =
                                        chrome::sidebar_width(self.sidebar_expanded);
                                    let local_x = self.cursor.0 - sidebar_w;
                                    let local_y = self.cursor.1;
                                    let on_thumb = local_x >= tx - 2.0
                                        && local_x <= tx + tw + 2.0
                                        && local_y >= ty - 2.0
                                        && local_y <= ty + th + 2.0;
                                    if on_thumb {
                                        // Grab the thumb: record the y offset
                                        // between the mouse and the thumb's
                                        // top so the drag tracks 1:1.
                                        self.scroll_drag = Some(local_y - ty);
                                    } else {
                                        // Click in the track outside the
                                        // thumb: page up/down toward the
                                        // click.
                                        let viewport = self.viewport_height;
                                        let dy = if local_y < ty {
                                            -viewport * 0.8
                                        } else {
                                            viewport * 0.8
                                        };
                                        let max_scroll = (self.content_height
                                            + page::MARGIN
                                            - self.viewport_height)
                                            .max(0.0);
                                        let proposed =
                                            (self.scroll_y - dy).clamp(0.0, max_scroll);
                                        if (proposed - self.scroll_y).abs() > 0.5 {
                                            self.scroll_y = proposed;
                                        }
                                    }
                                }
                            } else if self.cursor_over_editor() {
                                if let Some(caret) = self.editor_click_caret() {
                                    let now = Instant::now();
                                    // Count consecutive clicks within 500ms
                                    // and ~5px of the last one: 1 → 2 → 3 → 1…
                                    let count = match self.last_click {
                                        Some((t, p, n))
                                            if now.duration_since(t).as_millis() < 500
                                                && (p.0 - self.cursor.0).abs() < 5.0
                                                && (p.1 - self.cursor.1).abs() < 5.0 =>
                                        {
                                            (n % 3) + 1
                                        }
                                        _ => 1,
                                    };
                                    match count {
                                        2 => {
                                            // Double-click: select word; allow
                                            // further drag to extend.
                                            self.editor.select_word_at(caret);
                                            self.drag_selecting = true;
                                        }
                                        3 => {
                                            // Triple-click: select line.
                                            self.editor.select_line_at(caret);
                                            self.drag_selecting = true;
                                        }
                                        _ => {
                                            self.editor.set_caret(caret);
                                            self.drag_selecting = true;
                                        }
                                    }
                                    self.last_click = Some((now, self.cursor, count));
                                }
                            } else {
                                self.drag_selecting = false;
                            }
                        }
                        ElementState::Released => {
                            self.mouse_down = false;
                            self.pending_release = true;
                            self.drag_selecting = false;
                            self.scroll_drag = None;
                        }
                    }
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::Ime(ime) => {
                // Only the editor cares about IME; ignore when the palette is
                // open or we're on a non-editor view.
                if self.palette.open || self.view != View::Editor {
                    return;
                }
                match ime {
                    Ime::Enabled | Ime::Disabled => {
                        self.ime_preedit = None;
                    }
                    Ime::Preedit(text, caret) => {
                        if text.is_empty() {
                            self.ime_preedit = None;
                        } else {
                            self.ime_preedit = Some((text, caret));
                        }
                    }
                    Ime::Commit(s) => {
                        self.ime_preedit = None;
                        if !s.is_empty() {
                            self.editor.insert(&s);
                            self.dirty = true;
                            self.sync_current_working_note();
                        }
                    }
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    // The note-switcher palette takes over all keystrokes
                    // while open: arrows + Enter navigate, Escape closes,
                    // printable text extends the query, Backspace edits.
                    if self.palette.open {
                        self.handle_palette_key(&event.logical_key, event.text.as_deref());
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                        return;
                    }
                    if self.is_ctrl_shortcut(&event.logical_key, "s")
                        || matches!(event.logical_key, Key::Named(NamedKey::Save))
                    {
                        self.save();
                    } else if self.is_ctrl_shortcut(&event.logical_key, "n") {
                        self.new_note();
                    } else if self.is_ctrl_shortcut(&event.logical_key, "p") {
                        // Ctrl+P toggles the note-switcher palette.
                        if self.palette.open {
                            self.close_palette();
                        } else {
                            self.open_palette();
                        }
                    } else if self.is_ctrl_shortcut(&event.logical_key, "a")
                        && self.view == View::Editor
                    {
                        self.editor.select_all();
                    } else if self.is_ctrl_shortcut(&event.logical_key, "c")
                        && self.view == View::Editor
                    {
                        self.copy_selection();
                    } else if self.is_ctrl_shortcut(&event.logical_key, "x")
                        && self.view == View::Editor
                    {
                        self.cut_selection();
                    } else if self.is_ctrl_shortcut(&event.logical_key, "v")
                        && self.view == View::Editor
                    {
                        // Paste from the clipboard: text first, then image.
                        self.paste_clipboard();
                    } else if self.view == View::Editor
                        && self.modifiers.control_key()
                        && (self.is_ctrl_shortcut(&event.logical_key, "y")
                            || (self.modifiers.shift_key()
                                && matches!(
                                    event.logical_key,
                                    Key::Character(ref s) if s.eq_ignore_ascii_case("z")
                                )))
                    {
                        if self.editor.redo() {
                            self.dirty = true;
                            self.sync_current_working_note();
                        }
                    } else if self.is_ctrl_shortcut(&event.logical_key, "z")
                        && self.view == View::Editor
                        && !self.modifiers.shift_key()
                    {
                        if self.editor.undo() {
                            self.dirty = true;
                            self.sync_current_working_note();
                        }
                    } else if matches!(event.logical_key, Key::Named(NamedKey::Escape))
                        && self.view == View::Settings
                    {
                        self.view = View::Editor;
                    } else if self.view == View::Editor {
                        let changed = self.handle_key(&event.logical_key, event.text.as_deref());
                        if changed {
                            self.dirty = true;
                            self.sync_current_working_note();
                        }
                    }
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let s = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0).max(0.1);
                let (lines, dy_logical) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (y, y * 48.0),
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32 / 40.0, p.y as f32 / s),
                };
                let over_editor = self.view == View::Editor
                    && self.cursor.0 >= chrome::sidebar_width(self.sidebar_expanded);
                if over_editor {
                    // Clamp immediately against the last-known content height
                    // so a short document can't be scrolled at all — otherwise
                    // the wheel would set scroll_y, the next paint would clamp
                    // it back to 0, and the in-between frame flickers.
                    let max_scroll =
                        (self.content_height + page::MARGIN - self.viewport_height).max(0.0);
                    let proposed = (self.scroll_y - dy_logical).max(0.0);
                    if proposed <= max_scroll {
                        self.scroll_y = proposed;
                    }
                } else {
                    self.ui_scroll += lines;
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                // Only accept image drops when editing; ignore everything else
                // rather than risk writing random files into the store.
                if self.view != View::Editor {
                    return;
                }
                let is_image = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
                    .unwrap_or(false);
                if is_image {
                    self.ingest_image_file(&path);
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                } else {
                    eprintln!(
                        "wisp: ignored dropped file {} (not a png/jpg image)",
                        path.display()
                    );
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }
}

/// Open the window and run until the user closes it.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::from_store();
    event_loop.run_app(&mut app)?;
    Ok(())
}

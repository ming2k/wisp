//! Windowed app: a real flux swapchain driven from a winit window, editing a
//! note from the auto-managed store, with a flux-ui chrome (collapsible
//! sidebar + settings page) composited over the same canvas.
//!
//! flux owns the Vulkan instance/device; we hand it a `VkSurfaceKHR` created
//! with `ash-window` from flux's instance. Each frame builds the chrome with
//! flux-ui, then paints: the editor region with wisp's own page painter (when
//! the editor view is active) and the chrome on top. Keyboard drives a
//! `wisp_core::Editor`; Ctrl+S saves; the sidebar lists the window's Working
//! set, saved History, and Trash.

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::path::Path;
use std::time::{Duration, Instant};

use ash::vk;
use ash::vk::Handle;
use ash::Entry;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton as WinitButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
#[cfg(target_os = "linux")]
use winit::platform::x11::WindowAttributesExtX11;
#[cfg(target_os = "linux")]
use winit::window::WindowAttributes;
use winit::window::{CursorIcon, Theme as SystemTheme, Window, WindowId};

use flux_ui::{key, mods, Input, MouseButton, TextBuf};
use wisp_core::{Aliases, Editor, Note, NoteId, Settings, StartupMode, Store};
use wisp_render::{flux, ImageCache, TextEngine, Theme};

use crate::chrome::{self, ContextMenuState, FindField, FindState, PaletteState, View};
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
    /// Fatal startup error (e.g. the store is locked by another wisp
    /// instance). When set, [`run`] refuses to start and prints this to
    /// stderr instead of entering the event loop — editing a store another
    /// process owns would silently corrupt `aliases` / `settings`.
    fatal_error: Option<String>,
    /// Non-fatal warning surfaced in the status bar, e.g. the store could not
    /// be opened so edits live in memory only. Cleared once the cause is gone.
    store_warning: Option<String>,
    /// Most recent save failure message, surfaced in the status bar so the
    /// user knows their last `Ctrl+S` did not land (disk full, permission
    /// denied, …). Cleared on the next successful save.
    save_error: Option<String>,
    working_notes: Vec<WorkingNote>,
    settings: Settings,
    view: View,
    sidebar_expanded: bool,
    /// In-progress Settings edits, staged while the Settings page is open.
    /// `None` while not on the Settings page. The chrome mutates the draft
    /// instead of `settings` so changes aren't applied until the user clicks
    /// Save (commit + persist), Cancel (discard), or navigates away (discard).
    /// Reset swaps the draft for `Settings::default()` but keeps it staged.
    settings_draft: Option<Settings>,
    notes: Vec<(NoteId, String)>,
    trash_notes: Vec<(NoteId, String)>,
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
    /// Sidebar quick-filter state (the search icon in the panel header).
    /// Owned here because keystrokes are routed by the host while the
    /// filter is open, matching how the palette and find bar work.
    sidebar_search: chrome::SidebarSearch,
    /// Persistent edit buffer backing the sidebar search textfield. flux-ui's
    /// textfield owns the cursor/selection and edits this in place; the host
    /// feeds keystrokes/IME each frame via the per-frame `Input`. Kept here so
    /// the buffer (and flux's retained cursor) survives across frames.
    sidebar_search_buf: TextBuf,
    /// Committed UTF-8 text accumulated for flux-ui since the last frame
    /// (typed characters + IME commits), routed to whichever flux textfield
    /// is focused. Cleared at the end of each `redraw`.
    ui_text: String,
    /// Key edges accumulated for flux-ui since the last frame (Backspace,
    /// arrows, Home/End, …), as `(sentinel, pressed, repeat)`.
    ui_keys: Vec<(i32, bool, bool)>,
    /// Active IME preedit for the sidebar search field: `(text, caret byte
    /// offset)`. `None` while no composition is in progress. Fed to flux-ui's
    /// `Input` every frame while the field is focused so the preedit persists
    /// between IME events (flux-ui's `Input` is reset each frame).
    sidebar_preedit: Option<(String, u32)>,
    /// Whether the sidebar search field is mid-IME-composition. While true the
    /// host swallows non-shortcut key events so movement keys are handled by
    /// the IME (its internal caret), not by flux-ui's textfield.
    sidebar_composing: bool,
    /// Right-click context menu state (sidebar note rows). Owns the in-progress
    /// alias buffer and the targeted note id.
    context_menu: ContextMenuState,
    /// "Save changes before closing?" confirm dialog state. Opened from
    /// `apply_action(CloseWorkingNote)` when the targeted Working note is dirty.
    confirm_close: chrome::ConfirmCloseState,
    /// Note bodies keyed by id, powering the sidebar's full-text search
    /// (title/alias is matched from the row; bodies from here). The current
    /// note's body is mirrored on every edit; history bodies are loaded
    /// incrementally in `refresh_notes` and reconciled against the live note
    /// list. Kept on the host so chrome can search without per-frame clones.
    note_bodies: HashMap<NoteId, String>,
    /// Cached alias map, mirrored to `<store>/aliases`. Looked up when
    /// populating sidebar/palette rows so they show user-set titles.
    aliases: Aliases,
    /// Right mouse button state, tracked so flux-ui receives proper
    /// `mouse_pressed`/`mouse_released` edges for context-menu interactions.
    right_mouse_down: bool,
    pending_right_press: bool,
    pending_right_release: bool,
    /// In-note find/replace state. Owned here because the host computes
    /// matches against the editor body and routes keystrokes itself.
    find: FindState,
    /// Which find-bar field receives keystrokes this frame. Toggled with
    /// Tab inside the find bar.
    find_field: FindField,
    /// Last window-title bar string we set. `set_title` is cheap but the OS
    /// may still repaint its frame; we dedupe so a typing burst doesn't
    /// spam it dozens of times per second.
    last_title: String,
    /// When the editor body last changed (typing, paste, undo, …). Used by
    /// the autosave timer: once [`AUTOSAVE_DELAY`] elapses with no further
    /// edits, the dirty note(s) get written to `drafts/<id>.md` so a crash
    /// never costs more than a few seconds of work.
    last_edit_at: Option<Instant>,
    /// When the previous frame's autosave pass already wrote drafts for
    /// the current dirty state. Resets to `false` on any new edit so the
    /// timer debounce restarts.
    autosave_done_since_last_edit: bool,
    /// Cached `wisp_core::parse(body)` for the image-reference scan, kept
    /// across frames so a redraw without body changes (mouse move, hover)
    /// doesn't re-parse the whole document. Invalidated
    /// whenever the editor body changes.
    parsed_blocks: Vec<wisp_core::Block>,
    /// The body string the [`parsed_blocks`] cache was built from. When
    /// this differs from `self.editor.body()`, the cache is rebuilt.
    parsed_for_body: String,
    /// Active IME pre-edit: `(text, optional caret byte range within the text)`.
    /// `None` means no composition is in progress.
    ime_preedit: Option<(String, Option<(usize, usize)>)>,
    /// Guard against double-commit: when the user presses a key during
    /// composition and we manually commit the preedit text (because the
    /// IME let the key through — common on Linux Wayland), we store the
    /// committed text here so a subsequent [`Ime::Commit`] from the IME
    /// for the same text can be skipped. Cleared after one Commit, or
    /// when a new Preedit arrives.
    ime_manual_commit: Option<String>,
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
    /// Set by the last chrome build when the cursor was over a text-input
    /// widget (the sidebar search field), so [`update_cursor_icon`] can show
    /// a text (I-beam) cursor over it — matching the editor's affordance.
    chrome_cursor_over_text: bool,
    /// Last mouse press (time + position), for double/triple-click detection.
    last_click: Option<(Instant, (f32, f32), u32)>,
    /// Whether the editor caret is currently in its visible blink phase.
    caret_visible: bool,
    /// Next time the caret blink phase should toggle.
    caret_blink_next: Instant,
    last_frame: Instant,
}

/// Scrollbar visuals (editor-local logical pixels).
const SCROLLBAR_W: f32 = 10.0;
const SCROLLBAR_THUMB_MIN_H: f32 = 28.0;
const SCROLLBAR_MARGIN: f32 = 3.0;

/// How long after the last edit the autosave timer waits before writing
/// crash-recovery drafts. Long enough that a fast typist doesn't trigger a
/// disk write per keystroke; short enough that a crash loses at most a
/// few seconds of work.
const AUTOSAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(2_500);
const CARET_BLINK_PERIOD: Duration = Duration::from_millis(500);
/// Upper bound on the number of note bodies held in RAM for sidebar
/// full-text search. The cache lazily fills as History notes appear; without
/// a cap, a user with thousands of long notes would hold every body in
/// memory. Eviction drops the least-recently-needed entries while always
/// keeping the current note and the Working set (so live edits stay
/// searchable).
const NOTE_BODIES_CAP: usize = 512;
#[cfg(target_os = "linux")]
const LINUX_APP_ID: &str = "com.hihusky.wisp";
#[cfg(target_os = "linux")]
const LINUX_APP_INSTANCE: &str = "wisp";

#[cfg(target_os = "linux")]
fn with_linux_desktop_id(attrs: WindowAttributes) -> WindowAttributes {
    // Set the desktop identity on both Linux backends so the window is
    // associated with the `.desktop` entry / app id regardless of session
    // type. Wayland uses `general` as the app_id; X11 writes WM_CLASS as
    // `{instance}\0{general}\0`, so `general` becomes the res_class that
    // matches `StartupWMClass` in the .desktop file.
    let attrs = WindowAttributesExtWayland::with_name(attrs, LINUX_APP_ID, LINUX_APP_INSTANCE);
    WindowAttributesExtX11::with_name(attrs, LINUX_APP_ID, LINUX_APP_INSTANCE)
}

/// Count the words and non-newline characters in a note body, used in the
/// status bar. Words are Unicode-aware runs of non-whitespace; characters
/// exclude newlines (so a "5 line, 100 char" feel matches what the user
/// sees, not the storage byte count).
fn count_words_and_chars(body: &str) -> (usize, usize) {
    let words = body.split_whitespace().count();
    let chars = body.chars().filter(|c| *c != '\n' && *c != '\r').count();
    (words, chars)
}

/// Translate winit's modifier state into flux-ui's `FX_MOD_*` mask, fed to the
/// per-frame `Input` so widgets (the textfield's shift-to-select, ctrl
/// shortcuts) see the live modifiers.
fn flux_mods(m: ModifiersState) -> u32 {
    let mut mask = 0u32;
    if m.shift_key() {
        mask |= mods::SHIFT;
    }
    if m.control_key() {
        mask |= mods::CTRL;
    }
    if m.alt_key() {
        mask |= mods::ALT;
    }
    if m.super_key() {
        mask |= mods::SUPER;
    }
    mask
}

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
    let thumb_y = SCROLLBAR_MARGIN + (scroll_y / max_scroll) * (track_h - thumb_h).max(0.0);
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
    /// recent note, or a fresh blank one. If a crash-recovery draft exists
    /// for a note, prefer it over the saved body and mark the editor dirty
    /// so the user can review (Ctrl+S to keep, Ctrl+Z to discard). No
    /// SAMPLE is injected — this is the real product surface.
    pub fn from_store() -> Self {
        // Load settings before choosing the landing note: the startup mode
        // decides whether we reopen the last note or start blank.
        let opened = Store::open_default();
        let settings = opened
            .as_ref()
            .ok()
            .map(|s| s.load_settings())
            .unwrap_or_default();
        let mut fatal_error: Option<String> = None;
        let (store, editor, recovered, store_warning) = match opened {
            Ok(mut store) => {
                // Hold an advisory exclusive lock for the editor's lifetime so
                // a second wisp instance on the same store fails fast. CLI
                // tooling (export/png) opens without locking and is unaffected.
                if let Err(e) = store.acquire_lock() {
                    // Locked by another instance, or a genuine I/O failure on
                    // the lock file. Refuse to edit rather than silently race
                    // on aliases/settings/notes; `run()` will print this and
                    // exit before the event loop.
                    fatal_error = Some(format!("wisp could not open the note store: {e}"));
                    (None, Editor::empty(), false, None)
                } else {
                    let aliases = store.load_aliases();
                    let list = store.list(&aliases).unwrap_or_default();
                    // Pick the most-recent note id that has either a saved body
                    // OR a pending draft — drafts sort first because they imply
                    // recent edits. NewNote startup always starts blank.
                    let pick = if matches!(settings.startup, StartupMode::NewNote) {
                        None
                    } else {
                        list.first().map(|m| m.id)
                    };
                    let mut recovered = false;
                    let editor = match pick {
                        Some(id) => {
                            // Prefer the crash-recovery draft if one exists: its
                            // body is at least as new as the saved note's.
                            let mut note = store.load(id).unwrap_or_else(|_| Note::new());
                            if let Some(draft_body) = store.load_draft(id) {
                                if draft_body != note.body {
                                    note.body = draft_body;
                                    recovered = true;
                                }
                            }
                            Editor::new(note)
                        }
                        None => Editor::empty(),
                    };
                    (Some(store), editor, recovered, None)
                }
            }
            Err(e) => {
                // Store unusable (no home dir, permissions, …): keep editing
                // in memory but warn loudly so the user doesn't lose an hour
                // of typing to a silent fallback.
                let msg = format!("could not open note store ({e}); editing in memory only");
                log::warn!("{msg}");
                (None, Editor::empty(), false, Some(msg))
            }
        };
        let aliases = store.as_ref().map(|s| s.load_aliases()).unwrap_or_default();
        let data_dir = store
            .as_ref()
            .map(|s| s.data_root().display().to_string())
            .unwrap_or_else(|| "(in-memory; no store)".to_string());
        let now = Instant::now();
        let mut app = App {
            window: None,
            ui: None,
            gfx: None,
            store,
            editor,
            fatal_error,
            store_warning,
            save_error: None,
            working_notes: Vec::new(),
            settings,
            view: View::Editor,
            sidebar_expanded: settings.sidebar_expanded,
            notes: Vec::new(),
            trash_notes: Vec::new(),
            data_dir,
            scroll_y: 0.0,
            content_height: 0.0,
            viewport_height: 0.0,
            last_caret: 0,
            scroll_drag: None,
            scroll_thumb: None,
            palette: PaletteState::new(),
            sidebar_search: chrome::SidebarSearch::new(),
            sidebar_search_buf: TextBuf::new(256, ""),
            ui_text: String::new(),
            ui_keys: Vec::new(),
            sidebar_preedit: None,
            sidebar_composing: false,
            context_menu: ContextMenuState::new(),
            confirm_close: chrome::ConfirmCloseState::new(),
            note_bodies: HashMap::new(),
            aliases,
            right_mouse_down: false,
            pending_right_press: false,
            pending_right_release: false,
            find: FindState::new(),
            find_field: FindField::Query,
            settings_draft: None,
            last_title: String::new(),
            last_edit_at: None,
            autosave_done_since_last_edit: false,
            parsed_blocks: Vec::new(),
            parsed_for_body: String::new(),
            // If we recovered edits from a crash-recovery draft, the editor
            // is dirty from frame zero; mark it so the title bar shows •
            // and the user knows to review. We don't kick the autosave
            // timer (no `note_edit`) because the draft is already on disk.
            dirty: recovered,
            ime_preedit: None,
            ime_manual_commit: None,
            clipboard: None,
            // Input accumulated between frames and fed to flux-ui.
            cursor: (0.0, 0.0),
            mouse_down: false,
            pending_press: false,
            pending_release: false,
            ui_scroll: 0.0,
            modifiers: ModifiersState::empty(),
            drag_selecting: false,
            chrome_cursor_over_text: false,
            last_click: None,
            caret_visible: true,
            caret_blink_next: now + CARET_BLINK_PERIOD,
            last_frame: now,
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
    /// The stored title is the *display* title: alias if set, otherwise the
    /// title derived from the note's first non-empty line.
    ///
    /// Also reconciles the full-text-search body cache (`note_bodies`):
    /// history bodies not yet cached are loaded lazily, and entries for notes
    /// no longer in the store (or open Working set) are dropped. Working notes
    /// are always live in the editor/working set, so their bodies never need
    /// loading here.
    fn refresh_notes(&mut self) {
        if let Some(store) = self.store.as_ref() {
            let list: Vec<(NoteId, String)> = store
                .list(&self.aliases)
                .map(|list| {
                    list.into_iter()
                        .map(|m| (m.id, m.display_title().to_string()))
                        .collect()
                })
                .unwrap_or_default();
            self.trash_notes = store
                .list_trash(&self.aliases)
                .map(|list| {
                    list.into_iter()
                        .map(|m| (m.id, m.display_title().to_string()))
                        .collect()
                })
                .unwrap_or_default();

            // Lazily fill the body cache for newly-seen history notes. Each
            // body is read at most once per lifetime in the cache; edits to
            // the current note are mirrored by `sync_current_working_note`.
            for (id, _) in &list {
                if !self.note_bodies.contains_key(id) {
                    if let Ok(note) = store.load(*id) {
                        self.note_bodies.insert(*id, note.body);
                    }
                }
            }
            // Drop cached bodies whose notes are gone from History AND Working.
            // Keep the current editor note (it may be brand-new/unsaved).
            let live: HashSet<NoteId> = list
                .iter()
                .map(|(id, _)| *id)
                .chain(self.working_notes.iter().map(|w| w.note.id))
                .chain(std::iter::once(self.editor.note().id))
                .collect();
            self.note_bodies.retain(|id, _| live.contains(id));

            // Bound the body cache: if it's grown past the cap (lots of
            // history notes), drop entries that aren't the current note or a
            // dirty Working note. Those re-populate lazily on next refresh.
            if self.note_bodies.len() > NOTE_BODIES_CAP {
                let protected: HashSet<NoteId> = self
                    .working_notes
                    .iter()
                    .map(|w| w.note.id)
                    .chain(std::iter::once(self.editor.note().id))
                    .collect();
                let mut removable: Vec<NoteId> = self
                    .note_bodies
                    .keys()
                    .filter(|id| !protected.contains(id))
                    .copied()
                    .collect();
                let excess = self.note_bodies.len().saturating_sub(NOTE_BODIES_CAP);
                removable.truncate(excess);
                for id in removable {
                    self.note_bodies.remove(&id);
                }
            }

            self.notes = list;
        } else {
            self.notes.clear();
            self.trash_notes.clear();
        }
    }

    fn sync_current_working_note(&mut self) {
        let current = WorkingNote {
            note: self.editor.note().clone(),
            dirty: self.dirty,
        };
        // Mirror the live body into the search cache so a query against the
        // note the user is actively typing in stays in sync frame-to-frame.
        self.note_bodies
            .insert(current.note.id, current.note.body.clone());
        match self
            .working_notes
            .iter()
            .position(|entry| entry.note.id == current.note.id)
        {
            Some(index) => self.working_notes[index] = current,
            None => self.working_notes.insert(0, current),
        }
        self.update_window_title();
    }

    fn stash_current_working_note(&mut self) {
        self.sync_current_working_note();
    }

    fn set_editor(&mut self, note: Note, dirty: bool) {
        self.stash_current_working_note();
        self.activate_editor(note, dirty);
    }

    fn activate_editor(&mut self, note: Note, dirty: bool) {
        self.editor = Editor::new(note);
        self.editor.clear_history();
        self.dirty = dirty;
        self.scroll_y = 0.0;
        self.view = View::Editor;
        self.sync_current_working_note();
        self.update_window_title();
    }

    /// The OS window title reflects the current note: `<title> — wisp`, with
    /// a leading `•` while there are unsaved edits. Called whenever the
    /// current note, dirty flag, or alias changes — so the title bar matches
    /// what the user just did. Dedupes against the last set string so a
    /// typing burst doesn't spam the window system.
    fn update_window_title(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let title = self
            .aliases
            .get(self.editor.note().id)
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.editor.note().title().to_string());
        let bar = if self.dirty {
            format!("• {title} — wisp")
        } else {
            format!("{title} — wisp")
        };
        if bar == self.last_title {
            return;
        }
        window.set_title(&bar);
        self.last_title = bar;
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
            if let Ok(mut note) = store.load(id) {
                // Prefer a crash-recovery draft over the saved body. If the
                // draft differs, treat the editor as dirty so the user can
                // review before overwriting the saved note.
                let mut dirty = false;
                if let Some(draft_body) = store.load_draft(id) {
                    if draft_body != note.body {
                        note.body = draft_body;
                        dirty = true;
                    }
                }
                self.set_editor(note, dirty);
            }
        }
    }

    /// Resolve a wikilink target (case-insensitive) to a note by alias
    /// first, then derived title, then first-line body match. Opens it if
    /// found; otherwise a dangling link is a silent no-op (logged). Called
    /// from Ctrl/Cmd-click on `[[target]]`.
    fn open_note_by_name(&mut self, target: &str) {
        let needle = target.trim().to_lowercase();
        if needle.is_empty() {
            return;
        }
        // Alias is the strongest signal: the user explicitly named the note.
        let alias_hit = self
            .aliases
            .iter()
            .find(|(id, a)| {
                self.notes.iter().any(|(note_id, _)| note_id == id) && a.to_lowercase() == needle
            })
            .map(|(id, _)| id);
        if let Some(id) = alias_hit {
            self.open_note(id);
            return;
        }
        // Fall back to derived titles from the cached note list.
        let title_hit = self
            .notes
            .iter()
            .find(|(_, t)| t.to_lowercase() == needle)
            .map(|(id, _)| *id);
        if let Some(id) = title_hit {
            self.open_note(id);
            return;
        }
        // Last resort: prefix match on the title (so "[[Proj]]" finds
        // "Project X") — common note-app behaviour.
        let prefix_hit = self
            .notes
            .iter()
            .find(|(_, t)| t.to_lowercase().starts_with(&needle))
            .map(|(id, _)| *id);
        if let Some(id) = prefix_hit {
            self.open_note(id);
            return;
        }
        log::warn!("no note matches wikilink target {target:?}");
    }

    fn new_note(&mut self) {
        let note = self.store.as_ref().map(Store::create).unwrap_or_default();
        self.set_editor(note, false);
    }

    fn working_note_rows(&self) -> Vec<chrome::NoteRow> {
        let mut rows = Vec::new();
        let mut pushed_current = false;
        for entry in &self.working_notes {
            let is_current = entry.note.id == self.editor.note().id;
            let note = if is_current {
                self.editor.note()
            } else {
                &entry.note
            };
            let dirty = if is_current { self.dirty } else { entry.dirty };
            pushed_current |= is_current;
            rows.push(chrome::NoteRow {
                id: note.id,
                title: note.title().to_string(),
                alias: self.aliases.get(note.id).map(|s| s.to_string()),
                dirty,
            });
        }
        if !pushed_current {
            rows.insert(
                0,
                chrome::NoteRow {
                    id: self.editor.note().id,
                    title: self.editor.note().title().to_string(),
                    alias: self
                        .aliases
                        .get(self.editor.note().id)
                        .map(|s| s.to_string()),
                    dirty: self.dirty,
                },
            );
        }
        rows
    }

    fn history_note_rows(&self) -> Vec<(NoteId, String)> {
        self.notes.clone()
    }

    fn trash_note_rows(&self) -> Vec<(NoteId, String)> {
        self.trash_notes.clone()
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
                let n = self.settings.tab_width.round().clamp(1.0, 8.0) as usize;
                self.editor.insert(&" ".repeat(n));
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
                        if self.settings.auto_pair && t.chars().count() == 1 {
                            let ch = t.chars().next().unwrap();
                            if self.auto_pair_insert(ch) {
                                return true;
                            }
                        }
                        self.editor.insert(t);
                        return true;
                    }
                }
                false
            }
        }
    }

    /// Insert a matching closer for `ch` and leave the caret between the pair.
    /// Returns `false` for characters that are not auto-paired so the caller
    /// falls back to a plain insert.
    fn auto_pair_insert(&mut self, ch: char) -> bool {
        let close = match ch {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            '"' | '\'' | '`' => Some(ch),
            _ => None,
        };
        let Some(close) = close else {
            return false;
        };
        let mut pair = String::new();
        pair.push(ch);
        pair.push(close);
        self.editor.insert(&pair);
        // Sit the caret between the opener and the closer.
        self.editor.move_left();
        true
    }

    fn is_ctrl_shortcut(&self, key: &Key, ch: &str) -> bool {
        self.modifiers.control_key()
            && matches!(key, Key::Character(s) if s.eq_ignore_ascii_case(ch))
    }

    fn save(&mut self) {
        let Some(store) = self.store.as_ref() else {
            // No store ⇒ in-memory only; silently succeed (no I/O to fail).
            self.dirty = false;
            self.sync_current_working_note();
            return;
        };
        // Run the store-side work first so the immutable `store` borrow ends
        // before we touch `self` again (refresh_notes / etc.).
        let id = self.editor.note().id;
        let saved = store.save(self.editor.note_mut());
        match saved {
            Ok(()) => {
                if let Err(e) = store.discard_draft(id) {
                    log::warn!("could not discard draft for {id}: {e}");
                }
                self.dirty = false;
                self.save_error = None;
                self.sync_current_working_note();
                self.refresh_notes();
                self.update_window_title();
            }
            Err(e) => {
                // Surface the failure to the status bar (B4) — the user's
                // mental model is that "no • means saved", so a silent log
                // here would lose data on a full disk or permission error.
                let msg = format!("save failed: {e}");
                log::error!("{msg}");
                self.save_error = Some(msg);
            }
        }
    }

    /// Mark the editor as having just changed. Resets the autosave debounce
    /// timer and the "we already autosaved this revision" flag, so the next
    /// quiet window will write a fresh draft. Called from every code path
    /// that mutates the editor body (typing, paste, undo, IME commit, etc.)
    /// instead of sprinkling the same bookkeeping at each call site.
    fn note_edit(&mut self) {
        self.reset_caret_blink();
        self.dirty = true;
        self.last_edit_at = Some(Instant::now());
        self.autosave_done_since_last_edit = false;
        self.sync_current_working_note();
        self.update_window_title();
        // If find is open, recompute matches so highlights track the live
        // body. Cheap (one substring scan); the focused index is clamped.
        if self.find.open {
            self.find.recompute(self.editor.body());
            self.snap_find_to_caret();
        }
    }

    /// Drive the crash-recovery autosave. Once [`AUTOSAVE_DELAY`] has
    /// elapsed since the last edit (and we haven't already saved a draft
    /// for this revision), write drafts for the current note and every
    /// dirty working note. Silent on success, and
    /// `dirty` stays `true` because the user hasn't explicitly saved.
    fn tick_autosave(&mut self) {
        if self.autosave_done_since_last_edit {
            return;
        }
        let Some(last) = self.last_edit_at else {
            return;
        };
        if last.elapsed() < AUTOSAVE_DELAY {
            return;
        }
        let Some(store) = self.store.as_ref() else {
            // No store ⇒ nothing to persist; mark done so we don't keep
            // checking every frame.
            self.autosave_done_since_last_edit = true;
            return;
        };
        // Always include the current note if it has unsaved edits.
        let mut saved_any = false;
        let mut autosave_err: Option<String> = None;
        if self.dirty {
            let id = self.editor.note().id;
            let body = self.editor.body();
            if let Err(e) = store.save_draft(id, body) {
                log::warn!("autosave draft for {id} failed: {e}");
                autosave_err = Some(format!("autosave failed: {e}"));
            } else {
                saved_any = true;
            }
        }
        // Also shadow every other dirty working note.
        for entry in &self.working_notes {
            if !entry.dirty {
                continue;
            }
            if entry.note.id == self.editor.note().id {
                continue;
            }
            if let Err(e) = store.save_draft(entry.note.id, &entry.note.body) {
                log::warn!("autosave draft for {} failed: {e}", entry.note.id);
                autosave_err = Some(format!("autosave failed: {e}"));
            } else {
                saved_any = true;
            }
        }
        if saved_any {
            log::debug!("autosave wrote drafts");
        }
        // Surface a persistent autosave failure so crash recovery silently
        // dying on a full disk can't leave the user unprotected (B4). A
        // later successful explicit save clears it.
        if let Some(msg) = autosave_err {
            self.save_error = Some(msg);
        }
        self.autosave_done_since_last_edit = true;
    }

    fn reset_caret_blink(&mut self) {
        self.caret_visible = true;
        self.caret_blink_next = Instant::now() + CARET_BLINK_PERIOD;
    }

    fn persist_settings(&self) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.save_settings(&self.settings) {
                log::warn!("could not save settings: {e}");
            }
        }
    }

    /// The platform's reported colour-scheme preference (`true` = dark).
    fn system_dark(&self) -> Option<bool> {
        self.window
            .as_ref()
            .and_then(|w| w.theme())
            .map(|t| matches!(t, SystemTheme::Dark))
    }

    /// Resolve the effective light/dark choice from the theme setting and the
    /// platform preference (used only by Auto).
    fn dark(&self) -> bool {
        self.settings.is_dark(self.system_dark())
    }

    /// Given the full editor region width, return the (possibly narrowed)
    /// text-column width and the left offset that centres it. Driven by the
    /// `page_width` setting.
    fn editor_column(&self, full_w: f32) -> (f32, f32) {
        let page_w = full_w.min(self.settings.page_width.max(1.0));
        let x_off = ((full_w - page_w) / 2.0).max(0.0);
        (page_w, x_off)
    }

    /// Map the user-chosen font family onto the flux-text family enum.
    fn flux_family(&self) -> wisp_render::Family {
        match self.settings.font_family {
            wisp_core::FontFamily::Sans => wisp_render::Family::FLUX_TEXT_FAMILY_SANS,
            wisp_core::FontFamily::Serif => wisp_render::Family::FLUX_TEXT_FAMILY_SERIF,
            wisp_core::FontFamily::Mono => wisp_render::Family::FLUX_TEXT_FAMILY_MONO,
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
            .and_then(|s| s.search(&self.palette.query, &self.aliases).ok())
            .map(|metas| {
                metas
                    .into_iter()
                    .map(|m| chrome::NoteRow {
                        id: m.id,
                        title: m.title,
                        alias: m.alias,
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

    // ---- sidebar quick-filter --------------------------------------
    // (Editing is owned by flux-ui's textfield; see the KeyboardInput and
    // `redraw` input-feeding code. Nothing host-side here anymore.)

    // ---- note context menu (alias / trash) --------------------------

    /// Whether a Working note (current or stashed) has unsaved edits.
    fn is_working_note_dirty(&self, id: NoteId) -> bool {
        let current_dirty = self.editor.note().id == id && self.dirty;
        let stashed_dirty = self
            .working_notes
            .iter()
            .any(|entry| entry.note.id == id && entry.dirty);
        current_dirty || stashed_dirty
    }

    /// Display title (alias if set, otherwise the derived title) of a Working
    /// note, for the confirm dialog message. Returns "Untitled" if the id
    /// isn't in the Working set (shouldn't happen — the menu targets a row).
    fn working_note_display_title(&self, id: NoteId) -> String {
        if let Some(a) = self.aliases.get(id) {
            return a.to_string();
        }
        for entry in &self.working_notes {
            if entry.note.id == id {
                return entry.note.title().to_string();
            }
        }
        self.editor.note().title().to_string()
    }

    /// Remove `id` from this window's Working set and activate the next note.
    /// Callers must have already resolved the dirty case (save / discard via
    /// the confirm dialog) — this unconditionally closes.
    fn close_working_note(&mut self, id: NoteId) {
        self.working_notes.retain(|entry| entry.note.id != id);
        self.note_bodies.remove(&id);
        if self.editor.note().id != id {
            return;
        }

        if let Some(next) = self.working_notes.first().cloned() {
            self.activate_editor(next.note, next.dirty);
            return;
        }

        let next_history = self
            .store
            .as_ref()
            .and_then(|s| s.list(&self.aliases).ok())
            .and_then(|list| list.into_iter().find(|m| m.id != id).map(|m| m.id));
        if let Some(next_id) = next_history {
            if let Some(store) = self.store.as_ref() {
                if let Ok(note) = store.load(next_id) {
                    self.activate_editor(note, false);
                    return;
                }
            }
        }
        let note = self.store.as_ref().map(Store::create).unwrap_or_default();
        self.activate_editor(note, false);
    }

    /// Save a Working note by id: the current editor note goes through the
    /// normal [`save`] path; a stashed note is written to the store directly.
    /// Used by the confirm dialog's "Save" choice for a non-current note.
    fn save_working_note(&mut self, id: NoteId) {
        if self.editor.note().id == id {
            self.save();
            return;
        }
        let Some(store) = self.store.as_ref() else {
            // No store ⇒ nothing to persist; just mark it clean.
            if let Some(entry) = self.working_notes.iter_mut().find(|e| e.note.id == id) {
                entry.dirty = false;
            }
            return;
        };
        let saved = self
            .working_notes
            .iter_mut()
            .find(|e| e.note.id == id)
            .map(|entry| {
                let rc = store.save(&mut entry.note);
                entry.dirty = false;
                let _ = store.discard_draft(id);
                rc
            });
        if matches!(saved, Some(Ok(()))) {
            self.refresh_notes();
        } else if let Some(Err(e)) = saved {
            log::error!("save failed: {e}");
        }
    }

    /// Discard any crash-recovery draft for `id` (the "Don't Save" choice).
    /// The in-memory Working entry is dropped by the subsequent
    /// [`close_working_note`]; this just prevents the autosave draft from
    /// resurrecting the discarded content next time the note opens.
    fn discard_working_note_draft(&mut self, id: NoteId) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.discard_draft(id) {
                log::warn!("could not discard draft for {id}: {e}");
            }
        }
    }

    /// Move a note to the store trash, refresh the sidebar, and switch the
    /// editor to another note (or a fresh blank one) when the active note was
    /// trashed. No-op without a store.
    fn trash_note(&mut self, id: NoteId) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let dirty_note = if self.editor.note().id == id && self.dirty {
            Some(self.editor.note().clone())
        } else {
            self.working_notes
                .iter()
                .find(|w| w.note.id == id && w.dirty)
                .map(|w| w.note.clone())
        };
        if let Some(mut note) = dirty_note {
            if let Err(e) = store.save(&mut note) {
                log::error!("could not save note {id} before trashing: {e}");
                return;
            }
        }
        if let Err(e) = store.trash(id) {
            log::error!("could not trash note {id}: {e}");
            return;
        }
        // Drop it from the working set too, so the sidebar updates.
        self.working_notes.retain(|w| w.note.id != id);
        // Clean up any orphaned crash-recovery draft for the trashed note.
        if let Err(e) = store.discard_draft(id) {
            log::warn!("could not discard draft for trashed {id}: {e}");
        }
        // If we trashed the note currently in the editor, switch away.
        if self.editor.note().id == id {
            // Prefer the most-recent remaining note, else a fresh blank.
            let next = self
                .store
                .as_ref()
                .and_then(|s| s.list(&self.aliases).ok())
                .and_then(|list| list.first().map(|m| m.id));
            match next {
                Some(nid) => self.open_note(nid),
                None => self.new_note(),
            }
        }
        self.refresh_notes();
    }

    /// Set (or clear, on empty `text`) the alias for `id`, persist it, and
    /// refresh any cached titles. The editor stays on whatever note it was
    /// on; only the sidebar/palette lists and the alias cache change.
    fn commit_alias(&mut self, id: NoteId, text: String) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if let Err(e) = store.set_alias(id, &text, &mut self.aliases) {
            log::error!("could not save alias for {id}: {e}");
            return;
        }
        self.refresh_notes();
        if self.palette.open {
            self.refresh_palette();
        }
        self.update_window_title();
    }

    /// Handle a keystroke while a sidebar row's inline alias editor is active.
    /// Printable characters extend the buffer, `Backspace` pops, `Enter`
    /// commits via [`Self::commit_alias`] and closes the editor, `Escape`
    /// cancels.
    fn handle_inline_alias_key(&mut self, key: &Key, text: Option<&str>) {
        match key {
            Key::Named(NamedKey::Enter) => {
                let id = self.context_menu.target;
                let buf = std::mem::take(&mut self.context_menu.buf);
                self.context_menu.close();
                if let Some(id) = id {
                    self.commit_alias(id, buf);
                }
            }
            Key::Named(NamedKey::Escape) => {
                self.context_menu.close();
            }
            Key::Named(NamedKey::Backspace) => {
                self.context_menu.buf.pop();
            }
            _ => {
                if let Some(t) = text {
                    if !t.is_empty() && !t.chars().all(|c| c.is_control()) {
                        self.context_menu.buf.push_str(t);
                    }
                }
            }
        }
    }

    /// Store `bytes` as a media blob and insert a Markdown image reference at
    /// the caret. Returns `true` on success.
    fn insert_media_bytes(&mut self, bytes: Vec<u8>, ext: &str) -> bool {
        let Some(store) = self.store.as_ref() else {
            log::warn!("cannot ingest media without a store");
            return false;
        };
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        // Only accept formats the renderer can decode.
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
            log::warn!("unsupported media extension '{ext}' (png/jpg only)");
            return false;
        }
        let ext = if ext == "jpeg" { "jpg" } else { ext.as_str() };
        match store.add_media(&bytes, ext) {
            Ok(reference) => {
                let snippet = format!("![]({reference})");
                self.editor.insert(&snippet);
                self.note_edit();
                true
            }
            Err(e) => {
                log::error!("could not store media: {e}");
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
            Err(e) => {
                log::warn!("could not read dropped file {}: {e}", path.display());
            }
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
                    log::warn!("clipboard not available: {e}");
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
            Err(e) => {
                log::warn!("could not copy to clipboard: {e}");
            }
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
                self.note_edit();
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
            self.note_edit();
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
                    log::warn!("clipboard not available: {e}");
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
            log::error!("clipboard image encode failed: {e}");
            return;
        }
        let _ = self.insert_media_bytes(png_bytes, "png");
    }

    fn cursor_over_editor(&self) -> bool {
        self.view == View::Editor && self.cursor.0 >= chrome::sidebar_width(self.sidebar_expanded)
    }

    fn editor_text_focus_active(&self) -> bool {
        !(self.view != View::Editor
            || self.palette.open
            || self.context_menu.is_editing()
            || self.find.open
            || self.sidebar_search.open
                && self.sidebar_expanded
                && self.sidebar_search.is_focused())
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
            } else if self.chrome_cursor_over_text {
                // Over a chrome text-input widget (e.g. the sidebar search
                // field): show the I-beam so it reads as typeable.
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
        let full_w = (logical_w - sidebar_w).max(1.0);
        let (page_w, x_off) = self.editor_column(full_w);
        let theme = if self.dark() {
            Theme::dark()
        } else {
            Theme::light()
        };
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
        };

        Some(page::hit_test_note(
            &gfx.engine,
            theme,
            self.editor.body(),
            Some(self.editor.caret()),
            &gfx.images,
            self.cursor.0 - sidebar_w - x_off,
            self.cursor.1,
            page_w,
            self.scroll_y,
            &layout,
        ))
    }

    /// Apply a chrome action; returns true if the document changed.
    fn apply_action(&mut self, action: chrome::Action) {
        match action {
            chrome::Action::ToggleSidebar => {
                self.sidebar_expanded = !self.sidebar_expanded;
                // Collapsing the panel hides the filter input; drop any
                // open query so it isn't silently capturing keystrokes or
                // narrowing the list the next time the panel opens.
                if !self.sidebar_expanded {
                    self.sidebar_search.close();
                }
            }
            chrome::Action::OpenNote(id) => {
                self.open_note(id);
                self.close_palette();
            }
            chrome::Action::CloseWorkingNote(id) => {
                // A dirty note needs an explicit decision: open the confirm
                // dialog. A clean note (or one with no store) closes at once.
                if self.is_working_note_dirty(id) && self.store.is_some() {
                    let title = self.working_note_display_title(id);
                    self.confirm_close.open(id, title);
                } else {
                    self.close_working_note(id);
                }
            }
            chrome::Action::ConfirmCloseSave(id) => {
                self.confirm_close.close();
                self.save_working_note(id);
                self.close_working_note(id);
            }
            chrome::Action::ConfirmCloseDiscard(id) => {
                self.confirm_close.close();
                self.discard_working_note_draft(id);
                self.close_working_note(id);
            }
            chrome::Action::ConfirmCloseCancel => {
                self.confirm_close.close();
            }
            chrome::Action::TrashNote(id) => {
                self.trash_note(id);
            }
            chrome::Action::FindNext => {
                self.find_next(false);
            }
            chrome::Action::FindPrevious => {
                self.find_next(true);
            }
            chrome::Action::ReplaceOne => {
                self.replace_one();
            }
            chrome::Action::ReplaceAll => {
                self.replace_all();
            }
            chrome::Action::SettingsSave => {
                if let Some(draft) = self.settings_draft.take() {
                    self.settings = draft;
                    self.persist_settings();
                }
                self.view = View::Editor;
            }
            chrome::Action::SettingsCancel => {
                self.settings_draft = None;
                self.view = View::Editor;
            }
            chrome::Action::SettingsReset => {
                if let Some(draft) = self.settings_draft.as_mut() {
                    *draft = Settings::default();
                }
            }
        }
    }

    // ---- in-note find/replace ---------------------------------------

    /// Open the find bar with the query focused. Preserves the previous
    /// query (handy for the common "glance, escape, refine" flow). If a
    /// non-empty selection is in the editor, seed the query with it — the
    /// natural "I just selected this, now find all of them" gesture.
    fn open_find(&mut self) {
        if self.find.open {
            return;
        }
        self.find.open();
        if let Some((lo, hi)) = self.editor.selection() {
            let body = self.editor.body();
            let lo = lo.min(body.len());
            let hi = hi.min(body.len());
            if hi > lo {
                let selected = body[lo..hi].to_string();
                // Only seed from single-line selections (no newlines), so an
                // accidental select-all doesn't dump the whole note in.
                if !selected.contains('\n') && selected.len() <= 64 {
                    self.find.query = selected;
                }
            }
        }
        self.find_field = FindField::Query;
        self.find.recompute(self.editor.body());
        // Snap onto the first match past the caret so Enter starts moving.
        self.snap_find_to_caret();
    }

    fn close_find(&mut self) {
        self.find.close();
        // Clear the selection if it was set by find navigation, so the user
        // doesn't see a stale highlight. We can't perfectly tell whether the
        // current selection was user-made or find-driven; conservative
        // behavior is to leave it (the user might be mid-edit).
    }

    /// Advance the focused match. `reverse` flips direction. The focused
    /// match becomes the editor selection so it's visibly emphasized, and
    /// the scroll-follow code keeps it on screen.
    fn find_next(&mut self, reverse: bool) {
        let m = if reverse {
            self.find.previous()
        } else {
            self.find.next()
        };
        if let Some((lo, hi)) = m {
            self.editor.select_range(lo, hi);
        }
    }

    /// Snap the focused match to the first one at or after the caret, so
    /// opening find doesn't dump the user at match #1 when they're reading
    /// midway through the document.
    fn snap_find_to_caret(&mut self) {
        let caret = self.editor.caret();
        let idx = self
            .find
            .matches
            .iter()
            .position(|(lo, _)| *lo >= caret)
            .or_else(|| {
                // Wrap: if nothing's after the caret, the first match is
                // closest.
                (!self.find.matches.is_empty()).then_some(0)
            });
        self.find.current = idx.map(|i| i as i32).unwrap_or(-1);
    }

    /// Replace the focused match with `find.replace` and advance to the
    /// next match.
    fn replace_one(&mut self) {
        if !self.find.open || self.find.matches.is_empty() {
            return;
        }
        let idx = self.find.current as usize;
        let Some(&(lo, hi)) = self.find.matches.get(idx) else {
            return;
        };
        // Replace [lo, hi) in the editor with `replace`. The Editor API
        // doesn't have a direct "replace selection", so set the selection
        // and backspace + insert.
        self.editor.select_range(lo, hi);
        let replacement = self.find.replace.clone();
        // `backspace` deletes the active selection; then insert.
        if self.editor.backspace() {
            self.editor.insert(&replacement);
            self.note_edit();
        }
        // Recompute matches (the body changed) and try to land on the
        // same logical position (next match past the new caret).
        self.find.recompute(self.editor.body());
        self.snap_find_to_caret();
    }

    /// Replace every match in the document with `find.replace`. Runs from
    /// the end of the document backward so byte offsets stay valid as we
    /// mutate.
    fn replace_all(&mut self) {
        if !self.find.open || self.find.matches.is_empty() {
            return;
        }
        let replacement = self.find.replace.clone();
        let matches: Vec<(usize, usize)> = self.find.matches.clone();
        let mut count = 0usize;
        // Walk in reverse so earlier byte offsets don't shift.
        for (lo, hi) in matches.into_iter().rev() {
            self.editor.select_range(lo, hi);
            if self.editor.backspace() {
                self.editor.insert(&replacement);
                count += 1;
            }
        }
        if count > 0 {
            self.note_edit();
        }
        self.find.recompute(self.editor.body());
        self.snap_find_to_caret();
    }

    /// Handle a keystroke while the find bar is open. `field` is which
    /// text input is focused.
    fn handle_find_key(&mut self, key: &Key, text: Option<&str>) {
        let buf = match self.find_field {
            FindField::Query => &mut self.find.query,
            FindField::Replace => &mut self.find.replace,
        };
        match key {
            Key::Named(NamedKey::Escape) => {
                self.close_find();
            }
            Key::Named(NamedKey::Enter) => {
                // Shift+Enter = previous; plain Enter = next.
                if self.find_field == FindField::Query {
                    self.find_next(self.modifiers.shift_key());
                } else {
                    // Ctrl+Enter in replace field = replace one.
                    if self.modifiers.control_key() {
                        self.replace_one();
                    }
                }
            }
            Key::Named(NamedKey::Tab) => {
                // Tab toggles fields; Shift+Tab reverses.
                self.find_field =
                    if self.modifiers.shift_key() || self.find_field == FindField::Replace {
                        FindField::Query
                    } else {
                        FindField::Replace
                    };
            }
            Key::Named(NamedKey::Backspace) => {
                buf.pop();
                if self.find_field == FindField::Query {
                    self.find.recompute(self.editor.body());
                    self.snap_find_to_caret();
                }
            }
            _ => {
                if let Some(t) = text {
                    if !t.is_empty() && !t.chars().all(|c| c.is_control()) {
                        buf.push_str(t);
                        if self.find_field == FindField::Query {
                            self.find.recompute(self.editor.body());
                            self.snap_find_to_caret();
                        }
                    }
                }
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
        let frame_at = Instant::now();
        let dt = (frame_at - self.last_frame).as_secs_f32();
        self.last_frame = frame_at;

        // Drive the crash-recovery autosave once per frame. Cheap when
        // nothing's dirty; debounced when the user is actively typing so
        // we don't hit the disk on every keystroke.
        self.tick_autosave();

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
        // Right mouse button edges drive context-menu open/close in flux-ui's
        // overlay layer (and feed `f.response().right_clicked` for sidebar
        // rows).
        input.set_mouse_down(MouseButton::Right, self.right_mouse_down);
        if self.pending_right_press {
            input.set_mouse_pressed(MouseButton::Right, true);
        }
        if self.pending_right_release {
            input.set_mouse_released(MouseButton::Right, true);
        }
        if self.ui_scroll != 0.0 {
            input.set_scroll(0.0, self.ui_scroll);
        }

        // flux-ui text input: modifier state every frame, and route the
        // keystrokes/IME accumulated since the last frame into flux-ui while
        // the sidebar search field owns focus. flux-ui routes them to its
        // focused textfield (the only one in this app), which owns the
        // cursor/selection/preedit. The accumulators are cleared after the
        // frame (see the per-frame reset below).
        input.set_mods(flux_mods(self.modifiers));
        let sidebar_focused =
            self.sidebar_search.open && self.sidebar_expanded && self.sidebar_search.is_focused();
        if sidebar_focused {
            if !self.ui_text.is_empty() {
                input.set_text(&self.ui_text);
            }
            for &(k, pressed, repeat) in &self.ui_keys {
                input.push_key(k, pressed, repeat);
            }
            if let Some((ref text, caret)) = self.sidebar_preedit {
                input.set_preedit(text, caret, caret, caret);
            }
        }

        ui.set_scale(scale);
        ui.set_theme(chrome::chrome_theme(self.dark()));

        let mut view = self.view;
        // While the Settings page is open, edits target the in-progress draft
        // (staged for Save/Cancel/Reset), not the live settings. Outside the
        // Settings page the snapshot edits flow straight back into the live
        // value, preserving the original auto-save behaviour.
        let editing_draft = self.settings_draft.is_some();
        let mut settings = self.settings_draft.unwrap_or(self.settings);
        let working_notes = self.working_note_rows();
        let history_notes = self.history_note_rows();
        let trash_notes = self.trash_note_rows();
        let mut actions: Vec<chrome::Action> = Vec::new();
        // Snapshot the sidebar state used to BUILD the chrome this frame. The
        // editor offset below is derived from the same snapshot, so the editor
        // region always matches the chrome we actually render — even if a
        // ToggleSidebar action flips self.sidebar_expanded afterwards (which
        // otherwise reserves panel space the chrome hasn't drawn yet).
        let expanded = self.sidebar_expanded;
        {
            let working_current = Some(self.editor.note().id);
            let history_current = Some(self.editor.note().id);
            let data_dir = self.data_dir.as_str();
            let display_size = (logical_w, logical_h);
            let save_state = if self.store.is_none() {
                chrome::SaveState::InMemory
            } else if self.dirty {
                chrome::SaveState::Modified
            } else {
                chrome::SaveState::Saved
            };
            // A save failure is the most urgent notice; the store-open
            // warning shows only when there's no save error to report.
            let notice = self.save_error.as_deref().or(self.store_warning.as_deref());
            let (word_count, char_count) = count_words_and_chars(self.editor.body());
            let mut palette = std::mem::take(&mut self.palette);
            let mut sidebar_search = std::mem::take(&mut self.sidebar_search);
            let was_alias_editing = self.context_menu.is_editing();
            let mut context_menu = std::mem::take(&mut self.context_menu);
            let mut confirm_close = std::mem::take(&mut self.confirm_close);
            let mut find = std::mem::take(&mut self.find);
            let mut chrome_cursor_over_text = false;
            ui.frame(&input, |f| {
                let mut st = chrome::ChromeState {
                    view: &mut view,
                    expanded,
                    settings: &mut settings,
                    working_notes: &working_notes,
                    history_notes: &history_notes,
                    trash_notes: &trash_notes,
                    note_bodies: &self.note_bodies,
                    working_current,
                    history_current,
                    data_dir,
                    display_size,
                    save_state,
                    notice,
                    word_count,
                    char_count,
                    palette: &mut palette,
                    sidebar_search: &mut sidebar_search,
                    sidebar_search_buf: &mut self.sidebar_search_buf,
                    context_menu: &mut context_menu,
                    confirm_close: &mut confirm_close,
                    find: &mut find,
                    actions: &mut actions,
                    cursor_over_text_input: &mut chrome_cursor_over_text,
                };
                chrome::build(f, &mut st);
            });
            self.palette = palette;
            self.sidebar_search = sidebar_search;
            self.context_menu = context_menu;
            self.confirm_close = confirm_close;
            if self.context_menu.is_editing() && !was_alias_editing {
                self.ime_preedit = None;
                self.ime_manual_commit = None;
            }
            self.find = find;
            self.chrome_cursor_over_text = chrome_cursor_over_text;
        }
        // flux-ui eases hover/active fills over several frames. Since we paint
        // only on input (ControlFlow::Wait), a fade left mid-flight when the
        // cursor stops would freeze on screen (a "stuck" hover trail). While
        // flux-ui reports an animation in flight, schedule one more frame so it
        // settles to rest; the flag clears once every eased value is at target.
        let ui_anim_pending = ui.anim_pending();
        // Caret rect of flux-ui's focused text widget (the sidebar search
        // field), in UI-space logical pixels. Zero-sized when nothing flux-ui
        // owns is focused. Used below to position the platform IME candidate
        // window over the search field instead of the editor caret.
        let flux_caret = ui.caret_rect();
        let prev_view = self.view;
        self.view = view;
        // Entering the Settings page snapshots the live settings into a draft
        // so the page can be Saved / Cancelled / Reset as a unit. Leaving the
        // page without clicking Save (Esc, nav icon, or a Save/Cancel action
        // that already cleared the draft) discards any pending edits.
        if prev_view != View::Settings && self.view == View::Settings {
            self.settings_draft = Some(self.settings);
        } else if prev_view == View::Settings
            && self.view != View::Settings
            && self.settings_draft.is_some()
        {
            self.settings_draft = None;
        }
        self.update_cursor_icon();
        self.pending_press = false;
        self.pending_release = false;
        self.pending_right_press = false;
        self.pending_right_release = false;
        self.ui_scroll = 0.0;
        // flux-ui consumed these during the frame; reset for the next one.
        self.ui_text.clear();
        self.ui_keys.clear();
        // If the search field was closed this frame (any path: X button, tab
        // switch, collapse), reset its buffer and IME mirror so reopening
        // starts empty — matching the old host-owned close() semantics. The
        // buffer persists while the field stays open so flux-ui keeps its
        // caret across frames.
        if !self.sidebar_search.open {
            self.sidebar_search_buf.set("");
            self.sidebar_preedit = None;
            self.sidebar_composing = false;
        }

        // Persist a settings change (theme/font/sidebar default).
        if editing_draft {
            // Keep the draft in sync; Save (an Action) commits + persists.
            self.settings_draft = Some(settings);
        } else if settings != self.settings {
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
        if dirty || ui_anim_pending {
            if let Some(w) = self.window.as_ref() {
                w.request_redraw();
            }
        }

        // --- 2. Render ----------------------------------------------------
        let theme = if self.dark() {
            Theme::dark()
        } else {
            Theme::light()
        };
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
        };
        let render_view = self.view;
        // Match the chrome built/rendered this frame (see the `expanded`
        // snapshot above), not the post-action state.
        let sidebar_w = chrome::sidebar_width(expanded);
        let full_w = (logical_w - sidebar_w).max(1.0);
        let (page_w, x_off) = self.editor_column(full_w);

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
        // The block parse is memoized on the body so a redraw without body
        // changes (mouse moves, hover) doesn't re-parse the doc.
        if render_view == View::Editor {
            if self.parsed_for_body != self.editor.body() {
                self.parsed_for_body = self.editor.body().to_string();
                self.parsed_blocks = wisp_core::parse(&self.parsed_for_body);
            }
            for block in &self.parsed_blocks {
                if let wisp_core::Block::Image { src, .. } = block {
                    if !gfx.images.contains(src) {
                        if let Some(store) = self.store.as_ref() {
                            if let Ok(bytes) = store.read_media(src) {
                                let _ = gfx.images.load(&gfx.device, src, &bytes);
                            }
                        }
                    }
                }
            }
        }

        gfx.engine.frame_reset();
        // Apply the user-chosen body font family engine-wide. Code runs pin
        // their own family (mono) at the style level, so this only affects
        // body text. A field assignment under the hood; cheap to set per frame.
        gfx.engine.set_default_family(self.flux_family());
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
                let editor_text_focus = self.editor_text_focus_active();
                let preedit = if editor_text_focus {
                    self.ime_preedit.as_ref().map(|(t, c)| page::Preedit {
                        text: t.as_str(),
                        caret: *c,
                    })
                } else {
                    None
                };
                gfx.canvas.save();
                gfx.canvas.scale(scale, scale);
                gfx.canvas.translate(sidebar_w, 0.0);
                // Build find highlights from the live find state: every
                // match in a soft accent; the current match in a stronger
                // shade so the user sees where Enter will land.
                let highlights: Vec<page::Highlight> = if self.find.open {
                    self.find.highlights_for(theme)
                } else {
                    Vec::new()
                };
                // The text column is centred within the editor region when
                // the window is wider than the configured page width. Paint
                // the note in a nested transform so the scrollbar (drawn in
                // the outer, full-width transform below) stays at the
                // window's right edge.
                gfx.canvas.save();
                gfx.canvas.translate(x_off, 0.0);
                metrics = Some(page::paint_note(
                    &gfx.canvas,
                    &gfx.engine,
                    theme,
                    self.editor.body(),
                    editor_text_focus.then_some(self.editor.caret()),
                    editor_text_focus.then(|| self.editor.selection()).flatten(),
                    preedit,
                    &highlights,
                    &gfx.images,
                    page_w,
                    self.scroll_y,
                    &layout,
                    self.caret_visible,
                ));
                gfx.canvas.restore();
                // Scrollbar: drawn inside the editor's transform so its
                // coordinates are editor-local logical pixels. Cached on
                // self for the mouse handler to hit-test. Uses the cached
                // content_height (updated at the bottom of the metrics block)
                // so it stays in sync with what the wheel handler sees.
                self.scroll_thumb = paint_scrollbar(
                    &gfx.canvas,
                    theme,
                    full_w,
                    // Reserve STATUS_BAR_H at the bottom so the scrollbar
                    // ends at the status bar's top edge, not the window's.
                    (logical_h - chrome::STATUS_BAR_H).max(1.0),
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
            // Effective editor viewport: window minus the status bar.
            let editor_h = (logical_h - chrome::STATUS_BAR_H).max(1.0);
            let max_scroll = (m.content_height + page::MARGIN - editor_h).max(0.0);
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
                    } else if cy + m.caret_h > ns + editor_h - margin {
                        ns = cy + m.caret_h + margin - editor_h;
                    }
                }
            }
            // Tell the OS where the caret is so the IME candidate window
            // follows it. winit takes a logical position + size and converts
            // internally — sent every frame so the IME tracks the live caret,
            // not just on moves.
            //
            // Sidebar search field owns focus → position the candidate window
            // over flux-ui's textfield caret. The editor branch below is
            // skipped naturally in that case (editor_text_focus excludes the
            // sidebar, so paint_note reports no caret).
            if sidebar_focused && flux_caret.w > 0.0 {
                if let Some(w) = self.window.as_ref() {
                    let pos: winit::dpi::PhysicalPosition<f64> =
                        winit::dpi::LogicalPosition::<f64>::new(
                            flux_caret.x as f64,
                            flux_caret.y as f64,
                        )
                        .to_physical(scale as f64);
                    let size: winit::dpi::PhysicalSize<f64> = winit::dpi::LogicalSize::<f64>::new(
                        flux_caret.w as f64,
                        flux_caret.h.max(8.0) as f64,
                    )
                    .to_physical(scale as f64);
                    w.set_ime_cursor_area(pos, size);
                }
            }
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
            if self.context_menu.is_editing() {
                if let Some(w) = self.window.as_ref() {
                    let anchor = self.context_menu.anchor;
                    let preedit_caret = self
                        .context_menu
                        .preedit_caret
                        .map(|(lo, hi)| hi.max(lo))
                        .unwrap_or(self.context_menu.preedit.len());
                    let preedit_chars_before_caret = self
                        .context_menu
                        .preedit
                        .char_indices()
                        .take_while(|(idx, _)| *idx < preedit_caret)
                        .count();
                    let char_count =
                        self.context_menu.buf.chars().count() + preedit_chars_before_caret + 2;
                    let x = (anchor.x + 8.0 + char_count as f32 * 7.0)
                        .min(anchor.x + anchor.w.max(32.0) - 2.0);
                    let pos: winit::dpi::PhysicalPosition<f64> =
                        winit::dpi::LogicalPosition::<f64>::new(x as f64, anchor.y as f64)
                            .to_physical(scale as f64);
                    let size: winit::dpi::PhysicalSize<f64> =
                        winit::dpi::LogicalSize::<f64>::new(2.0, anchor.h.max(16.0) as f64)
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
            // The viewport excludes the status bar so scroll-bottom never
            // hides the last line behind it.
            self.content_height = m.content_height;
            self.viewport_height = (logical_h - chrome::STATUS_BAR_H).max(1.0);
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
        #[cfg(target_os = "linux")]
        let attrs = with_linux_desktop_id(attrs);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                log::error!("failed to create window: {e}");
                event_loop.exit();
                return;
            }
        };
        match self.init_gfx(&window) {
            Ok(gfx) => self.gfx = Some(gfx),
            Err(e) => {
                log::error!("GPU init failed: {e}");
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
            WindowEvent::ThemeChanged(_) => {
                // Only Auto mode cares: the resolved light/dark choice may
                // flip when the OS switches its colour scheme.
                if matches!(self.settings.theme, wisp_core::ThemeMode::Auto) {
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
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
                        let new_thumb_y = (mouse_y_in_editor - grab)
                            .clamp(SCROLLBAR_MARGIN, SCROLLBAR_MARGIN + span);
                        let new_scroll = ((new_thumb_y - SCROLLBAR_MARGIN) / span) * max_scroll;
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
                match button {
                    WinitButton::Left => match state {
                        ElementState::Pressed => {
                            self.mouse_down = true;
                            self.pending_press = true;
                            // Scrollbar gets first claim on clicks in the
                            // editor area: dragging the thumb or paging
                            // when the click lands on the empty track.
                            if self.confirm_close.is_open() {
                                // Modal's up: the press still goes to flux
                                // (so dialog buttons can fire) via
                                // `pending_press`, but skip host-side
                                // editor/scrollbar handling so nothing
                                // happens behind the dialog.
                            } else if self.cursor_on_scrollbar_track() {
                                if let Some((tx, ty, tw, th)) = self.scroll_thumb {
                                    let sidebar_w = chrome::sidebar_width(self.sidebar_expanded);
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
                                        let max_scroll = (self.content_height + page::MARGIN
                                            - self.viewport_height)
                                            .max(0.0);
                                        let proposed = (self.scroll_y - dy).clamp(0.0, max_scroll);
                                        if (proposed - self.scroll_y).abs() > 0.5 {
                                            self.scroll_y = proposed;
                                        }
                                    }
                                }
                            } else if self.cursor_over_editor() {
                                self.sidebar_search.blur();
                                // Finalize any active IME preedit before
                                // placing the caret — clicking away from the
                                // composition is an implicit commit.
                                if let Some((preedit_text, _)) = self.ime_preedit.take() {
                                    if !preedit_text.is_empty() {
                                        self.editor.insert(&preedit_text);
                                        self.note_edit();
                                        self.ime_manual_commit = Some(preedit_text);
                                    }
                                }
                                // Ctrl/Cmd-click on a [[wikilink]] jumps to the
                                // target note (resolved by alias or derived
                                // title). Plain click falls through to the
                                // normal caret-placement path so the user
                                // can still edit the link text.
                                let mut opened_link = false;
                                if self.modifiers.control_key() || self.modifiers.super_key() {
                                    if let Some(caret) = self.editor_click_caret() {
                                        if let Some(target) =
                                            wisp_core::wikilink_at(self.editor.body(), caret)
                                        {
                                            self.open_note_by_name(&target);
                                            opened_link = true;
                                        }
                                    }
                                }
                                if !opened_link {
                                    if let Some(caret) = self.editor_click_caret() {
                                        let now = Instant::now();
                                        self.reset_caret_blink();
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
                    },
                    WinitButton::Right => match state {
                        ElementState::Pressed => {
                            self.right_mouse_down = true;
                            self.pending_right_press = true;
                        }
                        ElementState::Released => {
                            self.right_mouse_down = false;
                            self.pending_right_release = true;
                        }
                    },
                    _ => {}
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::Ime(ime) => {
                if self.context_menu.is_editing() {
                    match ime {
                        Ime::Enabled | Ime::Disabled => {
                            self.context_menu.clear_preedit();
                            self.ime_manual_commit = None;
                        }
                        Ime::Preedit(text, caret) => {
                            self.ime_manual_commit = None;
                            if text.is_empty() {
                                self.context_menu.clear_preedit();
                            } else {
                                self.context_menu.set_preedit(text, caret);
                            }
                        }
                        Ime::Commit(s) => {
                            self.ime_manual_commit = None;
                            if !s.is_empty() {
                                self.context_menu.commit_preedit(&s);
                            } else {
                                self.context_menu.clear_preedit();
                            }
                        }
                    }
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                    return;
                }
                if self.sidebar_search.open
                    && self.sidebar_expanded
                    && self.sidebar_search.is_focused()
                    && self.view == View::Editor
                {
                    // flux-ui's textfield owns the preedit; we mirror it here
                    // so it can be re-fed every frame (the per-frame Input is
                    // reset between frames) and track composition state for
                    // the keystroke-swallow guard above. Commits arrive as
                    // plain text through the same accumulator as typed chars.
                    match ime {
                        Ime::Enabled | Ime::Disabled => {
                            self.sidebar_preedit = None;
                            self.sidebar_composing = false;
                        }
                        Ime::Preedit(text, caret) => {
                            if text.is_empty() {
                                self.sidebar_preedit = None;
                                self.sidebar_composing = false;
                            } else {
                                // winit's caret is a byte range (start, end);
                                // use the trailing edge as the caret offset,
                                // falling back to the end of the composition.
                                let c = caret
                                    .map(|(s, e)| (e.max(s)) as u32)
                                    .unwrap_or(text.len() as u32);
                                self.sidebar_preedit = Some((text, c));
                                self.sidebar_composing = true;
                            }
                        }
                        Ime::Commit(s) => {
                            self.sidebar_preedit = None;
                            self.sidebar_composing = false;
                            if !s.is_empty() {
                                self.ui_text.push_str(&s);
                            }
                        }
                    }
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                    return;
                }
                // Only the editor cares about IME; ignore when the palette is
                // open or we're on a non-editor view.
                if self.palette.open || self.view != View::Editor {
                    return;
                }
                match ime {
                    Ime::Enabled | Ime::Disabled => {
                        self.ime_preedit = None;
                        self.ime_manual_commit = None;
                    }
                    Ime::Preedit(text, caret) => {
                        // A new Preedit means the IME started (or continues)
                        // a composition — clear any pending manual-commit
                        // guard so we don't drop a legitimate future Commit.
                        self.ime_manual_commit = None;
                        if text.is_empty() {
                            self.ime_preedit = None;
                        } else {
                            self.ime_preedit = Some((text, caret));
                        }
                    }
                    Ime::Commit(s) => {
                        self.ime_preedit = None;
                        // If we manually committed the preedit text earlier
                        // (because the user pressed a key the IME didn't
                        // consume), skip the IME's own Commit for the same
                        // text to avoid double-insertion. If the text
                        // differs, the IME committed a real candidate —
                        // insert it.
                        if let Some(expected) = self.ime_manual_commit.take() {
                            if expected == s {
                                // Same text we already inserted — done.
                            } else if !s.is_empty() {
                                self.editor.insert(&s);
                                self.note_edit();
                            }
                        } else if !s.is_empty() {
                            self.editor.insert(&s);
                            self.note_edit();
                        }
                    }
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                #[allow(clippy::collapsible_match)]
                if event.state == ElementState::Pressed {
                    // The confirm-close dialog is modal: swallow every key so
                    // it can't reach the editor/sidebar beneath. Esc cancels.
                    if self.confirm_close.is_open() {
                        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                            self.confirm_close.close();
                        }
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                        return;
                    }
                    // Inline alias editing owns text input while active. Put
                    // it before the editor IME guard so composition keys don't
                    // move the main document caret or leak into the body.
                    if self.context_menu.is_editing() {
                        if self.context_menu.is_composing() {
                            let is_modifier_only = matches!(
                                event.logical_key,
                                Key::Named(
                                    NamedKey::Shift
                                        | NamedKey::Control
                                        | NamedKey::Alt
                                        | NamedKey::Super
                                )
                            );
                            if is_modifier_only {
                                // Nothing to do, but keep the event out of the
                                // editor while the alias field owns focus.
                            } else if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                                self.context_menu.clear_preedit();
                            }
                        } else {
                            self.handle_inline_alias_key(&event.logical_key, event.text.as_deref());
                        }
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                        return;
                    }
                    if self.sidebar_search.open
                        && self.sidebar_expanded
                        && self.sidebar_search.is_focused()
                        && self.sidebar_composing
                    {
                        let is_shortcut =
                            self.modifiers.control_key() || self.modifiers.super_key();
                        let is_modifier_only = matches!(
                            event.logical_key,
                            Key::Named(
                                NamedKey::Shift
                                    | NamedKey::Control
                                    | NamedKey::Alt
                                    | NamedKey::Super
                            )
                        );
                        if is_shortcut || is_modifier_only {
                            // Fall through to regular shortcut handling.
                        } else if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                            // Cancel the composition; the IME confirms with
                            // an empty Preedit, but clear our mirror now.
                            self.sidebar_preedit = None;
                            self.sidebar_composing = false;
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                            return;
                        } else {
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                            return;
                        }
                    }
                    // While the IME is composing (preedit active), swallow
                    // non-shortcut key events so they don't reach the
                    // editor. This is critical for arrow keys, Backspace,
                    // and other movement/editing keys: the user expects
                    // them to navigate *within* the preedit (the IME's
                    // internal caret), not to move the editor's body
                    // caret. The IME receives these keys through its own
                    // platform path (Wayland text-input-v3, XIM, etc.)
                    // and responds with updated Preedit events carrying
                    // the new caret position within the composition.
                    //
                    // Ctrl/Cmd shortcuts (Ctrl+S, Ctrl+F, …) and bare
                    // modifier presses are exempt — they don't interfere
                    // with the composition and the user expects them to
                    // work normally. Escape cancels the preedit.
                    if self.ime_preedit.is_some() {
                        let is_shortcut =
                            self.modifiers.control_key() || self.modifiers.super_key();
                        let is_modifier_only = matches!(
                            event.logical_key,
                            Key::Named(
                                NamedKey::Shift
                                    | NamedKey::Control
                                    | NamedKey::Alt
                                    | NamedKey::Super
                            )
                        );
                        if is_shortcut || is_modifier_only {
                            // Fall through to normal handling below.
                        } else if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                            // Cancel the composition. The IME will send
                            // Preedit("") to confirm.
                            self.ime_preedit = None;
                            self.ime_manual_commit = None;
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                            return;
                        } else {
                            // Swallow the key — the IME handles it. Don't
                            // move the editor caret, don't commit, don't
                            // insert. The preedit stays as-is until the
                            // IME sends an update.
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                            return;
                        }
                    }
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
                    // The in-note find bar captures most keystrokes while
                    // open: printable text and Backspace edit the focused
                    // field (query or replace), Enter/Shift+Enter jump
                    // between matches, Escape closes. Global shortcuts like
                    // Ctrl+S still need to work, so we only swallow non-Ctrl
                    // keys here and let Ctrl-prefixed keys fall through to
                    // the regular handler.
                    if self.find.open && !self.modifiers.control_key() {
                        self.handle_find_key(&event.logical_key, event.text.as_deref());
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                        return;
                    }
                    // The sidebar quick-filter is owned by flux-ui's
                    // textfield. Route non-Ctrl/Cmd keystrokes to it
                    // (accumulated here, fed to flux-ui next frame):
                    // printable text extends the query, Backspace/Delete and
                    // the arrows/Home/End edit and move the caret, Escape
                    // closes. Ctrl/Cmd shortcuts fall through so Ctrl+S etc.
                    // keep working. While composing, the guard above already
                    // swallowed movement keys for the IME.
                    if self.sidebar_search.open
                        && self.sidebar_expanded
                        && self.sidebar_search.is_focused()
                        && !self.modifiers.control_key()
                        && !self.modifiers.super_key()
                    {
                        match &event.logical_key {
                            Key::Named(NamedKey::Escape) => {
                                // Closing the field resets the buffer + IME
                                // mirror in the per-frame redraw reconciliation.
                                self.sidebar_search.close();
                            }
                            Key::Named(NamedKey::Backspace) => {
                                self.ui_keys.push((key::BACKSPACE, true, event.repeat));
                            }
                            Key::Named(NamedKey::Delete) => {
                                self.ui_keys.push((key::DELETE, true, event.repeat));
                            }
                            Key::Named(NamedKey::ArrowLeft) => {
                                self.ui_keys.push((key::LEFT, true, event.repeat));
                            }
                            Key::Named(NamedKey::ArrowRight) => {
                                self.ui_keys.push((key::RIGHT, true, event.repeat));
                            }
                            Key::Named(NamedKey::Home) => {
                                self.ui_keys.push((key::HOME, true, event.repeat));
                            }
                            Key::Named(NamedKey::End) => {
                                self.ui_keys.push((key::END, true, event.repeat));
                            }
                            _ => {
                                // Printable text arrives via `event.text`.
                                // Skip control-only payloads (bare Tab, …) so
                                // they don't insert stray characters; multi-
                                // char text from dead-key combos is kept.
                                if let Some(t) = event.text.as_deref() {
                                    if !t.is_empty() && !t.chars().all(|c| c.is_control()) {
                                        self.ui_text.push_str(t);
                                    }
                                }
                            }
                        }
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                        return;
                    }
                    // When the context menu is open, let Escape dismiss it
                    // and swallow all other keys so they don't leak into the
                    // editor underneath.
                    if self.context_menu.is_open() {
                        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                            self.context_menu.close();
                        }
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
                    } else if self.is_ctrl_shortcut(&event.logical_key, "f")
                        && self.view == View::Editor
                    {
                        // Ctrl+F opens the in-note find bar; if already open,
                        // focus the query field.
                        if self.find.open {
                            self.find_field = FindField::Query;
                        } else {
                            self.open_find();
                        }
                    } else if self.is_ctrl_shortcut(&event.logical_key, "h")
                        && self.view == View::Editor
                    {
                        // Ctrl+H toggles the replace row (and opens find if
                        // closed, since replace without find is meaningless).
                        if !self.find.open {
                            self.open_find();
                        }
                        self.find.show_replace = !self.find.show_replace;
                        if self.find.show_replace {
                            self.find_field = FindField::Replace;
                        }
                    } else if self.is_ctrl_shortcut(&event.logical_key, "g")
                        && self.view == View::Editor
                    {
                        // Ctrl+G / Ctrl+Shift+G: next/prev find match (works
                        // whether or not the bar is open, using the last
                        // query).
                        if !self.find.open {
                            self.open_find();
                        }
                        self.find_next(self.modifiers.shift_key());
                    } else if self.is_ctrl_shortcut(&event.logical_key, "a")
                        && self.view == View::Editor
                        && !self.find.open
                    {
                        // Disable Ctrl+A select-all while the find bar is
                        // open so the user can select-all inside the query
                        // field instead. (Our find input is hand-rolled; the
                        // pragmatic compromise is to just route Ctrl+A to
                        // the editor only when find is closed.)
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
                            self.note_edit();
                        }
                    } else if self.is_ctrl_shortcut(&event.logical_key, "z")
                        && self.view == View::Editor
                        && !self.modifiers.shift_key()
                    {
                        if self.editor.undo() {
                            self.note_edit();
                        }
                    } else if matches!(event.logical_key, Key::Named(NamedKey::Escape))
                        && self.view == View::Settings
                    {
                        self.view = View::Editor;
                    } else if self.view == View::Editor {
                        self.reset_caret_blink();
                        let changed = self.handle_key(&event.logical_key, event.text.as_deref());
                        if changed {
                            self.note_edit();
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
                    log::warn!(
                        "ignored dropped file {} (not a png/jpg image)",
                        path.display()
                    );
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // While the editor has pending autosave work, schedule a wake-up at
        // the debounce deadline so the draft actually gets written. Without
        // this, `ControlFlow::Wait` would sleep until the next input event
        // and a user who steps away mid-edit could lose up to that long.
        let now = Instant::now();
        let autosave_deadline = self.last_edit_at.and_then(|last| {
            if self.autosave_done_since_last_edit {
                None
            } else {
                let deadline = last + AUTOSAVE_DELAY;
                // Add a tiny grace so we don't tight-loop on the boundary.
                Some(deadline + Duration::from_millis(50))
            }
        });
        let caret_deadline = if self.editor_text_focus_active() && self.ime_preedit.is_none() {
            if now >= self.caret_blink_next {
                self.caret_visible = !self.caret_visible;
                while self.caret_blink_next <= now {
                    self.caret_blink_next += CARET_BLINK_PERIOD;
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            Some(self.caret_blink_next)
        } else {
            None
        };
        let deadline = [autosave_deadline, caret_deadline]
            .into_iter()
            .flatten()
            .min();
        if let Some(deadline) = deadline {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// Open the window and run until the user closes it.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new()?;
    // `Wait` (the default) sleeps until input arrives; we upgrade to
    // `WaitUntil` while the editor has pending autosave work so the
    // debounce timer can fire even without user interaction. See
    // [`App::about_to_wait`] for the per-frame deadline computation.
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::from_store();
    // Refuse to start if the store couldn't be opened safely (e.g. another
    // wisp instance already holds it). Better to exit with a clear message
    // than to edit in memory and silently drop everything on close.
    if let Some(msg) = &app.fatal_error {
        log::error!("{msg}");
        eprintln!("{msg}");
        std::process::exit(1);
    }
    event_loop.run_app(&mut app)?;
    Ok(())
}

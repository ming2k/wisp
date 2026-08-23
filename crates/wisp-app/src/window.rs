//! Windowed app via iris.
//!
//! iris owns the window, GPU device, event loop, IME protocol, system
//! theme watching, and the AT-SPI a11y bridge. Each frame iris runs two
//! closures:
//!
//! 1. **build** — inside an open `loom_begin/end` pair. wisp consumes the
//!    per-frame [`iris::Input`] snapshot (Editor routing, scroll, shortcuts)
//!    and then builds the chrome through [`chrome::build`].
//! 2. **paint** — inside an open `flux_canvas_begin/end` pair, *before*
//!    `loom_render`. wisp draws the page with [`page::paint_note`] so it
//!    lands under the chrome.
//!
//! This is the L3-owns-the-window shape the flux/lens/iris stack is
//! designed for. The previous winit/ash implementation (3100+ lines) is
//! preserved in git history; complex features (IME preedit display,
//! scrollbar drag, find/replace bar, palette, context menu, settings page
//! interactions) are being ported back incrementally — none of them block
//! the window opening or the document editing loop.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use iris::{key, mods, Frame, Input, MouseButton, Rect, TextBuf};
use wisp_core::{Aliases, Groups, Note, NoteId, Settings, StartupMode, Store};
use wisp_render::{flux, flux_text, ImageCache, TextEngine, Theme};

use crate::chrome::{self, Action, NoteRow, PanelTab, SaveState, View};
use crate::page;

/// How long after the last edit the autosave timer waits before writing
/// crash-recovery drafts.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(2_500);
const CARET_BLINK_PERIOD: Duration = Duration::from_millis(500);

/// Scrollbar visuals (editor-local logical pixels).
const SCROLLBAR_W: f32 = 10.0;
const SCROLLBAR_THUMB_MIN_H: f32 = 28.0;
const SCROLLBAR_MARGIN: f32 = 3.0;
const SELECTION_TOOLBAR_W: f32 = 236.0;
const SELECTION_TOOLBAR_H: f32 = 38.0;
const SELECTION_TOOLBAR_GAP: f32 = 8.0;

/// Everything the per-frame closures share. Held in `Rc<RefCell<App>>`
/// because iris takes two separate closures (build + paint) that both
/// need this state.
pub struct App {
    store: Option<Store>,
    /// The note currently open in the editor: identity (id, timestamps) and
    /// the Markdown body as last loaded / saved. The editor's live truth
    /// lives in `editor.doc()`; `note.body` is updated only on save.
    note: Note,
    editor: wisp_doc::edit::Editor,
    /// The note body as a typed object graph IR (ADR-0009), mirrored from
    /// `editor.doc()` after edits so the paint closure can borrow it
    /// without also borrowing the editor.
    doc: wisp_doc::Doc,
    /// The note body has unsaved edits.
    dirty: bool,
    /// Set when the store could not be opened (running in memory only).
    store_warning: Option<String>,
    /// Set when the most recent save failed; surfaced in the status bar.
    save_error: Option<String>,
    /// In-memory dirty bodies for notes that aren't currently in the editor,
    /// keyed by note id. Preserves unsaved edits across note switches without
    /// auto-saving: switching back to a stashed id restores the in-flight body.
    /// A note is shown with `*` in the sidebar when it is stashed here, or
    /// when it is the current editor note and `dirty` is true.
    stash: std::collections::HashMap<NoteId, String>,
    /// True while the editor holds a fresh blank buffer that has not yet been
    /// saved (and therefore has no row in `notes/`). The first edit triggers
    /// an eager save so the new note appears in the sidebar immediately.
    editor_note_unsaved: bool,
    settings: Settings,
    view: View,
    sidebar_expanded: bool,
    /// Active notes (id, title), most-recent-first. Refreshed from
    /// [`Store::list`] whenever the set or ordering changes.
    notes: Vec<(NoteId, String)>,
    /// Trashed notes (id, title).
    trash_notes: Vec<(NoteId, String)>,
    /// True while the editor is previewing a trashed note read-only. While
    /// set, keyboard / mouse / IME input that would mutate the editor is
    /// suppressed; opening an active note, restoring, or permanently
    /// deleting clears it.
    viewing_trash: bool,
    /// Config + data root, for display in the settings page.
    data_dir: String,
    /// Vertical scroll offset of the editor region, logical pixels.
    scroll_y: f32,
    /// Total content height from the last paint; clamps scroll.
    content_height: f32,
    /// Logical viewport height from the last paint.
    viewport_height: f32,
    /// Caret byte offset at the last paint — only re-anchor scroll on caret moves.
    last_caret: usize,
    /// Caret pixel position (x, y, line-height) at the last paint, in
    /// absolute (unscrolled) coordinates. Used by the visual-line
    /// Up/Down arrow navigation so it can target the previous/next
    /// wrapped visual line without repainting first. `None` until the
    /// first paint completes.
    last_caret_rect: Option<(f32, f32, f32)>,
    /// "Goal x" for consecutive visual-line Up/Down presses. Arrow Up/Down
    /// normally preserve the caret's horizontal pixel position across
    /// multiple presses; any other movement clears it so the next Up/Down
    /// starts fresh from the new caret x.
    goal_x: Option<f32>,
    /// Sidebar quick-filter state.
    sidebar_search: chrome::SidebarSearch,
    sidebar_search_buf: TextBuf,
    /// Which sidebar panel tab is active (Notes / Search / Favorites).
    /// Mirrored into ChromeState per frame; the strip-icon handlers and
    /// the panel dispatch both read/write through this.
    panel_tab: PanelTab,
    /// User-defined note groups (favorites), persisted through the store.
    /// Refreshed from `Store::load_groups` whenever a group action mutates
    /// the set.
    groups: Groups,
    /// Persistent edit buffer for the favorites-panel "new group" textfield.
    group_edit_buf: TextBuf,
    /// True when the favorites-panel "new group" textfield holds focus.
    /// Set by chrome during `build`; read by `consume_input` to decide
    /// whether to route keystrokes to the editor (it skips them while the
    /// group field is focused, matching the sidebar-search field).
    group_edit_focused: bool,
    /// Note-switcher palette (Ctrl+P).
    palette: chrome::PaletteState,
    /// In-note find/replace bar (Ctrl+F / Ctrl+H).
    find: chrome::FindState,
    /// Which find-bar field receives keystrokes this frame.
    find_field: chrome::FindField,
    /// Right-click context menu (alias / trash) for sidebar rows.
    context_menu: chrome::ContextMenuState,
    /// In-progress Settings edits, staged while the Settings page is open.
    settings_draft: Option<Settings>,
    /// Note bodies cached for sidebar full-text search.
    note_bodies: std::collections::HashMap<NoteId, String>,
    aliases: Aliases,
    /// Caret blink state.
    caret_visible: bool,
    caret_blink_next: Instant,
    /// True after a block-handle press/drag hides the caret. The old caret
    /// should stay hidden until the user explicitly clicks the editor body
    /// to place it again.
    caret_suspended: bool,
    /// When the editor body last changed; drives the autosave debounce.
    last_edit_at: Option<Instant>,
    autosave_done_since_last_edit: bool,
    /// wisp's own theme follows the user preference (iris already tracks
    /// the system colour scheme; if the user pinned a mode in settings,
    /// that overrides).
    dark: bool,
    /// Window size reported by the last build closure, logical pixels.
    display_size: (f32, f32),
    /// Device-pixel ratio from the last frame. iris reports logical units;
    /// the canvas/content scale is what makes text crisp on HiDPI. TODO:
    /// plumb from iris's surface info once exposed.
    #[allow(dead_code)]
    scale: f32,
    /// Long-lived text shaping context. Owns the per-frame arena and the
    /// glyph atlas; created once and reset each frame.
    engine: Option<TextEngine>,
    /// Image decode/upload cache, shared across frames.
    images: ImageCache,
    /// Mouse cursor position at the last build (UI-space logical pixels),
    /// saved so the editor click-to-caret hit-test can use it.
    cursor: (f32, f32),
    /// Drag-selection in progress: cursor motion extends the selection.
    drag_selecting: bool,
    /// Cached scrollbar thumb rect (editor-local logical px), refreshed each
    /// paint. Used for hit-testing in the mouse handler.
    scroll_thumb: Option<(f32, f32, f32, f32)>,
    /// Active scrollbar drag: `(grab_offset_y)` — the y delta between the
    /// mouse and the thumb's top edge at drag start.
    scroll_drag: Option<f32>,
    /// Active block-handle drag. Starts only from the quiet gutter, so body
    /// drags continue to mean text selection.
    block_drag: Option<BlockDrag>,
    /// Last mouse press (time + position + click count) for double/triple
    /// click detection.
    last_click: Option<(Instant, (f32, f32), u32)>,
    /// Active IME pre-edit, mirrored from the per-frame input snapshot so
    /// the paint closure (which runs after consume_input) can pass it to
    /// `page::paint_note`. Cleared each frame before the snapshot is read.
    ime_preedit: Option<(String, Option<(usize, usize)>)>,
    /// Timestamp of the previous frame; used to compute dt for animations.
    /// TODO: wire into caret blink / animation timing once iris exposes dt.
    #[allow(dead_code)]
    last_frame: Instant,
    /// Lazily-opened system clipboard. Re-opening per keystroke was slow
    /// on Wayland (each call forks wl-copy/wl-paste), so we keep the handle.
    clipboard: Option<arboard::Clipboard>,
    /// Pending chrome actions accumulated during the last build.
    /// (Currently actions are applied inline after the build; this vec is
    /// kept for the future "defer to end of frame" model.)
    #[allow(dead_code)]
    pending_actions: Vec<Action>,
    /// Set by consume_input when a right-click lands in the panel area but
    /// NOT on a sidebar row. After chrome::build (which would have opened
    /// a row's context menu if the click hit one), checked: if no row
    /// captured the click, treat it as an empty-space right-click → new
    /// note.
    pending_panel_right_click: bool,
    /// The cursor position at the moment of the panel right-click. Frozen
    /// so the menu stays anchored there instead of following the mouse.
    panel_menu_pos: (f32, f32),
    /// `true` on the first build frame so chrome can seed collapsing
    /// section defaults; chrome sets it `false` after seeding.
    first_frame: bool,
}

#[derive(Debug, Clone, Copy)]
struct BlockDrag {
    obj: wisp_doc::ObjId,
    origin: (f32, f32),
    active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionToolbarAction {
    Bold,
    Italic,
    Strikethrough,
    Code,
}

#[derive(Debug, Clone, Copy)]
struct SelectionToolbarButton {
    rect: Rect,
    action: SelectionToolbarAction,
    label: &'static str,
}

fn encode_clipboard_image_png(
    image: &arboard::ImageData<'_>,
) -> Result<Vec<u8>, image::ImageError> {
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png);
    image::ImageEncoder::write_image(
        encoder,
        image.bytes.as_ref(),
        image.width as u32,
        image.height as u32,
        image::ColorType::Rgba8.into(),
    )?;
    Ok(png)
}

impl App {
    /// Initialise from the default store: load settings, aliases, notes
    /// list, and pick the startup note (session-current with crash-recovery
    /// draft applied, most-recent saved, or blank).
    fn from_store() -> Self {
        let opened = Store::open_default();
        let settings = opened
            .as_ref()
            .ok()
            .map(|s| s.load_settings())
            .unwrap_or_default();

        let (store, note, editor, dirty, stash, editor_note_unsaved, store_warning) = match opened {
            Ok(mut store) => match store.acquire_lock() {
                Ok(()) => {
                    let aliases = store.load_aliases();
                    // Restore the last-active note from the session file.
                    let session_current = store.load_session();

                    // Pick the note to activate. Prefer session_current,
                    // then the startup-mode fallback (most-recent saved),
                    // then a blank buffer.
                    let (note, editor, dirty, unsaved) = if let Some(id) = session_current {
                        if let Ok(mut note) = store.load(id) {
                            let mut dirty = false;
                            if let Some(draft) = store.load_draft(id) {
                                if draft != note.body {
                                    note.body = draft;
                                    dirty = true;
                                }
                            }
                            let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                            (note, editor, dirty, false)
                        } else {
                            // Session id is stale (trashed / deleted); fall
                            // back to a fresh blank buffer.
                            let note = Note::new();
                            let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                            (note, editor, false, true)
                        }
                    } else if matches!(settings.startup, StartupMode::LastNote) {
                        let list = store.list(&aliases).unwrap_or_default();
                        if let Some(meta) = list.first() {
                            let mut note = store.load(meta.id).unwrap_or_else(|_| Note::new());
                            let mut dirty = false;
                            if let Some(draft) = store.load_draft(meta.id) {
                                if draft != note.body {
                                    note.body = draft;
                                    dirty = true;
                                }
                            }
                            let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                            (note, editor, dirty, false)
                        } else {
                            let note = Note::new();
                            let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                            (note, editor, false, true)
                        }
                    } else {
                        let note = Note::new();
                        let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                        (note, editor, false, true)
                    };
                    (
                        Some(store),
                        note,
                        editor,
                        dirty,
                        std::collections::HashMap::new(),
                        unsaved,
                        None,
                    )
                }
                Err(e) => {
                    // The advisory lock failed (another wisp owns the data
                    // root). Drop the store handle so no note, alias, group,
                    // draft, or session write can race the owning instance.
                    let msg = format!("could not lock note store ({e}); editing in memory only");
                    log::warn!("{msg}");
                    let note = Note::new();
                    let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                    (
                        None,
                        note,
                        editor,
                        false,
                        std::collections::HashMap::new(),
                        true,
                        Some(msg),
                    )
                }
            },
            Err(e) => {
                let msg = format!("could not open note store ({e}); editing in memory only");
                log::warn!("{msg}");
                let note = Note::new();
                let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&note.body));
                (
                    None,
                    note,
                    editor,
                    false,
                    std::collections::HashMap::new(),
                    true,
                    Some(msg),
                )
            }
        };

        let aliases = store.as_ref().map(|s| s.load_aliases()).unwrap_or_default();
        let groups = store.as_ref().map(|s| s.load_groups()).unwrap_or_default();
        let data_dir = store
            .as_ref()
            .map(|s| s.data_root().display().to_string())
            .unwrap_or_else(|| "(in-memory; no store)".to_string());

        let notes = store
            .as_ref()
            .map(|s| {
                s.list(&aliases)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| (m.id, m.title))
                    .collect()
            })
            .unwrap_or_default();
        let trash_notes = store
            .as_ref()
            .map(|s| {
                s.list_trash(&aliases)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| (m.id, m.title))
                    .collect()
            })
            .unwrap_or_default();

        let mut note_bodies = std::collections::HashMap::new();
        note_bodies.insert(note.id, editor.body().as_str().to_string());

        let dark = settings.is_dark(None);

        let doc = wisp_md::parse_md(&note.body);

        App {
            store,
            note,
            doc,
            editor,
            dirty,
            store_warning,
            save_error: None,
            stash,
            editor_note_unsaved,
            settings,
            view: View::Editor,
            sidebar_expanded: settings.sidebar_expanded,
            notes,
            trash_notes,
            viewing_trash: false,
            data_dir,
            scroll_y: 0.0,
            content_height: 0.0,
            viewport_height: 0.0,
            last_caret: 0,
            last_caret_rect: None,
            goal_x: None,
            sidebar_search: chrome::SidebarSearch::new(),
            sidebar_search_buf: TextBuf::new(256, ""),
            panel_tab: PanelTab::default(),
            groups,
            group_edit_buf: TextBuf::new(128, ""),
            group_edit_focused: false,
            palette: chrome::PaletteState::new(),
            find: chrome::FindState::new(),
            find_field: chrome::FindField::Query,
            context_menu: chrome::ContextMenuState::new(),
            settings_draft: None,
            note_bodies,
            aliases,
            caret_visible: true,
            caret_blink_next: Instant::now() + CARET_BLINK_PERIOD,
            caret_suspended: false,
            last_edit_at: None,
            autosave_done_since_last_edit: false,
            dark,
            display_size: (960.0, 640.0),
            scale: 1.0,
            engine: None,
            images: ImageCache::new(),
            cursor: (0.0, 0.0),
            drag_selecting: false,
            scroll_thumb: None,
            scroll_drag: None,
            block_drag: None,
            last_click: None,
            ime_preedit: None,
            last_frame: Instant::now(),
            clipboard: None,
            pending_actions: Vec::new(),
            pending_panel_right_click: false,
            panel_menu_pos: (0.0, 0.0),
            first_frame: true,
        }
    }

    fn theme(&self) -> Theme {
        if self.dark {
            Theme::dark()
        } else {
            Theme::light()
        }
    }

    fn editor_markdown(&self) -> String {
        wisp_md::serialize_md(self.editor.doc())
    }

    /// Replace the note open in the editor. Stores `note` (for identity and
    /// save metadata) and resets the editor over a clone of its body. The
    /// editor's undo history is wiped — a fresh `Editor::new` starts empty.
    /// Use this wherever the old code did `self.editor = Editor::new(note)`.
    fn set_editor_note(&mut self, note: Note) {
        let body = note.body.clone();
        self.note = note;
        self.doc = wisp_md::parse_md(&body);
        self.editor = wisp_doc::edit::Editor::new(self.doc.clone());
    }

    fn flux_family(&self) -> wisp_render::Family {
        match self.settings.font_family {
            wisp_core::FontFamily::Sans => flux_text::Family::FLUX_TEXT_FAMILY_DEFAULT,
            wisp_core::FontFamily::Serif => flux_text::Family::FLUX_TEXT_FAMILY_SERIF,
            wisp_core::FontFamily::Mono => flux_text::Family::FLUX_TEXT_FAMILY_MONO,
        }
    }

    /// Build the sidebar row list for the chrome: every active note (most-
    /// recently-modified first), with `dirty` set on rows whose in-flight
    /// edits differ from disk — either the current editor note when
    /// `self.dirty` is true, or any note with a stashed body in `stash`.
    /// Titles come from the store listing so they reflect the latest save
    /// and any alias edits.
    fn note_rows(&self) -> Vec<NoteRow> {
        self.notes
            .iter()
            .map(|(id, title)| NoteRow {
                id: *id,
                title: title.clone(),
                alias: self.aliases.get(*id).map(|s| s.to_string()),
                dirty: self.is_note_dirty(*id),
            })
            .collect()
    }

    /// Whether `id` has unsaved in-flight edits (current editor dirty, or a
    /// stashed body from a previous edit session on this note).
    fn is_note_dirty(&self, id: NoteId) -> bool {
        (self.note.id == id && self.dirty) || self.stash.contains_key(&id)
    }

    fn save_current(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        // When the store is locked by another wisp instance, startup drops
        // the store handle. Keep this guard for any future partial-open path.
        if self.store_warning.is_some() {
            log::warn!("note not saved: store is locked by another instance");
            return;
        }
        let id = self.note.id;
        let mut note_snapshot = self.note.clone();
        note_snapshot.body = self.editor_markdown();
        self.doc = self.editor.doc().clone();
        match store.save(&mut note_snapshot) {
            Ok(()) => {
                self.dirty = false;
                self.editor_note_unsaved = false;
                self.save_error = None;
                self.stash.remove(&id);
                let _ = store.discard_draft(id);
                self.last_edit_at = None;
                self.refresh_notes();
            }
            Err(e) => self.save_error = Some(format!("save failed: {e}")),
        }
    }

    fn clear_autosave_error(&mut self) {
        if self
            .save_error
            .as_deref()
            .is_some_and(|msg| msg.starts_with("autosave failed:"))
        {
            self.save_error = None;
        }
    }

    fn save_draft_body(&mut self, id: NoteId, body: &str) -> bool {
        let Some(store) = self.store.as_ref() else {
            return false;
        };
        match store.save_draft(id, body) {
            Ok(()) => {
                self.clear_autosave_error();
                true
            }
            Err(e) => {
                let msg = format!("autosave failed: {e}");
                log::warn!("{msg}");
                self.save_error = Some(msg);
                false
            }
        }
    }

    fn save_current_draft(&mut self) -> bool {
        if !self.dirty || self.viewing_trash {
            return true;
        }
        let id = self.note.id;
        let body = self.editor_markdown();
        self.save_draft_body(id, &body)
    }

    fn save_all_dirty_drafts(&mut self) {
        let _ = self.save_current_draft();
        let stashed: Vec<(NoteId, String)> = self
            .stash
            .iter()
            .map(|(id, body)| (*id, body.clone()))
            .collect();
        for (id, body) in stashed {
            let _ = self.save_draft_body(id, &body);
        }
    }

    fn stash_current_dirty_note(&mut self) {
        if !self.dirty || self.viewing_trash {
            return;
        }
        let id = self.note.id;
        let body = self.editor_markdown();
        self.stash.insert(id, body.clone());
        let _ = self.save_draft_body(id, &body);
    }

    /// Mark the body as just-edited; reset the autosave debounce. If the
    /// editor holds a brand-new blank buffer that has never been saved, the
    /// first edit eagerly persists it so the note appears in the sidebar
    /// list immediately ("every created note is visible").
    fn note_edit(&mut self) {
        self.dirty = true;
        let id = self.note.id;
        let plain_body = self.editor.body();
        self.doc = self.editor.doc().clone();

        if self.editor_note_unsaved {
            // First edit of a brand-new note: persist immediately so it
            // shows up in `store.list()` and survives a crash. Subsequent
            // edits follow the normal dirty flow (draft after 2.5s idle,
            // explicit save on Ctrl+S).
            if let Some(store) = self.store.as_ref() {
                let mut note_snapshot = self.note.clone();
                note_snapshot.body = self.editor_markdown();
                match store.save(&mut note_snapshot) {
                    Ok(()) => {
                        self.editor_note_unsaved = false;
                        self.refresh_notes();
                        self.save_session();
                    }
                    Err(e) => {
                        self.save_error = Some(format!("save failed: {e}"));
                    }
                }
            } else {
                // No store: the note lives in memory only; can't persist.
                self.editor_note_unsaved = false;
            }
        }

        self.last_edit_at = Some(Instant::now());
        self.autosave_done_since_last_edit = false;
        self.note_bodies.insert(id, plain_body);
        // Reset caret blink so the bar stays visible while typing.
        self.caret_visible = true;
        self.caret_blink_next = Instant::now() + CARET_BLINK_PERIOD;
    }

    fn tick_autosave(&mut self) {
        if let Some(t) = self.last_edit_at {
            if !self.autosave_done_since_last_edit && t.elapsed() > AUTOSAVE_DELAY {
                if self.save_current_draft() {
                    self.autosave_done_since_last_edit = true;
                } else {
                    self.last_edit_at = Some(Instant::now());
                }
            }
        }
    }

    /// Open a different note by id (sidebar click / palette). Stashes the
    /// current note's in-flight body so switching back restores the unsaved
    /// edits; restores the target's stashed body if one exists.
    fn open_note(&mut self, id: NoteId) {
        if id == self.note.id && !self.viewing_trash {
            return;
        }
        // Stash the current note's body if it has unsaved edits, and write
        // the same body to the crash-recovery draft table before switching.
        let cur_id = self.note.id;
        if self.dirty {
            self.stash_current_dirty_note();
        } else {
            self.stash.remove(&cur_id);
        }

        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Ok(mut note) = store.load(id) else { return };

        // Restore in-flight edits from the stash first, then fall back to
        // the on-disk draft (crash-recovery shadow).
        let dirty = if let Some(body) = self.stash.remove(&id) {
            note.body = body;
            true
        } else if let Some(draft) = store.load_draft(id) {
            if draft != note.body {
                note.body = draft;
                true
            } else {
                false
            }
        } else {
            false
        };

        self.set_editor_note(note);
        self.dirty = dirty;
        self.editor_note_unsaved = false;
        self.viewing_trash = false;
        self.scroll_y = 0.0;
        self.note_bodies
            .insert(self.note.id, self.editor.body().to_string());
        self.save_session();
    }

    /// Apply a chrome-emitted action that needs host state.
    /// Ported from the pre-migration window.rs; the only change is that
    /// sidebar_search / palette / find / context_menu live on `App` itself
    /// rather than being temporarily swapped.
    fn apply_action(&mut self, action: Action) {
        match action {
            Action::ToggleSidebar => {
                self.sidebar_expanded = !self.sidebar_expanded;
                if !self.sidebar_expanded {
                    self.sidebar_search.close();
                    // "Collapse always lands on Notes" invariant: the next
                    // expand starts on the Notes tab unless the user clicks
                    // another strip icon.
                    self.panel_tab = PanelTab::Notes;
                }
                // Persist the new state so it survives restart.
                self.settings.sidebar_expanded = self.sidebar_expanded;
                self.persist_settings();
            }
            Action::OpenNote(id) => {
                // If the id matches a trashed note, open it read-only from
                // the trash directory. Otherwise open it as a normal
                // editable note.
                if self.trash_notes.iter().any(|(tid, _)| *tid == id) {
                    self.open_trash_note(id);
                } else {
                    self.open_note(id);
                }
                self.close_palette();
            }
            Action::TrashNote(id) => self.trash_note(id),
            Action::RestoreNote(id) => self.restore_note(id),
            Action::DeletePermanently(id) => self.delete_permanently(id),
            Action::FindNext => self.find_next(false),
            Action::FindPrevious => self.find_next(true),
            Action::ReplaceOne => self.replace_one(),
            Action::ReplaceAll => self.replace_all(),
            Action::SettingsSave => {
                if let Some(draft) = self.settings_draft.take() {
                    self.settings = draft;
                    self.persist_settings();
                }
                self.view = View::Editor;
            }
            Action::SettingsCancel => {
                self.settings_draft = None;
                self.view = View::Editor;
            }
            Action::SettingsReset => {
                if let Some(draft) = self.settings_draft.as_mut() {
                    *draft = Settings::default();
                }
            }
            Action::NewNote => {
                self.start_new_note();
            }
            Action::CreateGroup(name) => self.create_group(&name),
            Action::RenameGroup(old, new) => self.rename_group(&old, &new),
            Action::DeleteGroup(name) => self.delete_group(&name),
            Action::AddToGroup(id, name) => self.add_to_group(id, &name),
            Action::RemoveFromGroup(id, name) => self.remove_from_group(id, &name),
        }
    }

    fn persist_settings(&self) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.save_settings(&self.settings) {
                log::warn!("could not save settings: {e}");
            }
        }
    }

    /// Toggle the WYSIWYG (preview) ↔ Markdown source-mode view (bound to
    /// `Ctrl+/`). Persists the choice so it survives restarts.
    fn toggle_source_mode(&mut self) {
        self.settings.source_mode = !self.settings.source_mode;
        self.persist_settings();
    }

    /// Given the full editor region width, return the (possibly narrowed)
    /// text-column width and the left offset for it.
    fn editor_column(&self, full_w: f32) -> (f32, f32) {
        let page_w = full_w.min(self.settings.page_width.max(1.0));
        let x_off = ((full_w - page_w) / 2.0).max(0.0);
        (page_w, x_off)
    }

    /// Refresh the sidebar's notes + trash lists from the store. Call after
    /// any state change that affects the set or ordering (save, trash,
    /// alias).
    fn refresh_notes(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        self.notes = store
            .list(&self.aliases)
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.id, m.title))
            .collect();
        self.trash_notes = store
            .list_trash(&self.aliases)
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.id, m.title))
            .collect();
    }

    /// Activate `note` in the editor. Used by the trash flow to switch to
    /// the next remaining note.
    fn activate_editor(&mut self, note: Note) {
        let id = note.id;
        self.set_editor_note(note);
        self.dirty = false;
        self.editor_note_unsaved = false;
        self.viewing_trash = false;
        self.scroll_y = 0.0;
        self.note_bodies.insert(id, self.editor.body().to_string());
        self.save_session();
    }

    /// Create and activate a fresh blank note. The blank buffer is not
    /// persisted until the user types something (see `note_edit`), so it
    /// does not appear in the sidebar list as an empty row.
    fn start_new_note(&mut self) {
        self.stash_current_dirty_note();
        self.new_note();
    }

    fn new_note(&mut self) {
        self.set_editor_note(Note::new());
        self.dirty = false;
        self.editor_note_unsaved = true;
        self.viewing_trash = false;
        self.scroll_y = 0.0;
    }

    // ---- Favorites (user-defined groups) -------------------------------
    //
    // Groups are pure presentation over the note store: joining or leaving
    // a group never moves a note on disk. Each helper persists the mutated
    // `Groups` map through the store, then reloads it so the sidebar's next
    // frame reflects the truth on disk.

    fn create_group(&mut self, name: &str) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        match store.create_group(name, &mut self.groups) {
            Ok(true) => self.groups = store.load_groups(),
            Ok(false) => log::info!("group {name:?} already exists; ignored"),
            Err(e) => log::warn!("could not create group {name:?}: {e}"),
        }
    }

    fn rename_group(&mut self, old: &str, new: &str) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let new = new.trim();
        if new.is_empty() {
            return;
        }
        match store.rename_group(old, new, &mut self.groups) {
            Ok(true) => self.groups = store.load_groups(),
            Ok(false) => log::info!("rename {old:?} -> {new:?} was a no-op"),
            Err(e) => log::warn!("could not rename group {old:?}: {e}"),
        }
    }

    fn delete_group(&mut self, name: &str) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.delete_group(name, &mut self.groups) {
            Ok(true) => self.groups = store.load_groups(),
            Ok(false) => log::info!("delete of absent group {name:?} ignored"),
            Err(e) => log::warn!("could not delete group {name:?}: {e}"),
        }
    }

    fn add_to_group(&mut self, id: NoteId, name: &str) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.add_to_group(name, id, &mut self.groups) {
            Ok(_) => self.groups = store.load_groups(),
            Err(e) => log::warn!("could not add {id} to group {name:?}: {e}"),
        }
    }

    fn remove_from_group(&mut self, id: NoteId, name: &str) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.remove_from_group(name, id, &mut self.groups) {
            Ok(_) => self.groups = store.load_groups(),
            Err(e) => log::warn!("could not remove {id} from group {name:?}: {e}"),
        }
    }

    /// Build the favorites-panel group list: one entry per group, each
    /// carrying the `NoteRow`s of its members (filtered to active notes,
    /// most-recently-modified first). Trashed or missing notes are dropped
    /// so the panel never offers a row whose click would land in a
    /// read-only trash preview by accident.
    fn group_rows(&self) -> Vec<chrome::GroupRow> {
        // Build a lookup of active note titles so we can resolve group
        // members to display rows without an extra Store::list round-trip.
        let active: std::collections::HashMap<NoteId, &str> = self
            .notes
            .iter()
            .map(|(id, title)| (*id, title.as_str()))
            .collect();
        self.groups
            .iter()
            .map(|(name, ids)| {
                let notes: Vec<NoteRow> = ids
                    .iter()
                    .filter_map(|&id| {
                        active.get(&id).map(|title| NoteRow {
                            id,
                            title: title.to_string(),
                            alias: self.aliases.get(id).map(|s| s.to_string()),
                            dirty: self.is_note_dirty(id),
                        })
                    })
                    .collect();
                chrome::GroupRow {
                    name: name.to_string(),
                    notes,
                }
            })
            .collect()
    }

    /// Persist the current active-note id to the session file so the next
    /// launch restores the user's last context.
    fn save_session(&self) {
        if let Some(store) = self.store.as_ref() {
            let current = Some(self.note.id);
            if let Err(e) = store.save_session(current) {
                log::warn!("could not save session: {e}");
            }
        }
    }

    fn trash_note(&mut self, id: NoteId) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        // Save any in-flight edits before trashing so nothing is lost.
        if self.note.id == id {
            if self.dirty {
                let mut note_snapshot = self.note.clone();
                note_snapshot.body = self.editor_markdown();
                if let Err(e) = store.save(&mut note_snapshot) {
                    log::error!("could not save note {id} before trashing: {e}");
                    return;
                }
            }
        } else if let Some(body) = self.stash.get(&id).cloned() {
            let mut note = Note::new();
            note.id = id;
            note.body = body;
            if let Err(e) = store.save(&mut note) {
                log::error!("could not save note {id} before trashing: {e}");
                return;
            }
        }
        if let Err(e) = store.trash(id) {
            log::error!("could not trash note {id}: {e}");
            return;
        }
        self.stash.remove(&id);
        self.note_bodies.remove(&id);
        if let Err(e) = store.discard_draft(id) {
            log::warn!("could not discard draft for trashed {id}: {e}");
        }
        if self.note.id == id {
            // Activate the most-recent remaining note, or show a blank
            // buffer. The blank buffer becomes a real note on first edit,
            // so we never leave the user without a writable surface.
            if let Some((next_id, _)) = self.notes.iter().find(|(nid, _)| *nid != id).cloned() {
                if let Ok(note) = store.load(next_id) {
                    self.activate_editor(note);
                } else {
                    self.new_note();
                }
            } else {
                self.new_note();
            }
        }
        self.save_session();
        self.refresh_notes();
        if self.palette.open {
            self.refresh_palette();
        }
    }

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
    }

    /// Open a trashed note in the editor as a read-only preview. While
    /// `viewing_trash` is true, the editor mutates nothing on disk and
    /// ignores keyboard / IME / mouse-press input (see `consume_input`).
    /// The preview never registers as the session's current note, so the
    /// next launch won't try to load a trashed id as if it were active.
    fn open_trash_note(&mut self, id: NoteId) {
        // If we're already previewing this same trashed note, do nothing.
        if self.viewing_trash && self.note.id == id {
            return;
        }
        // Stash the current active note's body if it has unsaved edits so
        // the user can return to it without losing in-flight work; also write
        // it as a crash-recovery draft before previewing trash.
        let cur_id = self.note.id;
        if self.dirty {
            self.stash_current_dirty_note();
        } else {
            self.stash.remove(&cur_id);
        }
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Ok(note) = store.load_trash(id) else {
            return;
        };
        self.set_editor_note(note);
        self.dirty = false;
        self.editor_note_unsaved = false;
        self.viewing_trash = true;
        self.scroll_y = 0.0;
        self.note_bodies
            .insert(self.note.id, self.editor.body().to_string());
        // Do NOT save_session — we don't want the next launch to restore a
        // trashed id as if it were an active note.
    }

    /// Restore a trashed note back into the active notes directory. If the
    /// editor is currently previewing the restored note, switch back to an
    /// editable view of it.
    fn restore_note(&mut self, id: NoteId) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if let Err(e) = store.restore(id) {
            log::error!("could not restore note {id}: {e}");
            return;
        }
        self.refresh_notes();
        if self.palette.open {
            self.refresh_palette();
        }
        // If the user was previewing the restored note, reopen it as a
        // normal editable note (clears viewing_trash via open_note).
        if self.viewing_trash && self.note.id == id {
            // Drop the preview body from note_bodies so the reload from
            // disk is authoritative; then open_note picks up the live copy.
            self.open_note(id);
        }
    }

    /// Permanently delete a note from the trash. If the editor is currently
    /// previewing that note, switch to another active note (or a blank
    /// buffer) so we never leave the user staring at a deleted note.
    fn delete_permanently(&mut self, id: NoteId) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if let Err(e) = store.delete_permanently(id) {
            log::error!("could not permanently delete note {id}: {e}");
            return;
        }
        let aliases = store.load_aliases();
        let groups = store.load_groups();
        let next_note = if self.viewing_trash && self.note.id == id {
            self.notes
                .first()
                .and_then(|(next_id, _)| store.load(*next_id).ok())
        } else {
            None
        };
        if self.viewing_trash && self.note.id == id {
            // The note we were previewing is gone; switch to the most
            // recent remaining active note, or start a fresh blank one.
            if let Some(note) = next_note {
                self.activate_editor(note);
            } else {
                self.new_note();
            }
        }
        self.stash.remove(&id);
        self.note_bodies.remove(&id);
        self.aliases = aliases;
        self.groups = groups;
        self.refresh_notes();
        if self.palette.open {
            self.refresh_palette();
        }
    }

    // ---- clipboard (Ctrl+C / X / V) ---------------------------------

    /// Run `f` against the lazily-opened system clipboard. Re-opening per
    /// keystroke is slow on Wayland, so we keep the handle on `App`.
    fn with_clipboard<R>(&mut self, f: impl FnOnce(&mut arboard::Clipboard) -> R) -> Option<R> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut().map(f)
    }

    fn copy_selection(&mut self) {
        if let Some(doc) = self.editor.selected_blocks_doc() {
            let text = wisp_md::serialize_md(&doc);
            if !text.is_empty() {
                let _ = self.with_clipboard(|c| {
                    if let Err(e) = c.set_text(text) {
                        log::warn!("could not copy to clipboard: {e}");
                    }
                });
            }
            return;
        }

        let Some((lo, hi)) = self.editor.selection_bytes() else {
            return;
        };
        let body = self.editor.body();
        let lo = lo.min(body.len());
        let hi = hi.min(body.len());
        if lo >= hi {
            return;
        }
        let text = body[lo..hi].to_string();
        let _ = self.with_clipboard(|c| {
            if let Err(e) = c.set_text(text) {
                log::warn!("could not copy to clipboard: {e}");
            }
        });
    }

    fn cut_selection(&mut self) {
        let had_selection = self.editor.selection().is_some();
        self.copy_selection();
        if had_selection && self.editor.backspace() {
            self.note_edit();
        }
    }

    fn paste_clipboard(&mut self) {
        let pasted_image: Option<arboard::ImageData<'static>> =
            self.with_clipboard(|c| c.get_image().ok()).flatten();
        if let Some(image) = pasted_image {
            self.paste_clipboard_image(image);
            return;
        }

        let pasted_text: Option<String> = self
            .with_clipboard(|c| c.get_text().ok().filter(|t| !t.is_empty()))
            .flatten();
        if let Some(text) = pasted_text {
            let doc = wisp_md::parse_md(&text);
            if Self::should_paste_as_blocks(&text, &doc) {
                if self.editor.insert_doc_blocks(doc) {
                    self.note_edit();
                }
                return;
            }
            if self.editor.insert(&text) {
                self.note_edit();
            }
        }
    }

    fn paste_clipboard_image(&mut self, image: arboard::ImageData<'static>) {
        let Some(store) = self.store.as_ref() else {
            self.save_error = Some("paste image failed: store unavailable".into());
            return;
        };

        let png = match encode_clipboard_image_png(&image) {
            Ok(png) => png,
            Err(e) => {
                self.save_error = Some(format!("paste image failed: {e}"));
                return;
            }
        };
        let src = match store.add_media(&png, "png") {
            Ok(src) => src,
            Err(e) => {
                self.save_error = Some(format!("paste image failed: {e}"));
                return;
            }
        };

        let mut fragment = wisp_doc::Doc::new();
        fragment.push_child(
            fragment.root(),
            wisp_doc::Obj::image("pasted image".into(), src),
        );
        if self.editor.insert_doc_blocks(fragment) {
            self.note_edit();
        }
    }

    fn should_paste_as_blocks(text: &str, doc: &wisp_doc::Doc) -> bool {
        let children = doc.children(doc.root());
        if children.is_empty() {
            return false;
        }
        if children.len() > 1 || text.contains("\n\n") {
            return true;
        }
        doc.get(children[0]).kind != wisp_doc::ObjKind::Paragraph
    }

    // ---- note-switcher palette (Ctrl+P) -----------------------------

    fn open_palette(&mut self) {
        self.palette.open = true;
        self.palette.query.clear();
        self.palette.selected = 0;
        self.refresh_palette();
    }

    fn close_palette(&mut self) {
        self.palette.open = false;
    }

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
                        dirty: self.is_note_dirty(m.id),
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

    // ---- in-note find/replace (Ctrl+F / Ctrl+H) ---------------------

    fn open_find(&mut self) {
        if self.find.open {
            return;
        }
        self.find.open();
        if let Some((lo, hi)) = self.editor.selection_bytes() {
            let body = self.editor.body();
            let lo = lo.min(body.len());
            let hi = hi.min(body.len());
            if hi > lo {
                let selected = body[lo..hi].to_string();
                if !selected.contains('\n') && selected.len() <= 64 {
                    self.find.query = selected;
                }
            }
        }
        self.find_field = chrome::FindField::Query;
        self.find.recompute(self.editor.body().as_str());
        self.snap_find_to_caret();
    }

    fn close_find(&mut self) {
        self.find.close();
    }

    fn find_next(&mut self, reverse: bool) {
        let m = if reverse {
            self.find.previous()
        } else {
            self.find.next()
        };
        if let Some((lo, hi)) = m {
            self.editor.select_range_bytes(lo, hi);
        }
    }

    fn snap_find_to_caret(&mut self) {
        let caret = self.editor.caret_bytes();
        let idx = self
            .find
            .matches
            .iter()
            .position(|(lo, _)| *lo >= caret)
            .or_else(|| (!self.find.matches.is_empty()).then_some(0));
        self.find.current = idx.map(|i| i as i32).unwrap_or(-1);
    }

    fn replace_one(&mut self) {
        if !self.find.open || self.find.matches.is_empty() {
            return;
        }
        let idx = self.find.current as usize;
        let Some(&(lo, hi)) = self.find.matches.get(idx) else {
            return;
        };
        self.editor.select_range_bytes(lo, hi);
        let replacement = self.find.replace.clone();
        if self.editor.backspace() {
            self.editor.insert(&replacement);
            self.note_edit();
        }
        self.find.recompute(self.editor.body().as_str());
        self.snap_find_to_caret();
    }

    fn replace_all(&mut self) {
        if !self.find.open || self.find.matches.is_empty() {
            return;
        }
        let replacement = self.find.replace.clone();
        let matches: Vec<(usize, usize)> = self.find.matches.clone();
        for (lo, hi) in matches.into_iter().rev() {
            self.editor.select_range_bytes(lo, hi);
            if self.editor.backspace() {
                self.editor.insert(&replacement);
            }
        }
        self.note_edit();
        self.find.recompute(self.editor.body().as_str());
        self.snap_find_to_caret();
    }

    /// Consume a per-frame [`Input`] snapshot: route keyboard / scroll /
    /// mouse to the Editor and chrome state. This is the single point
    /// where wisp reads iris's input.
    fn consume_input(&mut self, input: &Input) {
        let raw = input.as_raw();
        let m = raw.mods;
        let ctrl = (m & mods::CTRL) != 0;
        let shift = (m & mods::SHIFT) != 0;
        self.display_size = (raw.display_size.x, raw.display_size.y);
        self.cursor = (raw.cursor.x, raw.cursor.y);

        // Reset the per-frame IME preedit mirror before reading the snapshot.
        self.ime_preedit = None;

        // Tick caret blink.
        let now = Instant::now();
        if now >= self.caret_blink_next {
            self.caret_visible = !self.caret_visible;
            self.caret_blink_next = now + CARET_BLINK_PERIOD;
        }

        // Drive the autosave debounce once per frame.
        self.tick_autosave();

        // Decode the per-frame text + IME preedit the platform assembled.
        let text_bytes: [u8; 32] = {
            let mut buf = [0u8; 32];
            for (i, &b) in raw.text_utf8.iter().enumerate().take(32) {
                buf[i] = b as u8;
            }
            buf
        };
        let nul = text_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(text_bytes.len());
        let committed_text: Option<&str> = if nul > 0 {
            std::str::from_utf8(&text_bytes[..nul])
                .ok()
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let preedit_text: Option<String> = {
            let preedit_bytes: [u8; 64] = {
                let mut buf = [0u8; 64];
                for (i, &b) in raw.preedit_utf8.iter().enumerate().take(64) {
                    buf[i] = b as u8;
                }
                buf
            };
            let nul = preedit_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(preedit_bytes.len());
            if nul > 0 {
                std::str::from_utf8(&preedit_bytes[..nul])
                    .ok()
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        };

        // ---- Scroll wheel ---------------------------------------------
        // Scroll applies whenever the cursor is over the editor region,
        // regardless of which text input owns keyboard focus.
        let sidebar_w = chrome::sidebar_width(self.sidebar_expanded);
        let over_editor =
            self.view == View::Editor && !self.palette.open && raw.cursor.x >= sidebar_w;
        if over_editor && raw.scroll_y.abs() > 0.0 {
            let max = (self.content_height + page::MARGIN - self.viewport_height).max(0.0);
            self.scroll_y = (self.scroll_y + raw.scroll_y * 32.0).clamp(0.0, max);
        }

        // ---- Right-click in panel empty space → new note ---------------
        // Note rows report right-clicks on the release edge, so the panel
        // background must use the same edge. That gives chrome::build one
        // pass to let a row claim the click before the empty-space menu opens.
        if raw.mouse_released[MouseButton::Right as usize]
            && self.sidebar_expanded
            && raw.cursor.x < sidebar_w
        {
            self.pending_panel_right_click = true;
            self.panel_menu_pos = (raw.cursor.x, raw.cursor.y);
        }

        // ---- Mouse: editor click-to-caret, drag-select, scrollbar ----
        // While previewing a trashed note, allow scrollbar drag + scroll
        // but suppress click-to-caret (the caret isn't an editing affordance
        // in a read-only view, and drag-select would set up misleading
        // selections). Scroll wheel above is gated only by `over_editor`,
        // so it keeps working. Scrollbar drag is driven by `scroll_drag`,
        // which `handle_scrollbar_drag` advances regardless of read-only.
        if over_editor {
            self.handle_scrollbar_drag(input);
            self.handle_editor_mouse(input, shift, now);
        } else {
            // Cursor left the editor (or read-only preview): cancel any
            // in-flight editor drags.
            self.drag_selecting = false;
            self.block_drag = None;
        }

        // ---- Keyboard dispatch by focus -------------------------------
        // Order matters: palette > find > context-menu(alias edit) >
        // sidebar search (lens textfield owns it) > editor.
        if self.palette.open {
            for i in 0..raw.key_count as usize {
                let ke = &raw.keys[i];
                if !ke.pressed || ke.repeat {
                    continue;
                }
                self.handle_palette_key(ke.key, committed_text);
            }
        } else if self.find.open {
            for i in 0..raw.key_count as usize {
                let ke = &raw.keys[i];
                if !ke.pressed || ke.repeat {
                    continue;
                }
                self.handle_find_key(ke.key, committed_text, shift, ctrl);
            }
        } else if self.context_menu.is_editing() {
            for i in 0..raw.key_count as usize {
                let ke = &raw.keys[i];
                if !ke.pressed || ke.repeat {
                    continue;
                }
                self.handle_inline_alias_key(ke.key, committed_text);
            }
        } else if self.sidebar_search.open
            && self.sidebar_expanded
            && self.sidebar_search.is_focused()
        {
            // lens's textfield consumes the keystrokes via the same input
            // snapshot; nothing for the host to do beyond what lens did.
            // Just mirror the live buffer into the search state.
            self.sidebar_search.query = self.sidebar_search_buf.as_str().to_string();
        } else if self.group_edit_focused {
            // The favorites-panel "new group" textfield owns keystrokes
            // (lens handles them via the input snapshot). The host commits
            // the name when the user clicks +.
        } else if self.view == View::Editor && !self.viewing_trash {
            self.handle_editor_keys(input, ctrl, shift);
            // Capture the per-frame preedit for the paint closure to draw.
            if let Some(t) = preedit_text.clone() {
                let caret_lo = raw.preedit_cursor as usize;
                let caret_hi = raw.preedit_sel_hi.max(raw.preedit_sel_lo) as usize;
                let caret = caret_lo.max(caret_hi).min(t.len());
                self.ime_preedit = Some((t, Some((caret, caret))));
            }
            // Committed text goes to the editor.
            if let Some(s) = committed_text {
                if self.editor.insert(s) {
                    self.note_edit();
                }
            }
        } else {
            // Settings view, or read-only trash preview: no editor keyboard;
            // chrome handles settings, and trashed notes are not editable.
        }

        // Caret moved? Reset its blink so the bar stays visible.
        let caret = self.editor.caret_bytes();
        if caret != self.last_caret {
            self.last_caret = caret;
            self.caret_visible = true;
            self.caret_blink_next = now + CARET_BLINK_PERIOD;
            // TODO: re-anchor scroll against the new caret's pixel y
            // (needs the latest page metrics; deferred).
        }
    }

    /// Mouse handling for the editor region: click-to-caret, drag-select,
    /// double/triple-click word/line select, scrollbar drag.
    fn handle_editor_mouse(&mut self, input: &Input, shift: bool, now: Instant) {
        let raw = input.as_raw();
        let sidebar_w = chrome::sidebar_width(self.sidebar_expanded);
        let full_w = (self.display_size.0 - sidebar_w).max(1.0);
        let (page_w, x_off) = self.editor_column(full_w);

        // Scrollbar hit-test (the cached thumb rect is in editor-local
        // logical px, with x relative to the editor region's left edge).
        let in_editor_x = raw.cursor.x - sidebar_w;
        let on_thumb = self
            .scroll_thumb
            .map(|(tx, _ty, tw, _th)| in_editor_x >= tx && in_editor_x <= tx + tw)
            .unwrap_or(false);

        // Press edge: begin drag or place caret.
        if raw.mouse_pressed[MouseButton::Left as usize] {
            if on_thumb {
                if let Some((_tx, ty, _tw, th)) = self.scroll_thumb {
                    let grab = (raw.cursor.y - ty).max(0.0);
                    self.scroll_drag = Some(grab - th * 0.5);
                }
            } else {
                let local_x = raw.cursor.x - sidebar_w - x_off;
                let local_y = raw.cursor.y;
                if let Some(hit) = self.selection_toolbar_hit(local_x, local_y, page_w) {
                    if let Some(action) = hit {
                        self.apply_selection_toolbar_action(action);
                    }
                    self.drag_selecting = false;
                    self.block_drag = None;
                    self.caret_visible = true;
                    self.caret_blink_next = now + CARET_BLINK_PERIOD;
                    return;
                }
                // Click in the page content. Compute the click count FIRST
                // — independently of whether the hit-test below succeeds —
                // so a click that lands before the text engine is ready
                // (frame 1, or any frame the hit-test returns None) still
                // counts toward double/triple-click detection on the next
                // click. The 5px / 500ms threshold matches typical
                // desktop double-click sensitivity.
                let count = self
                    .last_click
                    .map(|(t, (cx, cy), n)| {
                        let near =
                            (cx - raw.cursor.x).abs() < 5.0 && (cy - raw.cursor.y).abs() < 5.0;
                        let fresh = now.duration_since(t) < Duration::from_millis(500);
                        if near && fresh {
                            (n % 3) + 1
                        } else {
                            1
                        }
                    })
                    .unwrap_or(1);
                self.last_click = Some((now, (raw.cursor.x, raw.cursor.y), count));

                if let Some(task) = self.editor_task_checkbox_hit(local_x, local_y, page_w) {
                    if self.editor.toggle_task_checked(task) {
                        self.drag_selecting = false;
                        self.block_drag = None;
                        self.caret_visible = true;
                        self.caret_blink_next = now + CARET_BLINK_PERIOD;
                        self.note_edit();
                    }
                } else if let Some(block) = self.editor_block_gutter_hit(local_x, local_y, page_w) {
                    if shift {
                        let anchor = self.editor.anchor().map(|pos| pos.obj).unwrap_or_else(|| {
                            self.editor
                                .selection()
                                .map(|range| range.from.obj)
                                .unwrap_or(self.editor.caret().obj)
                        });
                        if self.editor.select_blocks_between(anchor, block) {
                            self.drag_selecting = false;
                            self.block_drag = None;
                            self.caret_visible = true;
                            self.caret_blink_next = now + CARET_BLINK_PERIOD;
                        }
                    } else {
                        self.editor.clear_selection();
                        self.drag_selecting = false;
                        self.block_drag = Some(BlockDrag {
                            obj: block,
                            origin: (raw.cursor.x, raw.cursor.y),
                            active: false,
                        });
                        self.caret_suspended = true;
                        self.caret_visible = false;
                        self.caret_blink_next = now + CARET_BLINK_PERIOD;
                    }
                } else if let Some(pos) = self.editor_hit_test(local_x, local_y, page_w) {
                    if !self.editor.doc().get(pos.obj).kind.is_text_bearing() {
                        if shift {
                            let anchor =
                                self.editor.anchor().map(|pos| pos.obj).unwrap_or_else(|| {
                                    self.editor
                                        .selection()
                                        .map(|range| range.from.obj)
                                        .unwrap_or(self.editor.caret().obj)
                                });
                            self.editor.select_blocks_between(anchor, pos.obj);
                        } else {
                            self.editor.select_blocks_between(pos.obj, pos.obj);
                        }
                        self.drag_selecting = false;
                        self.block_drag = None;
                    } else {
                        self.caret_suspended = false;
                        match count {
                            2 => {
                                // Double-click selects the whole word. Do NOT
                                // enter drag-select mode: any tiny mouse motion
                                // between the second click and the release
                                // (sub-pixel hand jitter is unavoidable) would
                                // otherwise extend-from-anchor and shrink the
                                // selection back to just one side of the word.
                                self.editor.select_word_at(pos);
                                self.drag_selecting = false;
                            }
                            3 => {
                                // Triple-click selects the whole line, same
                                // rationale: don't let jitter shrink it.
                                self.editor.select_line_at(pos);
                                self.drag_selecting = false;
                            }
                            _ => {
                                // Single click: position the caret and enter
                                // drag-select mode so subsequent motion extends
                                // the selection from here.
                                self.drag_selecting = true;
                                if shift {
                                    self.editor.set_caret_extending(pos);
                                } else {
                                    self.editor.set_caret(pos);
                                }
                            }
                        }
                    }
                    self.caret_visible = true;
                    self.caret_blink_next = now + CARET_BLINK_PERIOD;
                }
                // If hit-test returned None (engine not ready, click in
                // empty area), the click count is still recorded above so
                // the next click in the same spot can build on it.
            }
        }
        if let Some(drag) = &mut self.block_drag {
            let dx = raw.cursor.x - drag.origin.0;
            let dy = raw.cursor.y - drag.origin.1;
            if raw.mouse_down[MouseButton::Left as usize] && dx * dx + dy * dy >= 9.0 {
                drag.active = true;
            }
        }

        if raw.mouse_released[MouseButton::Left as usize] {
            let local_y = raw.cursor.y;
            self.finish_block_drag(local_y, page_w);
            self.drag_selecting = false;
            self.scroll_drag = None;
        }

        // Drag in progress: extend selection or scroll.
        if self.drag_selecting {
            let local_x = raw.cursor.x - sidebar_w - x_off;
            let local_y = raw.cursor.y;
            if let Some(byte) = self.editor_hit_test(local_x, local_y, page_w) {
                self.editor.set_caret_extending(byte);
            }
        }
    }

    fn finish_block_drag(&mut self, local_y: f32, page_w: f32) {
        let Some(drag) = self.block_drag.take() else {
            return;
        };
        if !drag.active {
            return;
        }
        let Some(drop) = self.editor_drop_indicator(local_y, page_w) else {
            return;
        };
        if self
            .editor
            .move_block_to_drop_target(drag.obj, drop.target, drop.after)
        {
            self.note_edit();
        }
    }

    /// Advance the scrollbar drag (mouse held down on the thumb). Runs even
    /// while previewing a trashed note so a read-only view still scrolls.
    fn handle_scrollbar_drag(&mut self, input: &Input) {
        let raw = input.as_raw();
        if raw.mouse_released[MouseButton::Left as usize] {
            self.scroll_drag = None;
        }
        if let Some(grab_y) = self.scroll_drag {
            let track_h = (self.viewport_height - 6.0).max(1.0);
            let max_scroll = (self.content_height + page::MARGIN - self.viewport_height).max(0.0);
            if max_scroll > 0.5 {
                let thumb_h = self
                    .scroll_thumb
                    .map(|(_, _, _, h)| h.max(28.0))
                    .unwrap_or(28.0);
                let travel = (track_h - thumb_h).max(1.0);
                let frac = ((raw.cursor.y - grab_y) / travel).clamp(0.0, 1.0);
                self.scroll_y = frac * max_scroll;
            }
        }
    }

    /// Hit-test `(local_x, local_y)` (editor-local logical px) against the
    /// current page layout; returns the source byte offset of the glyph
    /// boundary nearest that point.
    fn editor_hit_test(
        &self,
        local_x: f32,
        local_y: f32,
        page_w: f32,
    ) -> Option<wisp_doc::edit::ObjPos> {
        let engine = self.engine.as_ref()?;
        let theme = self.theme();
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
            source_mode: self.settings.source_mode,
        };
        Some(page::hit_test_note(
            engine,
            theme,
            self.editor.doc(),
            Some(self.editor.caret()),
            &self.images,
            local_x,
            local_y,
            page_w,
            self.scroll_y,
            &layout,
        ))
    }

    /// Hit-test the quiet left gutter for block-level selection. This stays
    /// separate from text hit-testing so regular page clicks keep acting like
    /// a continuous editor.
    fn editor_block_gutter_hit(
        &self,
        local_x: f32,
        local_y: f32,
        page_w: f32,
    ) -> Option<wisp_doc::ObjId> {
        let engine = self.engine.as_ref()?;
        let theme = self.theme();
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
            source_mode: self.settings.source_mode,
        };
        page::hit_test_block_gutter(
            engine,
            theme,
            self.editor.doc(),
            &self.images,
            local_x,
            local_y,
            page_w,
            self.scroll_y,
            &layout,
        )
    }

    fn editor_task_checkbox_hit(
        &self,
        local_x: f32,
        local_y: f32,
        page_w: f32,
    ) -> Option<wisp_doc::ObjId> {
        let engine = self.engine.as_ref()?;
        let theme = self.theme();
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
            source_mode: self.settings.source_mode,
        };
        page::hit_test_task_checkbox(
            engine,
            theme,
            self.editor.doc(),
            &self.images,
            local_x,
            local_y,
            page_w,
            self.scroll_y,
            &layout,
        )
    }

    fn editor_drop_indicator(&self, local_y: f32, page_w: f32) -> Option<page::DropIndicator> {
        let engine = self.engine.as_ref()?;
        let theme = self.theme();
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
            source_mode: self.settings.source_mode,
        };
        page::drop_indicator_at_y(
            engine,
            theme,
            self.editor.doc(),
            &self.images,
            local_y + self.scroll_y,
            page_w,
            &layout,
        )
    }

    fn selection_toolbar_rect(&self, page_w: f32) -> Option<Rect> {
        if self.palette.open || self.find.open || self.drag_selecting || self.viewing_trash {
            return None;
        }
        let selection = self.editor.selection()?;
        let engine = self.engine.as_ref()?;
        let theme = self.theme();
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
            source_mode: self.settings.source_mode,
        };
        let rect = page::selection_rect_note(
            engine,
            theme,
            self.editor.doc(),
            Some(selection),
            &self.images,
            page_w,
            self.scroll_y,
            &layout,
        )?;
        let panel_w = SELECTION_TOOLBAR_W.min((page_w - 16.0).max(188.0));
        let panel_h = SELECTION_TOOLBAR_H;
        let x =
            (rect.x + rect.w * 0.5 - panel_w * 0.5).clamp(8.0, (page_w - panel_w - 8.0).max(8.0));
        let above_y = rect.y - panel_h - SELECTION_TOOLBAR_GAP;
        let below_y = rect.y + rect.h + SELECTION_TOOLBAR_GAP;
        let viewport_h = (self.display_size.1 - chrome::STATUS_BAR_H).max(panel_h + 16.0);
        let y = if above_y >= 8.0 { above_y } else { below_y }
            .clamp(8.0, (viewport_h - panel_h - 8.0).max(8.0));
        Some(Rect {
            x,
            y,
            w: panel_w,
            h: panel_h,
        })
    }

    fn selection_toolbar_buttons(&self, panel: Rect) -> [SelectionToolbarButton; 4] {
        let button = 30.0;
        let gap = 6.0;
        let mut x = panel.x + 82.0;
        let y = panel.y + 4.0;
        let mut next = |action, label| {
            let rect = Rect {
                x,
                y,
                w: button,
                h: button,
            };
            x += button + gap;
            SelectionToolbarButton {
                rect,
                action,
                label,
            }
        };
        [
            next(SelectionToolbarAction::Bold, "B"),
            next(SelectionToolbarAction::Italic, "I"),
            next(SelectionToolbarAction::Strikethrough, "S"),
            next(SelectionToolbarAction::Code, "</>"),
        ]
    }

    fn selection_toolbar_hit(
        &self,
        local_x: f32,
        local_y: f32,
        page_w: f32,
    ) -> Option<Option<SelectionToolbarAction>> {
        let panel = self.selection_toolbar_rect(page_w)?;
        if !point_in_rect(local_x, local_y, panel) {
            return None;
        }
        for button in self.selection_toolbar_buttons(panel) {
            if point_in_rect(local_x, local_y, button.rect) {
                return Some(Some(button.action));
            }
        }
        Some(None)
    }

    fn apply_selection_toolbar_action(&mut self, action: SelectionToolbarAction) {
        let Some(range) = self.editor.selection() else {
            return;
        };
        let mark = match action {
            SelectionToolbarAction::Bold => wisp_doc::Mark::Bold,
            SelectionToolbarAction::Italic => wisp_doc::Mark::Italic,
            SelectionToolbarAction::Strikethrough => wisp_doc::Mark::Strikethrough,
            SelectionToolbarAction::Code => wisp_doc::Mark::Code,
        };
        if self.editor.toggle_mark(range, mark) {
            self.note_edit();
        }
    }

    /// Move the caret one **visual** line up (`direction == -1`) or down
    /// (`direction == +1`), preserving its horizontal pixel position
    /// across consecutive presses via `self.goal_x`. Visual lines are
    /// what the user sees — wrapped display lines in the caret's
    /// paragraph, source-line rows elsewhere. The editor's own
    /// [`Editor::move_up`] / [`Editor::move_down`] navigate by source
    /// line, which jumps over wrapped lines and lands mid-paragraph;
    /// this method replaces them for the Arrow handler.
    ///
    /// Implementation: take the caret's pixel rect cached at the last
    /// paint, compute the target y one line-height away, and hit-test.
    /// `shift` extends the selection instead of clearing it.
    fn move_visual_line(&mut self, direction: i32, shift: bool) {
        let (cx, cy_abs, stride) = match self.last_caret_rect {
            Some(r) => r,
            None => {
                // First frame or caret offscreen: fall back to source-line
                // nav. Once a paint fires, subsequent presses take the
                // visual path.
                if shift {
                    if direction < 0 {
                        self.editor.move_up_extending();
                    } else {
                        self.editor.move_down_extending();
                    }
                } else if direction < 0 {
                    self.editor.move_up();
                } else {
                    self.editor.move_down();
                }
                return;
            }
        };

        let goal_x = self.goal_x.unwrap_or(cx);
        // `last_caret_rect` stores absolute (unscrolled) coordinates;
        // editor_hit_test takes screen-local y. Convert by subtracting the
        // current scroll offset. `cy_abs` is the caret row's *top*; step into
        // the adjacent row. Going down needs a full current-row stride to
        // clear the row (the caret sits at its top); going up only needs to
        // cross the top edge, so a hair above it lands in the previous row
        // regardless of that row's height.
        let row_top_local = cy_abs - self.scroll_y;
        let target_y_local = if direction > 0 {
            row_top_local + stride + 1.0
        } else {
            row_top_local - 1.0
        };
        let sidebar_w = chrome::sidebar_width(self.sidebar_expanded);
        let full_w = (self.display_size.0 - sidebar_w).max(1.0);
        let (page_w, _x_off) = self.editor_column(full_w);

        if let Some(new_byte) = self.editor_hit_test(goal_x, target_y_local, page_w) {
            if shift {
                self.editor.set_caret_extending(new_byte);
            } else {
                self.editor.set_caret(new_byte);
            }
            // Preserve the goal so the next Up/Down stays at this x even
            // if the new caret lands on a narrower line.
            self.goal_x = Some(goal_x);
            // Optimistically advance the cached caret rect by one row stride
            // in the movement direction. The next paint recomputes the true
            // rect, but this keeps rapid same-batch key repeats moving in the
            // right direction (otherwise the second press would re-target the
            // old y and stall).
            if let Some((_, cy_abs, stride)) = self.last_caret_rect {
                self.last_caret_rect = Some((goal_x, cy_abs + (direction as f32) * stride, stride));
            }
        }
    }

    /// Editor keyboard: caret moves, deletion, save / new / undo / find /
    /// palette shortcuts. The text + IME preedit are routed separately.
    fn handle_editor_keys(&mut self, input: &Input, ctrl: bool, shift: bool) {
        let raw = input.as_raw();
        for i in 0..raw.key_count as usize {
            let ke = &raw.keys[i];
            if !ke.pressed || ke.repeat {
                continue;
            }
            // Visual-line Up/Down preserve the caret's horizontal pixel
            // position across consecutive presses (stored in `goal_x`).
            // Any other movement invalidates that "goal", so the next
            // Up/Down picks up the caret's new x.
            let is_vertical = ke.key == key::UP || ke.key == key::DOWN;
            if !is_vertical {
                self.goal_x = None;
            }
            match ke.key {
                // Ctrl+letter shortcuts. iris's xkb path delivers the
                // keysym directly: Ctrl+S (no Shift) gives XKB_KEY_s =
                // lowercase 115, NOT uppercase 'S' = 83. Match lowercase.
                k if ctrl && k == 's' as i32 => self.save_current(),
                k if ctrl && k == 'n' as i32 => self.start_new_note(),
                k if ctrl && k == 'p' as i32 => self.open_palette(),
                k if ctrl && k == 'f' as i32 => self.open_find(),
                k if ctrl && k == 'h' as i32 => {
                    self.open_find();
                    self.find.show_replace = true;
                }
                k if ctrl && k == 'z' as i32 => {
                    if shift {
                        if self.editor.redo() {
                            self.note_edit();
                        }
                    } else if self.editor.undo() {
                        self.note_edit();
                    }
                }
                k if ctrl && k == 'y' as i32 => {
                    if self.editor.redo() {
                        self.note_edit();
                    }
                }
                k if ctrl && k == 'a' as i32 => self.editor.select_all(),
                k if ctrl && (k == 'b' as i32 || k == 'B' as i32) => {
                    if let Some(range) = self.editor.selection() {
                        if self.editor.toggle_mark(range, wisp_doc::Mark::Bold) {
                            self.note_edit();
                        }
                    }
                }
                k if ctrl && (k == 'i' as i32 || k == 'I' as i32) => {
                    if let Some(range) = self.editor.selection() {
                        if self.editor.toggle_mark(range, wisp_doc::Mark::Italic) {
                            self.note_edit();
                        }
                    }
                }
                k if ctrl && k == 'c' as i32 => self.copy_selection(),
                k if ctrl && k == 'x' as i32 => self.cut_selection(),
                k if ctrl && k == 'v' as i32 => self.paste_clipboard(),
                k if ctrl && k == '/' as i32 => self.toggle_source_mode(),
                k if k == key::ESCAPE => {
                    if self.find.open {
                        self.close_find();
                    } else if self.editor.selection().is_some() {
                        self.editor.clear_selection();
                    }
                }
                k if k == key::BACKSPACE => {
                    if ctrl {
                        if self.editor.delete_word_backward() {
                            self.note_edit();
                        }
                    } else if self.editor.backspace() {
                        self.note_edit();
                    }
                }
                k if k == key::DELETE => {
                    if ctrl {
                        if self.editor.delete_word_forward() {
                            self.note_edit();
                        }
                    } else if self.editor.delete_forward() {
                        self.note_edit();
                    }
                }
                k if k == key::RETURN => {
                    if ctrl {
                        // Ctrl+Enter: escape a fenced code block when the
                        // caret is inside one; otherwise behave like a
                        // plain Enter so the shortcut stays harmless
                        // outside code fences.
                        if self.editor.exit_code_block() || self.editor.newline() {
                            self.note_edit();
                        }
                    } else if shift {
                        if self.editor.soft_break() {
                            self.note_edit();
                        }
                    } else if self.editor.newline() {
                        self.note_edit();
                    }
                }
                k if k == key::TAB => {
                    self.editor.insert("    ");
                    self.note_edit();
                }
                k if k == key::LEFT => {
                    if ctrl {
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
                }
                k if k == key::RIGHT => {
                    if ctrl {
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
                }
                k if k == key::UP => {
                    if ctrl && shift {
                        if self.editor.move_current_block_up() {
                            self.note_edit();
                        }
                    } else {
                        self.move_visual_line(-1, shift);
                    }
                }
                k if k == key::DOWN => {
                    if ctrl && shift {
                        if self.editor.move_current_block_down() {
                            self.note_edit();
                        }
                    } else {
                        self.move_visual_line(1, shift);
                    }
                }
                k if k == key::HOME => {
                    if shift {
                        self.editor.move_home_extending();
                    } else {
                        self.editor.move_home();
                    }
                }
                k if k == key::END => {
                    if shift {
                        self.editor.move_end_extending();
                    } else {
                        self.editor.move_end();
                    }
                }
                _ => {}
            }
        }
    }

    /// Palette keyboard: arrows navigate, Enter opens, Backspace pops,
    /// printable extends the query, Escape closes.
    fn handle_palette_key(&mut self, key_code: i32, text: Option<&str>) {
        match key_code {
            k if k == key::ESCAPE => self.close_palette(),
            k if k == key::RETURN => {
                self.activate_palette();
            }
            k if k == key::UP => {
                self.palette.selected = self.palette.selected.saturating_sub(1);
            }
            k if k == key::DOWN => {
                let max = (self.palette.results.len() as i32 - 1).max(0);
                if self.palette.selected < max {
                    self.palette.selected += 1;
                }
            }
            k if k == key::BACKSPACE => {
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

    /// Find-bar keyboard: Enter next/prev, Tab toggles field, Backspace
    /// pops, printable extends, Escape closes.
    fn handle_find_key(&mut self, key_code: i32, text: Option<&str>, shift: bool, ctrl: bool) {
        match key_code {
            k if k == key::ESCAPE => self.close_find(),
            k if k == key::RETURN => {
                if self.find_field == chrome::FindField::Query {
                    self.find_next(shift);
                } else if ctrl {
                    self.replace_one();
                }
            }
            k if k == key::TAB => {
                self.find_field = if shift || self.find_field == chrome::FindField::Replace {
                    chrome::FindField::Query
                } else {
                    chrome::FindField::Replace
                };
            }
            k if k == key::BACKSPACE => {
                let buf = match self.find_field {
                    chrome::FindField::Query => &mut self.find.query,
                    chrome::FindField::Replace => &mut self.find.replace,
                };
                buf.pop();
                if matches!(self.find_field, chrome::FindField::Query) {
                    self.find.recompute(self.editor.body().as_str());
                    self.snap_find_to_caret();
                }
            }
            _ => {
                if let Some(t) = text {
                    if !t.is_empty() && !t.chars().all(|c| c.is_control()) {
                        let buf = match self.find_field {
                            chrome::FindField::Query => &mut self.find.query,
                            chrome::FindField::Replace => &mut self.find.replace,
                        };
                        buf.push_str(t);
                        if matches!(self.find_field, chrome::FindField::Query) {
                            self.find.recompute(self.editor.body().as_str());
                            self.snap_find_to_caret();
                        }
                    }
                }
            }
        }
    }

    /// Inline alias-editor keyboard (sidebar context menu → Alias):
    /// Backspace pops, Enter commits, Escape cancels, printable extends.
    fn handle_inline_alias_key(&mut self, key_code: i32, text: Option<&str>) {
        match key_code {
            k if k == key::RETURN => {
                let id = self.context_menu.target;
                let buf = std::mem::take(&mut self.context_menu.buf);
                self.context_menu.close();
                if let Some(id) = id {
                    self.commit_alias(id, buf);
                }
            }
            k if k == key::ESCAPE => self.context_menu.close(),
            k if k == key::BACKSPACE => {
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
}

/// Entry point invoked by `main` for the windowed run.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let app: Rc<RefCell<App>> = Rc::new(RefCell::new(App::from_store()));
    let dark = app.borrow().dark;
    let mut config = iris::Config::new("wisp")?;
    if dark {
        config = config.force_dark();
    }

    let build = {
        let app = Rc::clone(&app);
        move |frame: &mut Frame, input: &Input| {
            let mut app = app.borrow_mut();
            app.consume_input(input);

            // Snapshot the per-frame state chrome needs. Borrowed mutably
            // inside the chrome::ChromeState, then actions are applied
            // after the build.
            let note_rows = app.note_rows();
            let trash_rows = app.trash_notes.clone();
            // Group rows borrow the NoteRows inside `note_rows`, so build
            // them after `note_rows` is bound and keep both alive through
            // the chrome build.
            let group_rows = app.group_rows();
            let save_state = if app.store.is_none() {
                SaveState::InMemory
            } else if app.dirty {
                SaveState::Modified
            } else {
                SaveState::Saved
            };
            let (words, chars) = count_words_and_chars(app.editor.body().as_str());
            // The current note is highlighted in the list. A brand-new
            // unsaved buffer has no list entry yet, so don't highlight
            // anything in that case (it would never match a row).
            let current = if app.editor_note_unsaved {
                None
            } else {
                Some(app.note.id)
            };
            let data_dir = app.data_dir.clone();
            // Copy out the notice strings so we don't hold an immutable
            // borrow of `app` across the chrome build (which needs &mut).
            let notice: Option<String> =
                app.save_error.clone().or_else(|| app.store_warning.clone());

            let mut actions: Vec<Action> = Vec::new();
            let mut cursor_over_text = false;
            // Snapshot the panel-empty-space right-click flag BEFORE
            // constructing ChromeState (which borrows context_menu
            // mutably). If a row captured the right-click, context_menu
            // will have a target; otherwise the panel menu opens.
            let panel_menu_pending =
                app.pending_panel_right_click && app.context_menu.target.is_none();
            {
                let app_ref = &mut *app;
                let view = &mut app_ref.view;
                // Settings edits target the in-progress draft while the
                // settings page is open; otherwise the snapshot edits flow
                // back into the live settings.
                let mut settings_live = app_ref.settings;
                let settings: &mut Settings = if let Some(draft) = &mut app_ref.settings_draft {
                    draft
                } else {
                    // No draft: borrow the live settings as the working copy.
                    // ChromeState borrows `&mut Settings`, so we give it a
                    // mutable borrow into the (copied) `settings_live` and
                    // write the result back after the build.
                    &mut settings_live
                };
                let sidebar_search = &mut app_ref.sidebar_search;
                let sidebar_search_buf = &mut app_ref.sidebar_search_buf;
                let panel_tab = &mut app_ref.panel_tab;
                let group_edit_buf = &mut app_ref.group_edit_buf;
                let group_edit_focused = &mut app_ref.group_edit_focused;
                let palette = &mut app_ref.palette;
                let find = &mut app_ref.find;
                let context_menu = &mut app_ref.context_menu;
                let note_bodies = &app_ref.note_bodies;
                // Reset the per-frame focus flag before the build; chrome
                // ORs into it if its textfield gains focus this frame.
                *group_edit_focused = false;
                let mut st = chrome::ChromeState {
                    view,
                    expanded: app_ref.sidebar_expanded,
                    viewport_h: app_ref.display_size.1,
                    settings,
                    notes: &note_rows,
                    trash_notes: &trash_rows,
                    note_bodies,
                    current,
                    show_new_note_placeholder: app_ref.editor_note_unsaved,
                    viewing_trash: app_ref.viewing_trash,
                    data_dir: &data_dir,
                    save_state,
                    notice: notice.as_deref(),
                    word_count: words,
                    char_count: chars,
                    palette,
                    sidebar_search,
                    sidebar_search_buf,
                    panel_tab,
                    groups: group_rows,
                    group_edit_buf,
                    group_edit_focused,
                    context_menu,
                    find,
                    actions: &mut actions,
                    panel_menu_open: panel_menu_pending,
                    panel_menu_anchor: Rect {
                        x: app_ref.panel_menu_pos.0,
                        y: app_ref.panel_menu_pos.1,
                        w: 1.0,
                        h: 1.0,
                    },
                    cursor: app_ref.cursor,
                    cursor_over_text_input: &mut cursor_over_text,
                    first_frame: app_ref.first_frame,
                };
                chrome::build(frame, &mut st);
                // Chrome clears `first_frame` after seeding collapsing
                // defaults; mirror that back to the App field so the next
                // frame doesn't re-seed.
                app_ref.first_frame = st.first_frame;
                // If chrome edited the live (no-draft) settings copy, write
                // it back. (When a draft exists, the changes already landed
                // in `settings_draft` and will commit via SettingsSave.)
                if app_ref.settings_draft.is_none() {
                    app_ref.settings = settings_live;
                }
            }
            // Apply chrome actions after the build (out of the build closure).
            for action in actions {
                app.apply_action(action);
            }

            // The panel context menu (if opened) was rendered by
            // chrome::build via the panel_menu_open flag. Just clear
            // the pending right-click; Action::NewNote arrives next
            // frame if the user clicks "New Note" in the menu.
            app.pending_panel_right_click = false;

            // Pick the cursor the compositor should show next frame. The
            // editor canvas is mixed-mode: text is editable, but the gutter,
            // task checkboxes, atomic blocks, and scrollbar are clickable
            // controls. Reflect that split instead of showing an I-beam over
            // every pixel right of the sidebar.
            let cursor = if cursor_over_text {
                // lens flagged a textfield under the cursor in this build.
                iris::Cursor::Text
            } else if app.view == View::Editor && !app.palette.open && !app.find.open {
                let sidebar_w = chrome::sidebar_width(app.sidebar_expanded);
                let viewport_h = (app.display_size.1 - chrome::STATUS_BAR_H).max(1.0);
                let in_editor = app.cursor.0 >= sidebar_w && app.cursor.1 < viewport_h;
                if !in_editor {
                    iris::Cursor::Default
                } else {
                    let full_w = (app.display_size.0 - sidebar_w).max(1.0);
                    let (page_w, x_off) = app.editor_column(full_w);
                    let editor_x = app.cursor.0 - sidebar_w;
                    let local_x = editor_x - x_off;
                    let local_y = app.cursor.1;
                    let on_scrollbar = app
                        .scroll_thumb
                        .map(|(tx, ty, tw, th)| {
                            editor_x >= tx
                                && editor_x <= tx + tw
                                && local_y >= ty
                                && local_y <= ty + th
                        })
                        .unwrap_or(false);
                    let empty_new_note =
                        app.editor_note_unsaved && app.editor.body().trim().is_empty();
                    let on_task = app
                        .editor_task_checkbox_hit(local_x, local_y, page_w)
                        .is_some();
                    let on_gutter = app
                        .editor_block_gutter_hit(local_x, local_y, page_w)
                        .is_some();
                    let on_atomic = app
                        .editor_hit_test(local_x, local_y, page_w)
                        .map(|pos| !app.editor.doc().get(pos.obj).kind.is_text_bearing())
                        .unwrap_or(false);
                    if on_scrollbar || on_task || on_gutter || (on_atomic && !empty_new_note) {
                        iris::Cursor::Pointer
                    } else {
                        iris::Cursor::Text
                    }
                }
            } else {
                iris::Cursor::Default
            };
            iris::set_cursor(cursor);
        }
    };

    let paint = {
        let app = Rc::clone(&app);
        move |host: iris::PaintHost| {
            let mut app = app.borrow_mut();
            // Only paint the page in the editor view; the chrome owns the
            // surface in Settings (and iris clears to theme bg anyway).
            if app.view != View::Editor {
                return;
            }
            let theme = app.theme();
            let sidebar_w = chrome::sidebar_width(app.sidebar_expanded);
            let (w, h) = app.display_size;
            let full_w = (w - sidebar_w).max(1.0);
            let (page_w, x_off) = app.editor_column(full_w);
            let scroll_y = app.scroll_y;
            let caret = if app.palette.open
                || app.find.open
                || app.block_drag.is_some()
                || app.caret_suspended
            {
                None
            } else {
                Some(app.editor.caret())
            };
            let selection = app.editor.selection();
            let layout = page::Layout {
                body_px: app.settings.font_size,
                line_mult: app.settings.line_height,
                code_line_numbers: app.settings.code_line_numbers,
                show_invisibles: app.settings.show_invisibles,
                source_mode: app.settings.source_mode,
            };
            let family = app.flux_family();
            let ime_preedit = app.ime_preedit.clone();
            let find_open = app.find.open;
            let find_highlights = if find_open {
                app.find.highlights_for(theme)
            } else {
                Vec::new()
            };
            let viewport_h = (h - chrome::STATUS_BAR_H).max(1.0);
            // The device-pixel ratio iris reports (Wayland buffer_scale).
            // We apply it to both the canvas CTM (so logical→device maps
            // correctly for the page geometry) and the text engine (so
            // glyphs rasterise at the device resolution, not blurry-half).
            // lens applies the same scale to its chrome internally; we
            // must not also scale the chrome portion.
            let scale = host.scale().max(0.1);

            // Lazily create the TextEngine once, borrowing iris's device.
            // wisp must NOT open its own flux::Device — two devices in one
            // process is unsupported and crashes (the original iris port
            // hit this segfault; see ADR-0007).
            if app.engine.is_none() {
                let device_ptr = host.device() as *mut flux::sys::flux_device;
                let device = BorrowedDevice(device_ptr);
                let borrowed_device = unsafe { device.as_flux_device() };
                match TextEngine::new(&borrowed_device) {
                    Ok(e) => app.engine = Some(e),
                    Err(e) => {
                        log::error!("TextEngine init failed: {e}");
                        return;
                    }
                }
            }

            // Pre-load any newly-referenced images before drawing from the
            // editor's authoritative Doc. `app.doc` is only a mirror kept for
            // compatibility with older window code paths.
            if app.store.is_some() {
                let device_ptr = host.device() as *mut flux::sys::flux_device;
                let device = BorrowedDevice(device_ptr);
                let borrowed_device = unsafe { device.as_flux_device() };
                // Snapshot the image refs so we don't hold a Doc borrow
                // across the `&mut app.images` upload call.
                let image_refs: Vec<String> = {
                    let doc = app.editor.doc();
                    doc.children(doc.root())
                        .iter()
                        .filter_map(|&id| match &doc.get(id).data {
                            wisp_doc::ObjData::Image { src, .. } => Some(src.clone()),
                            _ => None,
                        })
                        .collect()
                };
                for src in &image_refs {
                    if app.images.contains(src) {
                        continue;
                    }
                    let bytes_opt: Option<Vec<u8>> =
                        app.store.as_ref().and_then(|s| s.read_media(src).ok());
                    if let Some(bytes) = bytes_opt {
                        let _ = app.images.load(&borrowed_device, src, &bytes);
                    }
                }
            }

            // Now borrow the engine immutably for the rest of the paint.
            let engine = app.engine.as_ref().unwrap();
            engine.set_default_family(family);
            engine.set_scale(scale);
            engine.frame_reset();

            let canvas_ptr = host.canvas() as *mut flux::sys::flux_canvas;
            let canvas = BorrowedCanvas(canvas_ptr);

            unsafe {
                // Editor transform stack — two nested save/restore layers,
                // mirroring the pre-migration winit/ash code:
                //
                //   outer: scale(s, s) + translate(sidebar_w, 0)
                //     inner: translate(x_off, 0)            ← page centring
                //       page::paint_note(...)
                //     inner restore
                //     paint_scrollbar(...)                  ← at editor's right edge
                //   outer restore
                //
                // The scrollbar lives between the two: it must NOT inherit
                // the page-centring translate (it sits at the editor
                // region's right edge, not the page column's), but it MUST
                // inherit the scale + sidebar offset (so it lands at the
                // window's right edge in device pixels). Drawing it outside
                // the outer restore leaves it in identity CTM and
                // mis-positions it.
                canvas.save();
                canvas.scale(scale, scale);
                canvas.translate(sidebar_w, 0.0);

                canvas.save();
                canvas.translate(x_off, 0.0);

                let images = &app.images;
                let preedit = ime_preedit
                    .as_ref()
                    .map(|(text, caret_range)| page::Preedit {
                        text: text.as_str(),
                        caret: *caret_range,
                    });
                let canvas_handle = canvas.as_flux_canvas();
                let hovered_block = {
                    let local_x = app.cursor.0 - sidebar_w - x_off;
                    let local_y = app.cursor.1;
                    page::hit_test_block_gutter(
                        engine,
                        theme,
                        app.editor.doc(),
                        images,
                        local_x,
                        local_y,
                        page_w,
                        scroll_y,
                        &layout,
                    )
                };
                let drop_indicator = app.block_drag.and_then(|_| {
                    page::drop_indicator_at_y(
                        engine,
                        theme,
                        app.editor.doc(),
                        images,
                        app.cursor.1 + scroll_y,
                        page_w,
                        &layout,
                    )
                });
                let drag_preview = app.block_drag.map(|drag| (drag.obj, app.cursor.1));
                let metrics = page::paint_note(
                    &canvas_handle,
                    engine,
                    theme,
                    app.editor.doc(),
                    caret,
                    selection,
                    preedit,
                    &find_highlights,
                    images,
                    page_w,
                    scroll_y,
                    &layout,
                    hovered_block,
                    drop_indicator,
                    drag_preview,
                    app.caret_visible && app.block_drag.is_none() && !app.caret_suspended,
                );
                if let Some(panel) = app.selection_toolbar_rect(page_w) {
                    let cursor = (app.cursor.0 - sidebar_w - x_off, app.cursor.1);
                    paint_selection_toolbar(
                        &canvas_handle,
                        engine,
                        panel,
                        app.selection_toolbar_buttons(panel),
                        cursor,
                    );
                }
                if hovered_block.is_some() && app.block_drag.is_none() {
                    let cursor = (app.cursor.0 - sidebar_w - x_off, app.cursor.1);
                    paint_block_handle_hint(&canvas_handle, engine, cursor, page_w);
                }
                let show_empty_hint = app.editor_note_unsaved
                    && app.editor.body().trim().is_empty()
                    && app
                        .ime_preedit
                        .as_ref()
                        .map(|(text, _)| text.is_empty())
                        .unwrap_or(true);
                if show_empty_hint {
                    paint_empty_note_placeholder(
                        &canvas_handle,
                        engine,
                        theme,
                        &layout,
                        scroll_y,
                        app.caret_visible && !app.caret_suspended,
                    );
                }

                canvas.restore(); // drop page-centring; keep scale + sidebar

                // Cache metrics + scrollbar geometry so the mouse handler
                // can hit-test next frame. Also clamp scroll_y to the new
                // max — without this, deleting content while scrolled
                // down leaves scroll_y past the new bottom, which makes
                // the next frame's wheel handler add to an out-of-range
                // value and pushes the scrollbar thumb off-track.
                app.content_height = metrics.content_height;
                app.viewport_height = viewport_h;
                // Cache the caret's pixel rect for the keyboard handler,
                // so visual-line Up/Down can target the adjacent wrapped
                // line without waiting for a repaint. Absolute (page)
                // coordinates; the handler adds scroll_y for hit-testing.
                // Store the caret line's row *stride* (not the glyph height):
                // visual-line Up/Down steps by a full row, and the glyph box is
                // shorter than the row.
                app.last_caret_rect = match (metrics.caret_x, metrics.caret_y) {
                    (Some(cx), Some(cy)) => Some((cx, cy, metrics.caret_advance)),
                    _ => None,
                };
                let max_scroll = (metrics.content_height + page::MARGIN - viewport_h).max(0.0);
                app.scroll_y = app.scroll_y.clamp(0.0, max_scroll);
                app.scroll_thumb = paint_scrollbar(
                    &canvas_handle,
                    theme,
                    full_w,
                    viewport_h,
                    metrics.content_height,
                    app.scroll_y,
                );

                canvas.restore(); // drop scale + sidebar offset
            }
        }
    };

    let run_result = iris::Application::run(config, build, Some(paint));
    app.borrow_mut().save_all_dirty_drafts();
    run_result?;
    Ok(())
}

// Helpers /////////////////////////////////////////////////////////////

/// A borrowed `flux_canvas*` that iris hands to the paint closure. wisp
/// does not own this canvas (iris does), so this is a private newtype
/// with a small adapter rather than a re-export of `flux::Canvas`.
struct BorrowedCanvas(*mut flux::sys::flux_canvas);

impl BorrowedCanvas {
    /// Fabricate a temporary `flux::Canvas` from the borrowed pointer,
    /// wrapped in `ManuallyDrop` so the temporary never destroys iris's
    /// canvas (the RAII Drop would call `flux_canvas_destroy`). The
    /// caller dereferences the ManuallyDrop to get `&flux::Canvas` for
    /// `page::paint_note` etc.
    ///
    /// SAFETY: `self.0` must be a live `flux_canvas*` inside an open
    /// `flux_canvas_begin/end` pair that outlives the returned reference.
    unsafe fn as_flux_canvas(&self) -> std::mem::ManuallyDrop<flux::Canvas> {
        std::mem::ManuallyDrop::new(std::mem::transmute_copy::<
            *mut flux::sys::flux_canvas,
            flux::Canvas,
        >(&self.0))
    }
    unsafe fn save(&self) {
        flux::sys::flux_canvas_save(self.0);
    }
    unsafe fn restore(&self) {
        flux::sys::flux_canvas_restore(self.0);
    }
    unsafe fn scale(&self, sx: f32, sy: f32) {
        flux::sys::flux_canvas_scale(self.0, sx, sy);
    }
    unsafe fn translate(&self, x: f32, y: f32) {
        flux::sys::flux_canvas_translate(self.0, x, y);
    }
}

/// A borrowed `flux_device*` that iris hands to the paint closure.
/// Sound as long as the `BorrowedDevice` is alive — iris keeps the
/// device alive for the whole `Application::run`.
struct BorrowedDevice(*mut flux::sys::flux_device);

impl BorrowedDevice {
    /// Fabricate a temporary `&flux::Device` reference from the borrowed
    /// pointer. `flux::Device` is an RAII handle whose Drop impl calls
    /// `flux_device_release` — to keep the borrow sound, we wrap it in
    /// `ManuallyDrop` so the temporary never releases the underlying
    /// refcount (iris owns it).
    ///
    /// SAFETY: the caller must guarantee `self.0` is a live
    /// `flux_device*` that outlives the returned reference.
    unsafe fn as_flux_device(&self) -> std::mem::ManuallyDrop<flux::Device> {
        std::mem::ManuallyDrop::new(std::mem::transmute_copy::<
            *mut flux::sys::flux_device,
            flux::Device,
        >(&self.0))
    }
}

/// Count words and non-newline characters for the status bar.
fn count_words_and_chars(body: &str) -> (usize, usize) {
    let words = body.split_whitespace().count();
    let chars = body.chars().filter(|c| *c != '\n' && *c != '\r').count();
    (words, chars)
}

fn point_in_rect(x: f32, y: f32, rect: Rect) -> bool {
    x >= rect.x && x <= rect.x + rect.w && y >= rect.y && y <= rect.y + rect.h
}

fn draw_centered_label(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    rect: Rect,
    label: &str,
    st: &wisp_render::Style,
) {
    let m = engine.measure(label, st);
    let x = rect.x + ((rect.w - m.width) * 0.5).max(0.0);
    let y = rect.y + ((rect.h - m.height) * 0.5).max(0.0) - 1.0;
    engine.draw(canvas, x, y, label, st);
}

fn paint_empty_note_placeholder(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    layout: &page::Layout,
    scroll_y: f32,
    caret_visible: bool,
) {
    let y = page::MARGIN - scroll_y;
    let st = wisp_render::style(layout.body_px, theme.muted);
    let h = layout.text_h(engine, &st).max(12.0);
    if caret_visible {
        canvas.fill_rect(
            page::MARGIN,
            y,
            2.0,
            h,
            wisp_render::Rgba::hex(0x3B82F6).to_flux(),
        );
    }
    engine.draw(canvas, page::MARGIN + 10.0, y, "Start typing...", &st);
}

fn paint_selection_toolbar(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    panel: Rect,
    buttons: [SelectionToolbarButton; 4],
    cursor: (f32, f32),
) {
    let shadow = wisp_render::Rgba::new(0, 0, 0, 86).to_flux();
    let bg = wisp_render::Rgba::hex(0x262626).to_flux();
    let border = wisp_render::Rgba::hex(0x3A3A3A).to_flux();
    let text = wisp_render::Rgba::hex(0xF2F2F2);
    let muted = wisp_render::Rgba::hex(0xB8B8B8);
    let hover = wisp_render::Rgba::new(255, 255, 255, 24).to_flux();

    wisp_render::fill_round_rect(
        canvas,
        panel.x,
        panel.y + 3.0,
        panel.w,
        panel.h,
        10.0,
        shadow,
    );
    wisp_render::fill_round_rect(canvas, panel.x, panel.y, panel.w, panel.h, 10.0, bg);
    wisp_render::stroke_round_rect(
        canvas, panel.x, panel.y, panel.w, panel.h, 10.0, border, 1.0,
    );

    let label_rect = Rect {
        x: panel.x + 10.0,
        y: panel.y + 4.0,
        w: 62.0,
        h: panel.h - 8.0,
    };
    let label_st = wisp_render::style(13.0, text).with_weight(500.0);
    draw_centered_label(canvas, engine, label_rect, "Text", &label_st);
    let chevron_st = wisp_render::style(13.0, muted);
    engine.draw(
        canvas,
        label_rect.x + label_rect.w - 5.0,
        label_rect.y + 7.0,
        ">",
        &chevron_st,
    );

    canvas.fill_rect(panel.x + 78.0, panel.y + 8.0, 1.0, panel.h - 16.0, border);

    for button in buttons {
        let hovered = point_in_rect(cursor.0, cursor.1, button.rect);
        if hovered {
            wisp_render::fill_round_rect(
                canvas,
                button.rect.x,
                button.rect.y,
                button.rect.w,
                button.rect.h,
                6.0,
                hover,
            );
        }
        let mut st = wisp_render::style(14.0, text);
        match button.action {
            SelectionToolbarAction::Bold => st = st.with_weight(700.0),
            SelectionToolbarAction::Italic => st = st.with_italic(true),
            SelectionToolbarAction::Code => {
                st = st
                    .with_family(wisp_render::Family::FLUX_TEXT_FAMILY_MONO)
                    .with_weight(600.0);
            }
            SelectionToolbarAction::Strikethrough => {}
        }
        draw_centered_label(canvas, engine, button.rect, button.label, &st);
        if button.action == SelectionToolbarAction::Strikethrough {
            canvas.fill_rect(
                button.rect.x + 8.0,
                button.rect.y + button.rect.h * 0.56,
                button.rect.w - 16.0,
                1.25,
                text.to_flux(),
            );
        }
    }
}

fn paint_block_handle_hint(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    cursor: (f32, f32),
    page_w: f32,
) {
    let primary = "Drag to move";
    let secondary = "Click or Ctrl+/ to open menu";
    let primary_st = wisp_render::style(11.0, wisp_render::Rgba::hex(0xEAEAEA)).with_weight(500.0);
    let secondary_st = wisp_render::style(10.5, wisp_render::Rgba::hex(0xCFCFCF));
    let primary_m = engine.measure(primary, &primary_st);
    let secondary_m = engine.measure(secondary, &secondary_st);
    let w = primary_m.width.max(secondary_m.width) + 16.0;
    let h = 34.0;
    let x = (cursor.0 + 14.0).min(page_w - w - 6.0).max(6.0);
    let y = cursor.1 + 14.0;

    wisp_render::fill_round_rect(
        canvas,
        x,
        y + 2.0,
        w,
        h,
        5.0,
        wisp_render::Rgba::new(0, 0, 0, 70).to_flux(),
    );
    wisp_render::fill_round_rect(
        canvas,
        x,
        y,
        w,
        h,
        5.0,
        wisp_render::Rgba::hex(0x242424).to_flux(),
    );
    wisp_render::stroke_round_rect(
        canvas,
        x,
        y,
        w,
        h,
        5.0,
        wisp_render::Rgba::hex(0x3A3A3A).to_flux(),
        1.0,
    );
    engine.draw(canvas, x + 8.0, y + 5.0, primary, &primary_st);
    engine.draw(canvas, x + 8.0, y + 18.0, secondary, &secondary_st);
}

/// Paint the scrollbar on the right edge of the editor region. Returns the
/// thumb rect `(x, y, w, h)` if drawn, or `None` when the content fits.
///
/// **Thumb-size semantics:** the thumb represents the *fraction of the
/// content currently visible* — so deleting content makes the thumb
/// *bigger* (a larger fraction fits the viewport), and adding content
/// makes it *smaller*. This matches every desktop editor.
///
/// `scroll_y` is clamped to `[0, max_scroll]` here so a content-shrink
/// without a wheel event (e.g. deleting lines or pasting a shorter
/// selection) doesn't leave it past the new bottom, which would push the
/// thumb off-track and read as "the bar got smaller".
#[allow(clippy::too_many_arguments)]
fn paint_scrollbar(
    canvas: &flux::Canvas,
    theme: Theme,
    editor_w: f32,
    viewport_h: f32,
    content_height: f32,
    scroll_y: f32,
) -> Option<(f32, f32, f32, f32)> {
    // Bail out on junk inputs (NaN / negative) so we never draw garbage.
    if !viewport_h.is_finite() || viewport_h < 1.0 {
        return None;
    }
    if !content_height.is_finite() || content_height < 0.0 {
        return None;
    }

    // Total scrollable distance: how far the bottom of the content can
    // travel up before hitting the viewport's bottom edge.
    let max_scroll = (content_height + page::MARGIN - viewport_h).max(0.0);
    if max_scroll <= 0.5 {
        return None; // content fits viewport; no scrollbar
    }
    let track_h = (viewport_h - SCROLLBAR_MARGIN * 2.0).max(1.0);
    // Thumb height = visible fraction of the content. Clamped to
    // `[min, track]` so very-tall content still shows a grabbable thumb
    // and short-but-just-over-viewport content fills proportionally.
    let frac = (viewport_h / content_height.max(1.0)).clamp(0.0, 1.0);
    let thumb_h = (frac * track_h).max(SCROLLBAR_THUMB_MIN_H).min(track_h);
    // Clamp scroll_y here — see the doc comment. Without this, deleting
    // lines while scrolled down leaves scroll_y past the new max and the
    // thumb lands off-track.
    let clamped_scroll = scroll_y.clamp(0.0, max_scroll);
    let thumb_y = SCROLLBAR_MARGIN + (clamped_scroll / max_scroll) * (track_h - thumb_h).max(0.0);
    let thumb_x = editor_w - SCROLLBAR_W - SCROLLBAR_MARGIN;

    canvas.fill_rect(
        thumb_x,
        0.0,
        SCROLLBAR_W,
        viewport_h,
        theme.muted.with_alpha(20).to_flux(),
    );
    canvas.fill_rect(
        thumb_x,
        thumb_y,
        SCROLLBAR_W,
        thumb_h,
        theme.muted.with_alpha(140).to_flux(),
    );
    Some((thumb_x, thumb_y, SCROLLBAR_W, thumb_h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempApp {
        root: PathBuf,
        app: App,
    }

    impl TempApp {
        fn with_notes(current_body: &str, other_body: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("wisp-app-test-{}", wisp_core::NoteId::new()));
            let mut store = Store::open(&root).unwrap();
            store.acquire_lock().unwrap();

            let mut current = store.create();
            current.body = current_body.to_string();
            store.save(&mut current).unwrap();
            let current_id = current.id;

            let mut other = store.create();
            other.body = other_body.to_string();
            store.save(&mut other).unwrap();
            let other_id = other.id;

            let settings = Settings::default();
            let aliases = Aliases::new();
            let groups = Groups::new();
            let editor = wisp_doc::edit::Editor::new(wisp_md::parse_md(&current.body));
            let doc = editor.doc().clone();
            let mut note_bodies = std::collections::HashMap::new();
            note_bodies.insert(current.id, current.body.clone());

            let app = App {
                store: Some(store),
                note: current,
                editor,
                doc,
                dirty: false,
                store_warning: None,
                save_error: None,
                stash: std::collections::HashMap::new(),
                editor_note_unsaved: false,
                settings,
                view: View::Editor,
                sidebar_expanded: settings.sidebar_expanded,
                notes: vec![
                    (other_id, other.title().to_string()),
                    (current_id, current_body.to_string()),
                ],
                trash_notes: Vec::new(),
                viewing_trash: false,
                data_dir: root.display().to_string(),
                scroll_y: 0.0,
                content_height: 0.0,
                viewport_height: 0.0,
                last_caret: 0,
                last_caret_rect: None,
                goal_x: None,
                sidebar_search: chrome::SidebarSearch::new(),
                sidebar_search_buf: TextBuf::new(256, ""),
                panel_tab: PanelTab::default(),
                groups,
                group_edit_buf: TextBuf::new(128, ""),
                group_edit_focused: false,
                palette: chrome::PaletteState::new(),
                find: chrome::FindState::new(),
                find_field: chrome::FindField::Query,
                context_menu: chrome::ContextMenuState::new(),
                settings_draft: None,
                note_bodies,
                aliases,
                caret_visible: true,
                caret_blink_next: Instant::now() + CARET_BLINK_PERIOD,
                caret_suspended: false,
                last_edit_at: None,
                autosave_done_since_last_edit: false,
                dark: false,
                display_size: (960.0, 640.0),
                scale: 1.0,
                engine: None,
                images: ImageCache::new(),
                cursor: (0.0, 0.0),
                drag_selecting: false,
                scroll_thumb: None,
                scroll_drag: None,
                block_drag: None,
                last_click: None,
                ime_preedit: None,
                last_frame: Instant::now(),
                clipboard: None,
                pending_actions: Vec::new(),
                pending_panel_right_click: false,
                panel_menu_pos: (0.0, 0.0),
                first_frame: true,
            };

            TempApp { root, app }
        }
    }

    impl Drop for TempApp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn encode_clipboard_image_png_writes_decodable_rgba_png() {
        let image = arboard::ImageData {
            width: 2,
            height: 1,
            bytes: std::borrow::Cow::Borrowed(&[
                255, 0, 0, 255, // red
                0, 0, 255, 255, // blue
            ]),
        };

        let png = encode_clipboard_image_png(&image).expect("encode PNG");
        let decoded = image::load_from_memory(&png)
            .expect("decode PNG")
            .to_rgba8();

        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 1);
        assert_eq!(decoded.as_raw(), image.bytes.as_ref());
    }

    #[test]
    fn opening_another_note_persists_current_dirty_body_as_draft() {
        let mut t = TempApp::with_notes("# Current", "# Other");
        let current_id = t.app.note.id;
        let other_id = t.app.notes[0].0;

        let dirty_doc = wisp_md::parse_md("# Current\nunsaved");
        t.app.editor = wisp_doc::edit::Editor::new(dirty_doc.clone());
        t.app.doc = dirty_doc;
        t.app.dirty = true;
        t.app.open_note(other_id);

        let store = t.app.store.as_ref().unwrap();
        assert_eq!(
            store.load_draft(current_id),
            Some("# Current\n\nunsaved".to_string())
        );
        assert_eq!(
            t.app.stash.get(&current_id),
            Some(&"# Current\n\nunsaved".to_string())
        );
    }

    #[test]
    fn starting_new_note_persists_current_dirty_body_as_draft() {
        let mut t = TempApp::with_notes("# Current", "# Other");
        let current_id = t.app.note.id;

        let dirty_doc = wisp_md::parse_md("# Current\nunsaved");
        t.app.editor = wisp_doc::edit::Editor::new(dirty_doc.clone());
        t.app.doc = dirty_doc;
        t.app.dirty = true;
        t.app.start_new_note();

        let store = t.app.store.as_ref().unwrap();
        assert_eq!(
            store.load_draft(current_id),
            Some("# Current\n\nunsaved".to_string())
        );
        assert_eq!(
            t.app.stash.get(&current_id),
            Some(&"# Current\n\nunsaved".to_string())
        );
        assert!(t.app.editor_note_unsaved);
    }
}

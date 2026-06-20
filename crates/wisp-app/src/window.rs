//! Windowed app via weave.
//!
//! weave owns the window, GPU device, event loop, IME protocol, system
//! theme watching, and the AT-SPI a11y bridge. Each frame weave runs two
//! closures:
//!
//! 1. **build** — inside an open `loom_begin/end` pair. wisp consumes the
//!    per-frame [`loom::Input`] snapshot (Editor routing, scroll, shortcuts)
//!    and then builds the chrome through [`chrome::build`].
//! 2. **paint** — inside an open `flux_canvas_begin/end` pair, *before*
//!    `loom_render`. wisp draws the page with [`page::paint_note`] so it
//!    lands under the chrome.
//!
//! This is the L3-owns-the-window shape the flux/loom/weave stack is
//! designed for. The previous winit/ash implementation (3100+ lines) is
//! preserved in git history; complex features (IME preedit display,
//! scrollbar drag, find/replace bar, palette, context menu, settings page
//! interactions) are being ported back incrementally — none of them block
//! the window opening or the document editing loop.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use loom::{key, mods, Input, MouseButton, TextBuf};
use wisp_core::{Aliases, Editor, Note, NoteId, Settings, StartupMode, Store};
use wisp_render::{flux, ImageCache, TextEngine, Theme};

use crate::chrome::{self, Action, NoteRow, SaveState, View};
use crate::page;

/// How long after the last edit the autosave timer waits before writing
/// crash-recovery drafts.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(2_500);
const CARET_BLINK_PERIOD: Duration = Duration::from_millis(500);

/// Scrollbar visuals (editor-local logical pixels).
const SCROLLBAR_W: f32 = 10.0;
const SCROLLBAR_THUMB_MIN_H: f32 = 28.0;
const SCROLLBAR_MARGIN: f32 = 3.0;
const MAX_EDITOR_LEFT_OFFSET: f32 = 128.0;

/// A working note slot in the sidebar.
#[derive(Clone)]
struct WorkingNote {
    note: Note,
    dirty: bool,
}

/// Everything the per-frame closures share. Held in `Rc<RefCell<App>>`
/// because weave takes two separate closures (build + paint) that both
/// need this state.
pub struct App {
    store: Option<Store>,
    editor: Editor,
    /// The note body has unsaved edits.
    dirty: bool,
    /// Set when the store could not be opened (running in memory only).
    store_warning: Option<String>,
    /// Set when the most recent save failed; surfaced in the status bar.
    save_error: Option<String>,
    /// Notes open in the sidebar's Working group.
    working_notes: Vec<WorkingNote>,
    settings: Settings,
    view: View,
    sidebar_expanded: bool,
    /// Saved History rows (id, title), most-recent-first.
    notes: Vec<(NoteId, String)>,
    /// Trashed notes (id, title).
    trash_notes: Vec<(NoteId, String)>,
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
    /// Sidebar quick-filter state.
    sidebar_search: chrome::SidebarSearch,
    sidebar_search_buf: TextBuf,
    /// Note-switcher palette (Ctrl+P).
    palette: chrome::PaletteState,
    /// In-note find/replace bar (Ctrl+F / Ctrl+H).
    find: chrome::FindState,
    /// Which find-bar field receives keystrokes this frame.
    find_field: chrome::FindField,
    /// Right-click context menu (alias / trash) for sidebar rows.
    context_menu: chrome::ContextMenuState,
    /// "Save changes before closing?" confirm dialog.
    confirm_close: chrome::ConfirmCloseState,
    /// In-progress Settings edits, staged while the Settings page is open.
    settings_draft: Option<Settings>,
    /// Note bodies cached for sidebar full-text search.
    note_bodies: std::collections::HashMap<NoteId, String>,
    aliases: Aliases,
    /// Caret blink state.
    caret_visible: bool,
    caret_blink_next: Instant,
    /// When the editor body last changed; drives the autosave debounce.
    last_edit_at: Option<Instant>,
    autosave_done_since_last_edit: bool,
    /// Cached parse of the current body, for the image-reference scan.
    /// TODO: used by the deferred image-paste / file-drop paths.
    #[allow(dead_code)]
    parsed_blocks: Vec<wisp_core::Block>,
    #[allow(dead_code)]
    parsed_for_body: String,
    /// wisp's own theme follows the user preference (weave already tracks
    /// the system colour scheme; if the user pinned a mode in settings,
    /// that overrides).
    dark: bool,
    /// Window size reported by the last build closure, logical pixels.
    display_size: (f32, f32),
    /// Device-pixel ratio from the last frame. weave reports logical units;
    /// the canvas/content scale is what makes text crisp on HiDPI. TODO:
    /// plumb from weave's surface info once exposed.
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
    /// Last mouse press (time + position + click count) for double/triple
    /// click detection.
    last_click: Option<(Instant, (f32, f32), u32)>,
    /// Active IME pre-edit, mirrored from the per-frame input snapshot so
    /// the paint closure (which runs after consume_input) can pass it to
    /// `page::paint_note`. Cleared each frame before the snapshot is read.
    ime_preedit: Option<(String, Option<(usize, usize)>)>,
    /// Timestamp of the previous frame; used to compute dt for animations.
    /// TODO: wire into caret blink / animation timing once weave exposes dt.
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
}

impl App {
    /// Initialise from the default store: load settings, aliases, notes
    /// list, and pick the startup note (most-recent with crash-recovery
    /// draft, or blank).
    fn from_store() -> Self {
        let opened = Store::open_default();
        let settings = opened
            .as_ref()
            .ok()
            .map(|s| s.load_settings())
            .unwrap_or_default();

        let (store, editor, store_warning) = match opened {
            Ok(mut store) => match store.acquire_lock() {
                Ok(()) => {
                    let aliases = store.load_aliases();
                    let list = store.list(&aliases).unwrap_or_default();
                    let pick = if matches!(settings.startup, StartupMode::NewNote) {
                        None
                    } else {
                        list.first().map(|m| m.id)
                    };
                    let editor = match pick {
                        Some(id) => {
                            let mut note = store.load(id).unwrap_or_else(|_| Note::new());
                            if let Some(draft_body) = store.load_draft(id) {
                                if draft_body != note.body {
                                    note.body = draft_body;
                                }
                            }
                            Editor::new(note)
                        }
                        None => Editor::empty(),
                    };
                    (Some(store), editor, None)
                }
                Err(e) => {
                    let msg = format!("could not open note store ({e}); editing in memory only");
                    log::warn!("{msg}");
                    (None, Editor::empty(), Some(msg))
                }
            },
            Err(e) => {
                let msg = format!("could not open note store ({e}); editing in memory only");
                log::warn!("{msg}");
                (None, Editor::empty(), Some(msg))
            }
        };

        let aliases = store.as_ref().map(|s| s.load_aliases()).unwrap_or_default();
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
        note_bodies.insert(editor.note().id, editor.body().to_string());

        let working_notes = vec![WorkingNote {
            note: editor.note().clone(),
            dirty: false,
        }];

        let dark = settings.is_dark(None);

        App {
            store,
            editor,
            dirty: false,
            store_warning,
            save_error: None,
            working_notes,
            settings,
            view: View::Editor,
            sidebar_expanded: true,
            notes,
            trash_notes,
            data_dir,
            scroll_y: 0.0,
            content_height: 0.0,
            viewport_height: 0.0,
            last_caret: 0,
            sidebar_search: chrome::SidebarSearch::new(),
            sidebar_search_buf: TextBuf::new(256, ""),
            palette: chrome::PaletteState::new(),
            find: chrome::FindState::new(),
            find_field: chrome::FindField::Query,
            context_menu: chrome::ContextMenuState::new(),
            confirm_close: chrome::ConfirmCloseState::new(),
            settings_draft: None,
            note_bodies,
            aliases,
            caret_visible: true,
            caret_blink_next: Instant::now() + CARET_BLINK_PERIOD,
            last_edit_at: None,
            autosave_done_since_last_edit: false,
            parsed_blocks: Vec::new(),
            parsed_for_body: String::new(),
            dark,
            display_size: (960.0, 640.0),
            scale: 1.0,
            engine: None,
            images: ImageCache::new(),
            cursor: (0.0, 0.0),
            drag_selecting: false,
            scroll_thumb: None,
            scroll_drag: None,
            last_click: None,
            ime_preedit: None,
            last_frame: Instant::now(),
            clipboard: None,
            pending_actions: Vec::new(),
        }
    }

    fn theme(&self) -> Theme {
        if self.dark {
            Theme::dark()
        } else {
            Theme::light()
        }
    }

    fn flux_family(&self) -> wisp_render::Family {
        match self.settings.font_family {
            wisp_core::FontFamily::Sans => flux::text::Family::FLUX_TEXT_FAMILY_DEFAULT,
            wisp_core::FontFamily::Serif => flux::text::Family::FLUX_TEXT_FAMILY_SERIF,
            wisp_core::FontFamily::Mono => flux::text::Family::FLUX_TEXT_FAMILY_MONO,
        }
    }

    fn working_note_rows(&self) -> Vec<NoteRow> {
        self.working_notes
            .iter()
            .map(|w| NoteRow {
                id: w.note.id,
                title: w.note.title().to_string(),
                alias: self.aliases.get(w.note.id).map(|s| s.to_string()),
                dirty: w.dirty,
            })
            .collect()
    }

    fn save_current(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let id = self.editor.note().id;
        let mut note_snapshot = self.editor.note().clone();
        note_snapshot.body = self.editor.body().to_string();
        match store.save(&mut note_snapshot) {
            Ok(()) => {
                self.dirty = false;
                self.save_error = None;
                if let Some(w) = self.working_notes.iter_mut().find(|w| w.note.id == id) {
                    w.dirty = false;
                    w.note = note_snapshot;
                }
                self.last_edit_at = None;
            }
            Err(e) => self.save_error = Some(format!("save failed: {e}")),
        }
    }

    /// Mark the body as just-edited; reset the autosave debounce.
    fn note_edit(&mut self) {
        self.dirty = true;
        let id = self.editor.note().id;
        if let Some(w) = self.working_notes.iter_mut().find(|w| w.note.id == id) {
            w.dirty = true;
            w.note.body = self.editor.body().to_string();
        }
        self.last_edit_at = Some(Instant::now());
        self.autosave_done_since_last_edit = false;
        self.note_bodies.insert(id, self.editor.body().to_string());
        // Reset caret blink so the bar stays visible while typing.
        self.caret_visible = true;
        self.caret_blink_next = Instant::now() + CARET_BLINK_PERIOD;
    }

    fn tick_autosave(&mut self) {
        if let Some(t) = self.last_edit_at {
            if !self.autosave_done_since_last_edit && t.elapsed() > AUTOSAVE_DELAY {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.save_draft(self.editor.note().id, self.editor.body());
                }
                self.autosave_done_since_last_edit = true;
            }
        }
    }

    /// Open a different note by id (sidebar click / palette).
    fn open_note(&mut self, id: NoteId) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Ok(note) = store.load(id) else { return };
        // Stash the current note's body into its Working slot first.
        let cur_id = self.editor.note().id;
        if let Some(w) = self.working_notes.iter_mut().find(|w| w.note.id == cur_id) {
            w.note.body = self.editor.body().to_string();
        }
        self.editor = Editor::new(note);
        self.dirty = false;
        self.scroll_y = 0.0;
        self.note_bodies
            .insert(self.editor.note().id, self.editor.body().to_string());
    }

    /// Apply a chrome-emitted action that needs host state.
    /// Ported from the pre-migration window.rs; the only change is that
    /// sidebar_search / palette / find / context_menu / confirm_close
    /// live on `App` itself rather than being temporarily swapped.
    fn apply_action(&mut self, action: Action) {
        match action {
            Action::ToggleSidebar => {
                self.sidebar_expanded = !self.sidebar_expanded;
                if !self.sidebar_expanded {
                    self.sidebar_search.close();
                }
            }
            Action::OpenNote(id) => {
                self.open_note(id);
                self.close_palette();
            }
            Action::CloseWorkingNote(id) => {
                if self.is_working_note_dirty(id) && self.store.is_some() {
                    let title = self.working_note_display_title(id);
                    self.confirm_close.open(id, title);
                } else {
                    self.close_working_note(id);
                }
            }
            Action::ConfirmCloseSave(id) => {
                self.confirm_close.close();
                self.save_working_note(id);
                self.close_working_note(id);
            }
            Action::ConfirmCloseDiscard(id) => {
                self.confirm_close.close();
                self.discard_working_note_draft(id);
                self.close_working_note(id);
            }
            Action::ConfirmCloseCancel => self.confirm_close.close(),
            Action::TrashNote(id) => self.trash_note(id),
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
        }
    }

    fn persist_settings(&self) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.save_settings(&self.settings) {
                log::warn!("could not save settings: {e}");
            }
        }
    }

    /// Given the full editor region width, return the (possibly narrowed)
    /// text-column width and the left offset for it. Wide windows keep the
    /// column near the sidebar instead of fully centring it across all slack.
    fn editor_column(&self, full_w: f32) -> (f32, f32) {
        let page_w = full_w.min(self.settings.page_width.max(1.0));
        let x_off = ((full_w - page_w) / 2.0).clamp(0.0, MAX_EDITOR_LEFT_OFFSET);
        (page_w, x_off)
    }

    /// Whether a Working note (current or stashed) has unsaved edits.
    fn is_working_note_dirty(&self, id: NoteId) -> bool {
        let current_dirty = self.editor.note().id == id && self.dirty;
        let stashed_dirty = self
            .working_notes
            .iter()
            .any(|entry| entry.note.id == id && entry.dirty);
        current_dirty || stashed_dirty
    }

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

    /// Refresh the sidebar's History + Trash lists from the store.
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

    /// Activate `note` in the editor, recording it (clean/dirty) in Working.
    fn activate_editor(&mut self, note: Note, dirty: bool) {
        let id = note.id;
        self.editor = Editor::new(note);
        self.dirty = dirty;
        self.scroll_y = 0.0;
        if !self.working_notes.iter().any(|w| w.note.id == id) {
            self.working_notes.push(WorkingNote {
                note: self.editor.note().clone(),
                dirty,
            });
        }
        self.note_bodies.insert(id, self.editor.body().to_string());
    }

    /// Create and activate a fresh blank note.
    fn new_note(&mut self) {
        let note = self
            .store
            .as_ref()
            .map(Store::create)
            .unwrap_or_else(Note::new);
        self.activate_editor(note, false);
    }

    /// Remove `id` from this window's Working set and activate the next note.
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
        if let (Some(store), Some(next_id)) = (self.store.as_ref(), next_history) {
            if let Ok(note) = store.load(next_id) {
                self.activate_editor(note, false);
                return;
            }
        }
        let note = self
            .store
            .as_ref()
            .map(Store::create)
            .unwrap_or_else(Note::new);
        self.activate_editor(note, false);
    }

    fn save_working_note(&mut self, id: NoteId) {
        if self.editor.note().id == id {
            self.save_current();
            return;
        }
        let Some(store) = self.store.as_ref() else {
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

    fn discard_working_note_draft(&mut self, id: NoteId) {
        if let Some(store) = self.store.as_ref() {
            if let Err(e) = store.discard_draft(id) {
                log::warn!("could not discard draft for {id}: {e}");
            }
        }
    }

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
        self.working_notes.retain(|w| w.note.id != id);
        if let Err(e) = store.discard_draft(id) {
            log::warn!("could not discard draft for trashed {id}: {e}");
        }
        if self.editor.note().id == id {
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
        let _ = self.with_clipboard(|c| {
            if let Err(e) = c.set_text(text) {
                log::warn!("could not copy to clipboard: {e}");
            }
        });
    }

    fn cut_selection(&mut self) {
        let had_selection = self.editor.selection().is_some();
        self.copy_selection();
        if had_selection {
            if self.editor.backspace() {
                self.note_edit();
            }
        }
    }

    fn paste_clipboard(&mut self) {
        let pasted_text: Option<String> = self
            .with_clipboard(|c| c.get_text().ok().filter(|t| !t.is_empty()))
            .flatten();
        if let Some(text) = pasted_text {
            if self.editor.insert(&text) {
                self.note_edit();
            }
        }
        // TODO: image paste (arboard::Clipboard::get_image → re-encode to
        // PNG → Store::add_media → insert Markdown reference). Deferred.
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
        if let Some((lo, hi)) = self.editor.selection() {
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
        self.find.recompute(self.editor.body());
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
            self.editor.select_range(lo, hi);
        }
    }

    fn snap_find_to_caret(&mut self) {
        let caret = self.editor.caret();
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
        self.editor.select_range(lo, hi);
        let replacement = self.find.replace.clone();
        if self.editor.backspace() {
            self.editor.insert(&replacement);
            self.note_edit();
        }
        self.find.recompute(self.editor.body());
        self.snap_find_to_caret();
    }

    fn replace_all(&mut self) {
        if !self.find.open || self.find.matches.is_empty() {
            return;
        }
        let replacement = self.find.replace.clone();
        let matches: Vec<(usize, usize)> = self.find.matches.clone();
        for (lo, hi) in matches.into_iter().rev() {
            self.editor.select_range(lo, hi);
            if self.editor.backspace() {
                self.editor.insert(&replacement);
            }
        }
        self.note_edit();
        self.find.recompute(self.editor.body());
        self.snap_find_to_caret();
    }

    /// Consume a per-frame [`Input`] snapshot: route keyboard / scroll /
    /// mouse to the Editor and chrome state. This is the single point
    /// where wisp reads weave's input.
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

        // ---- Mouse: editor click-to-caret, drag-select, scrollbar ----
        if over_editor {
            self.handle_editor_mouse(raw, shift, now);
        } else {
            // Cursor left the editor; cancel any in-flight drag-select.
            self.drag_selecting = false;
        }

        // ---- Keyboard dispatch by focus -------------------------------
        // Order matters: palette > find > context-menu(alias edit) >
        // sidebar search (loom textfield owns it) > editor.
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
            // loom's textfield consumes the keystrokes via the same input
            // snapshot; nothing for the host to do beyond what loom did.
            // Just mirror the live buffer into the search state.
            self.sidebar_search.query = self.sidebar_search_buf.as_str().to_string();
        } else if self.view == View::Editor {
            self.handle_editor_keys(raw, ctrl, shift);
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
            // Settings view: no editor keyboard; chrome handles it.
        }

        // Caret moved? Reset its blink so the bar stays visible.
        let caret = self.editor.caret();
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
    fn handle_editor_mouse(&mut self, raw: &loom::sys::loom_input, shift: bool, now: Instant) {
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

                let local_x = raw.cursor.x - sidebar_w - x_off;
                let local_y = raw.cursor.y;
                if let Some(byte) = self.editor_hit_test(local_x, local_y, page_w) {
                    match count {
                        2 => {
                            // Double-click selects the whole word. Do NOT
                            // enter drag-select mode: any tiny mouse motion
                            // between the second click and the release
                            // (sub-pixel hand jitter is unavoidable) would
                            // otherwise extend-from-anchor and shrink the
                            // selection back to just one side of the word.
                            self.editor.select_word_at(byte);
                            self.drag_selecting = false;
                        }
                        3 => {
                            // Triple-click selects the whole line, same
                            // rationale: don't let jitter shrink it.
                            self.editor.select_line_at(byte);
                            self.drag_selecting = false;
                        }
                        _ => {
                            // Single click: position the caret and enter
                            // drag-select mode so subsequent motion extends
                            // the selection from here.
                            self.drag_selecting = true;
                            if shift {
                                self.editor.set_caret_extending(byte);
                            } else {
                                self.editor.set_caret(byte);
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
        if raw.mouse_released[MouseButton::Left as usize] {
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
    fn editor_hit_test(&self, local_x: f32, local_y: f32, page_w: f32) -> Option<usize> {
        let engine = self.engine.as_ref()?;
        let theme = self.theme();
        let layout = page::Layout {
            body_px: self.settings.font_size,
            line_mult: self.settings.line_height,
            code_line_numbers: self.settings.code_line_numbers,
            show_invisibles: self.settings.show_invisibles,
        };
        Some(page::hit_test_note(
            engine,
            theme,
            self.editor.body(),
            Some(self.editor.caret()),
            &self.images,
            local_x,
            local_y,
            page_w,
            self.scroll_y,
            &layout,
        ))
    }

    /// Editor keyboard: caret moves, deletion, save / new / undo / find /
    /// palette shortcuts. The text + IME preedit are routed separately.
    fn handle_editor_keys(&mut self, raw: &loom::sys::loom_input, ctrl: bool, shift: bool) {
        for i in 0..raw.key_count as usize {
            let ke = &raw.keys[i];
            if !ke.pressed || ke.repeat {
                continue;
            }
            match ke.key {
                k if ctrl && k == 'S' as i32 => self.save_current(),
                k if ctrl && k == 'N' as i32 => self.new_note(),
                k if ctrl && k == 'P' as i32 => self.open_palette(),
                k if ctrl && k == 'F' as i32 => self.open_find(),
                k if ctrl && k == 'H' as i32 => {
                    self.open_find();
                    self.find.show_replace = true;
                }
                k if ctrl && k == 'Z' as i32 => {
                    if shift {
                        self.editor.redo();
                    } else {
                        self.editor.undo();
                    }
                }
                k if ctrl && k == 'Y' as i32 => {
                    self.editor.redo();
                }
                k if ctrl && k == 'A' as i32 => self.editor.select_all(),
                k if ctrl && k == 'C' as i32 => self.copy_selection(),
                k if ctrl && k == 'X' as i32 => self.cut_selection(),
                k if ctrl && k == 'V' as i32 => self.paste_clipboard(),
                k if k == key::ESCAPE => {
                    if self.find.open {
                        self.close_find();
                    } else if self.editor.selection().is_some() {
                        self.editor.clear_selection();
                    }
                }
                k if k == key::BACKSPACE => {
                    if ctrl {
                        if self.editor.delete_word_backward() { self.note_edit(); }
                    } else if self.editor.backspace() {
                        self.note_edit();
                    }
                }
                k if k == key::DELETE => {
                    if ctrl {
                        if self.editor.delete_word_forward() { self.note_edit(); }
                    } else if self.editor.delete_forward() {
                        self.note_edit();
                    }
                }
                k if k == key::RETURN => {
                    self.editor.newline();
                    self.note_edit();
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
                    if shift {
                        self.editor.move_up_extending();
                    } else {
                        self.editor.move_up();
                    }
                }
                k if k == key::DOWN => {
                    if shift {
                        self.editor.move_down_extending();
                    } else {
                        self.editor.move_down();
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
                    self.find.recompute(self.editor.body());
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
                            self.find.recompute(self.editor.body());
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
    let mut config = weave::Config::new("wisp")?;
    if dark {
        config = config.force_dark();
    }

    let build = {
        let app = Rc::clone(&app);
        move |frame: &mut loom::Frame, input: &Input| {
            let mut app = app.borrow_mut();
            app.consume_input(input);

            // Snapshot the per-frame state chrome needs. Borrowed mutably
            // inside the chrome::ChromeState, then actions are applied
            // after the build.
            let working_rows = app.working_note_rows();
            let history_rows = app.notes.clone();
            let trash_rows = app.trash_notes.clone();
            let save_state = if app.store.is_none() {
                SaveState::InMemory
            } else if app.dirty {
                SaveState::Modified
            } else {
                SaveState::Saved
            };
            let (words, chars) = count_words_and_chars(app.editor.body());
            let working_current = Some(app.editor.note().id);
            let data_dir = app.data_dir.clone();
            let display_size = app.display_size;
            // Copy out the notice strings so we don't hold an immutable
            // borrow of `app` across the chrome build (which needs &mut).
            let notice: Option<String> =
                app.save_error.clone().or_else(|| app.store_warning.clone());

            let mut actions: Vec<Action> = Vec::new();
            let mut cursor_over_text = false;
            {
                let app_ref = &mut *app;
                let view = &mut app_ref.view;
                // Settings edits target the in-progress draft while the
                // settings page is open; otherwise the snapshot edits flow
                // back into the live settings.
                let mut settings_live = app_ref.settings;
                let settings: &mut Settings = if app_ref.settings_draft.is_some() {
                    app_ref.settings_draft.as_mut().unwrap()
                } else {
                    // No draft: borrow the live settings as the working copy.
                    // ChromeState borrows `&mut Settings`, so we give it a
                    // mutable borrow into the (copied) `settings_live` and
                    // write the result back after the build.
                    &mut settings_live
                };
                let sidebar_search = &mut app_ref.sidebar_search;
                let sidebar_search_buf = &mut app_ref.sidebar_search_buf;
                let palette = &mut app_ref.palette;
                let find = &mut app_ref.find;
                let context_menu = &mut app_ref.context_menu;
                let confirm_close = &mut app_ref.confirm_close;
                let note_bodies = &app_ref.note_bodies;
                let mut st = chrome::ChromeState {
                    view,
                    expanded: app_ref.sidebar_expanded,
                    settings,
                    working_notes: &working_rows,
                    history_notes: &history_rows,
                    trash_notes: &trash_rows,
                    note_bodies,
                    working_current,
                    history_current: working_current,
                    data_dir: &data_dir,
                    display_size,
                    save_state,
                    notice: notice.as_deref(),
                    word_count: words,
                    char_count: chars,
                    palette,
                    sidebar_search,
                    sidebar_search_buf,
                    context_menu,
                    confirm_close,
                    find,
                    actions: &mut actions,
                    cursor_over_text_input: &mut cursor_over_text,
                };
                chrome::build(frame, &mut st);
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

            // Pick the cursor the compositor should show next frame. wisp
            // wants an I-beam over the editor's text area (matching the
            // editing affordance) and over loom's textfields; everything
            // else is the default arrow. weave owns the actual cursor
            // surface — wisp just tells it which themed cursor to load.
            let cursor = if app.view == View::Editor
                && !app.palette.open
                && !app.find.open
                && !cursor_over_text
                && app.cursor.0 >= chrome::sidebar_width(app.sidebar_expanded)
            {
                // Over the editor page (and no chrome textfield owns
                // focus): I-beam.
                weave::Cursor::Text
            } else if cursor_over_text {
                // loom flagged a textfield under the cursor in this build.
                weave::Cursor::Text
            } else {
                weave::Cursor::Default
            };
            weave::set_cursor(cursor);
        }
    };

    let paint = {
        let app = Rc::clone(&app);
        move |host: weave::PaintHost| {
            let mut app = app.borrow_mut();
            // Only paint the page in the editor view; the chrome owns the
            // surface in Settings (and weave clears to theme bg anyway).
            if app.view != View::Editor {
                return;
            }
            let theme = app.theme();
            let sidebar_w = chrome::sidebar_width(app.sidebar_expanded);
            let (w, h) = app.display_size;
            let full_w = (w - sidebar_w).max(1.0);
            let (page_w, x_off) = app.editor_column(full_w);
            let scroll_y = app.scroll_y;
            let body = app.editor.body().to_string();
            let caret = if app.palette.open || app.find.open {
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
            // The device-pixel ratio weave reports (Wayland buffer_scale).
            // We apply it to both the canvas CTM (so logical→device maps
            // correctly for the page geometry) and the text engine (so
            // glyphs rasterise at the device resolution, not blurry-half).
            // loom applies the same scale to its chrome internally; we
            // must not also scale the chrome portion.
            let scale = host.scale().max(0.1);

            // Lazily create the TextEngine once, borrowing weave's device.
            // wisp must NOT open its own flux::Device — two devices in one
            // process is unsupported and crashes (the original weave port
            // hit this segfault; see ADR-0007).
            if app.engine.is_none() {
                let device_ptr = host.device() as *mut flux::sys::flux_device;
                let device = BorrowedDevice(device_ptr);
                let borrowed_device = unsafe { device.as_flux_device() };
                match TextEngine::new(&*borrowed_device) {
                    Ok(e) => app.engine = Some(e),
                    Err(e) => {
                        log::error!("TextEngine init failed: {e}");
                        return;
                    }
                }
            }

            // Pre-load any newly-referenced images before drawing. The
            // block parse is memoized on the body so a redraw without body
            // changes (mouse moves, hover) doesn't re-parse. Without this
            // step, page::paint_note's `images` lookups all miss and image
            // blocks draw as alt-text only.
            //
            // Done before borrowing `engine` (which would otherwise lock
            // `app` immutably for the rest of the closure).
            let body_changed = app.parsed_for_body != body;
            if body_changed {
                app.parsed_for_body = body.clone();
                app.parsed_blocks = wisp_core::parse(&app.parsed_for_body);
            }
            if app.store.is_some() {
                let device_ptr = host.device() as *mut flux::sys::flux_device;
                let device = BorrowedDevice(device_ptr);
                let borrowed_device = unsafe { device.as_flux_device() };
                // Snapshot the image refs so we don't hold an immutable
                // borrow of `app.parsed_blocks` across the `&mut app.images`
                // upload call.
                let image_refs: Vec<String> = app
                    .parsed_blocks
                    .iter()
                    .filter_map(|b| match b {
                        wisp_core::Block::Image { src, .. } => Some(src.clone()),
                        _ => None,
                    })
                    .collect();
                for src in &image_refs {
                    if app.images.contains(src) {
                        continue;
                    }
                    let bytes_opt: Option<Vec<u8>> =
                        app.store.as_ref().and_then(|s| s.read_media(src).ok());
                    if let Some(bytes) = bytes_opt {
                        let _ = app.images.load(&*borrowed_device, src, &bytes);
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
                let metrics = page::paint_note(
                    &*canvas_handle,
                    engine,
                    theme,
                    &body,
                    caret,
                    selection,
                    preedit,
                    &find_highlights,
                    images,
                    page_w,
                    scroll_y,
                    &layout,
                    app.caret_visible,
                );

                canvas.restore(); // drop page-centring; keep scale + sidebar

                // Cache metrics + scrollbar geometry so the mouse handler
                // can hit-test next frame. Also clamp scroll_y to the new
                // max — without this, deleting content while scrolled
                // down leaves scroll_y past the new bottom, which makes
                // the next frame's wheel handler add to an out-of-range
                // value and pushes the scrollbar thumb off-track.
                app.content_height = metrics.content_height;
                app.viewport_height = viewport_h;
                let max_scroll = (metrics.content_height + page::MARGIN - viewport_h).max(0.0);
                app.scroll_y = app.scroll_y.clamp(0.0, max_scroll);
                app.scroll_thumb = paint_scrollbar(
                    &*canvas_handle,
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

    weave::Application::run(config, build, Some(paint))?;
    Ok(())
}

/// Helpers /////////////////////////////////////////////////////////////

/// A borrowed `flux_canvas*` that weave hands to the paint closure. wisp
/// does not own this canvas (weave does), so this is a private newtype
/// with a small adapter rather than a re-export of `flux::Canvas`.
struct BorrowedCanvas(*mut flux::sys::flux_canvas);

impl BorrowedCanvas {
    /// Fabricate a temporary `flux::Canvas` from the borrowed pointer,
    /// wrapped in `ManuallyDrop` so the temporary never destroys weave's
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

/// A borrowed `flux_device*` that weave hands to the paint closure.
/// Sound as long as the `BorrowedDevice` is alive — weave keeps the
/// device alive for the whole `Application::run`.
struct BorrowedDevice(*mut flux::sys::flux_device);

impl BorrowedDevice {
    /// Fabricate a temporary `&flux::Device` reference from the borrowed
    /// pointer. `flux::Device` is an RAII handle whose Drop impl calls
    /// `flux_device_release` — to keep the borrow sound, we wrap it in
    /// `ManuallyDrop` so the temporary never releases the underlying
    /// refcount (weave owns it).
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

//! The app chrome — a VS Code-style collapsible sidebar and a settings page —
//! built with loom (immediate mode) on top of the same flux canvas the
//! editor paints into.
//!
//! loom owns the sidebar (an always-visible activity strip plus a note-list
//! panel toggled from the notes icon) and the settings page; wisp's own page
//! painter draws the document into the region to the right (see
//! [`crate::page`]). The split is by fixed widths so the app knows the editor's
//! origin without querying loom's layout: [`sidebar_width`].

use loom::{Align, Color, Frame, Icon, LayoutOpts, OverlayOpts, Rect, TextBuf, Theme};

use std::collections::HashMap;

use wisp_core::settings::{MAX_LINE_HEIGHT, MAX_PAGE_WIDTH, MIN_LINE_HEIGHT, MIN_PAGE_WIDTH};
use wisp_core::{FontFamily, NoteId, Settings, StartupMode, ThemeMode};

use crate::page::Highlight;

/// Width of the always-visible activity strip, logical pixels.
pub const STRIP_W: f32 = 48.0;
/// Width of the note-list panel shown when the sidebar is expanded.
pub const PANEL_W: f32 = 232.0;
/// Height of the bottom status bar in the editor view. The editor's
/// viewport is shortened by this so the bar never overlaps the page.
///
/// loom labels currently paint with the theme's built-in 8px text inset,
/// so this must be tall enough for 11px status text plus that inset.
pub const STATUS_BAR_H: f32 = 30.0;
const PANEL_PAD: f32 = 12.0;
const PANEL_ROW_GAP: f32 = 6.0;
const PANEL_GROUP_GAP: f32 = 10.0;
const PANEL_TITLE_H: f32 = 44.0;
const SEARCH_FIELD_W: f32 = 168.0;
const NOTE_ROW_INDENT: f32 = 14.0;
const NOTE_ROW_W: f32 = PANEL_W - PANEL_PAD * 2.0 - NOTE_ROW_INDENT;

/// Settings form layout, logical px.
const SETTINGS_PAD: f32 = 20.0;
const SETTINGS_GAP: f32 = 8.0;
/// Extra breathing room between labelled sections (on top of `SETTINGS_GAP`).
const SETTINGS_SECTION_GAP: f32 = 16.0;
/// Size of the small caption label sitting just above each settings control.
const SETTINGS_CAPTION_SIZE: f32 = 12.0;
/// Font sizes offered in the body-text dropdown, logical px. Kept within the
/// [`MIN_FONT_SIZE`]..[`MAX_FONT_SIZE`] clamping range.
const FONT_SIZES: [f32; 11] = [
    12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 20.0, 22.0, 24.0, 28.0,
];
/// Indent widths offered in the tab-width dropdown, spaces. The conventional
/// editor presets (2, 4, 8); a slider over 1–8 gave imprecise odd values.
const TAB_WIDTHS: [f32; 3] = [2.0, 4.0, 8.0];

#[derive(Debug, Clone, Copy)]
struct ChromeSurfaces {
    strip: Color,
    panel: Color,
}

/// How the editor's state reads in the status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SaveState {
    /// Note matches the saved body (or it's a brand-new empty note).
    #[default]
    Saved,
    /// Note has unsaved edits.
    Modified,
    /// No store on this run — edits live in memory only and won't persist.
    InMemory,
}

impl SaveState {
    fn label(self) -> &'static str {
        match self {
            SaveState::Saved => "Saved",
            SaveState::Modified => "• Modified",
            SaveState::InMemory => "In memory (no store)",
        }
    }
}

/// Which screen the main region shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Editor,
    Settings,
}

/// Logical x where the editor/content region begins, for the given sidebar
/// state. The strip is always present; the panel only when expanded.
pub fn sidebar_width(expanded: bool) -> f32 {
    STRIP_W + if expanded { PANEL_W } else { 0.0 }
}

/// Theme tokens for the app chrome. Keep roundedness here so wisp can tune the
/// UI shape without editing individual widgets.
pub fn chrome_theme(dark: bool) -> Theme {
    let theme = if dark { Theme::dark() } else { Theme::light() };
    theme
        .with_corner_radius(4.0)
        .with_border_width(1.0)
        // Calm active state for the activity strip: drop the accent bar and
        // accent-tinted glyph, keep only the background tint. The strip
        // reads as a quiet flat column instead of a row of accent marks.
        .with_active_indicator_width(0.0)
}

fn chrome_surfaces(theme: Theme) -> ChromeSurfaces {
    // Keep the sidebar surfaces close enough that the strip and panel read as
    // one piece of chrome, while the strip remains identifiable by the icon
    // column. Stronger deltas create a visible gutter between the two columns.
    let bg = theme.bg();
    let (panel_delta, strip_delta) = if theme.is_dark() { (-4, -8) } else { (4, -3) };
    let panel = shift_color(bg, panel_delta);
    let strip = shift_color(bg, strip_delta);
    ChromeSurfaces { strip, panel }
}

fn shift_color(color: Color, delta: i16) -> Color {
    let (r, g, b, a) = color.components();
    let shift = |v: u8| (v as i16 + delta).clamp(0, 255) as u8;
    Color::rgba(shift(r), shift(g), shift(b), a)
}

/// A request from the chrome to be applied by the app after the frame (kept
/// out of the build closure so it doesn't need the store/editor). The chrome
/// owns the overlay's open/close lifecycle (via [`Frame::overlay_open`] /
/// [`Frame::overlay_close`]); these actions are the semantic consequences.
pub enum Action {
    OpenNote(NoteId),
    ToggleSidebar,
    /// Remove `id` from this window's Working set.
    CloseWorkingNote(NoteId),
    /// Confirm-dialog result: save `id` then close it from Working.
    ConfirmCloseSave(NoteId),
    /// Confirm-dialog result: close `id` from Working without saving
    /// (discards the in-memory edits and any crash-recovery draft).
    ConfirmCloseDiscard(NoteId),
    /// Confirm-dialog result: dismiss the dialog, keep the note open.
    ConfirmCloseCancel,
    /// Move `id` from active notes into the store trash.
    TrashNote(NoteId),
    /// Find bar: advance to the next match.
    FindNext,
    /// Find bar: advance to the previous match.
    FindPrevious,
    /// Find bar: replace the focused match with the current `replace` text.
    ReplaceOne,
    /// Find bar: replace every match with the current `replace` text.
    ReplaceAll,
    /// Settings page: commit the in-progress draft to live settings + disk,
    /// then leave the page.
    SettingsSave,
    /// Settings page: discard the draft (revert to the saved values) and
    /// leave the page.
    SettingsCancel,
    /// Settings page: reset the draft to `Settings::default()` without
    /// leaving the page (Save/Cancel still decide whether it sticks).
    SettingsReset,
}

/// One note row rendered by the sidebar. `alias` overrides `title` when shown.
pub struct NoteRow {
    pub id: NoteId,
    pub title: String,
    pub alias: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarRowSource {
    Working,
    History,
}

impl NoteRow {
    /// The text the sidebar should render: alias if set, otherwise title.
    pub fn display_title(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.title)
    }
}

/// Note-search palette state. Lives on `ChromeState` so the build closure can
/// paint it as a loom overlay without poking the store itself.
pub struct PaletteState {
    pub open: bool,
    pub query: String,
    /// Filtered search results, most-recently-modified first.
    pub results: Vec<NoteRow>,
    /// 0-based index of the highlighted row.
    pub selected: i32,
}

impl PaletteState {
    pub fn new() -> Self {
        PaletteState {
            open: false,
            query: String::new(),
            results: Vec::new(),
            selected: 0,
        }
    }
}

impl Default for PaletteState {
    fn default() -> Self {
        Self::new()
    }
}

/// Sidebar quick-filter state. Toggled from a search icon in the panel
/// header; while open the host routes printable keystrokes (and Backspace)
/// into `query`, and chrome filters the Working/History lists by it.
/// Distinct from [`PaletteState`] (a Ctrl+P modal over all notes) — this
/// one stays inline in the sidebar and only narrows the rows already shown.
pub struct SidebarSearch {
    pub open: bool,
    pub query: String,
    focused: bool,
}

impl SidebarSearch {
    pub fn new() -> Self {
        SidebarSearch {
            open: false,
            query: String::new(),
            focused: false,
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.focused = false;
    }

    pub fn focus(&mut self) {
        self.focused = true;
    }

    #[allow(dead_code)]
    pub fn blur(&mut self) {
        self.focused = false;
    }
}

#[allow(dead_code)]
impl SidebarSearch {
    pub fn is_focused(&self) -> bool {
        self.focused
    }
}

impl Default for SidebarSearch {
    fn default() -> Self {
        Self::new()
    }
}

/// Case-insensitive substring test used by the sidebar filter. An empty
/// (or whitespace-only) query matches everything so the unfiltered list
/// renders unchanged when the field is open but untouched.
fn matches_query(title: &str, query: &str) -> bool {
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    title.to_lowercase().contains(&q.to_lowercase())
}

#[cfg(test)]
mod sidebar_search_tests {
    use super::*;

    #[test]
    fn empty_query_matches_everything() {
        assert!(matches_query("Anything", ""));
        assert!(matches_query("Anything", "   "));
        assert!(matches_query("", ""));
    }

    #[test]
    fn match_is_case_insensitive_substring() {
        assert!(matches_query("Meeting Notes", "meet"));
        assert!(matches_query("Meeting Notes", "NOTES"));
        assert!(matches_query("README.md", "readme"));
    }

    #[test]
    fn non_matching_query_excludes() {
        assert!(!matches_query("Meeting Notes", "xyz"));
        assert!(!matches_query("", "foo"));
    }

    #[test]
    fn close_resets_state() {
        let mut s = SidebarSearch::new();
        s.open = true;
        s.query = "abc".into();
        s.close();
        assert!(!s.open);
        assert!(s.query.is_empty());
        assert!(!s.is_focused());
    }

    #[test]
    fn focus_and_blur_are_independent_from_open() {
        let mut s = SidebarSearch::new();
        s.open = true;
        assert!(!s.is_focused());
        s.focus();
        assert!(s.is_focused());
        s.blur();
        assert!(s.open);
        assert!(!s.is_focused());
    }
}

/// Right-click context menu for a sidebar note row.
///
/// State machine:
/// - **closed**: `target` is `None`, no menu shown.
/// - **menu**:   `target` is `Some(_)` and `editing` is false; the overlay
///   shows Alias / Trash.
/// - **editing**: `editing` is true; the targeted sidebar row shows an inline
///   alias editor bound to `buf`, pre-filled with the existing alias (or the
///   derived title as a starting point).
///
/// The host ([`crate::window::App`]) owns keyboard input while `editing`:
/// printable characters extend `buf`, `Backspace` pops, `Enter` commits
/// the alias through the host and closes the editor, `Escape` cancels.
pub struct ContextMenuState {
    /// The note the menu targets. `None` ⇒ menu closed.
    pub target: Option<NoteId>,
    /// Anchor rect (last-frame geometry of the right-clicked row), in UI
    /// logical pixels. Used to position the overlay.
    pub anchor: Rect,
    /// When `true`, the menu shows the alias text editor instead of the
    /// action list.
    pub editing: bool,
    /// The in-progress alias text. Owned by the host because keystrokes are
    /// dispatched there (matching how the palette handles its query).
    pub buf: String,
    /// Active IME pre-edit while the inline alias editor owns text input.
    pub preedit: String,
    /// Optional byte range of the IME caret within `preedit`.
    pub preedit_caret: Option<(usize, usize)>,
    /// Which sidebar group supplied `target`, used to show group-specific
    /// menu entries such as Working's Close action.
    pub source: Option<SidebarRowSource>,
    /// Set by widgets that want the overlay closed this frame. The actual
    /// `overlay_close` call must happen in `build_context_menu` (the same
    /// scope that opens/renders the overlay) so the hashed overlay id matches.
    pub close_overlay: bool,
    /// Set when a sidebar row right-click has requested a fresh overlay open.
    /// This distinguishes a deliberate open from loom's click-outside
    /// dismissal, which otherwise leaves `target` set until chrome resyncs.
    pub open_overlay: bool,
}

impl ContextMenuState {
    pub fn new() -> Self {
        ContextMenuState {
            target: None,
            anchor: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            editing: false,
            buf: String::new(),
            preedit: String::new(),
            preedit_caret: None,
            source: None,
            close_overlay: false,
            open_overlay: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.target.is_some() && !self.editing
    }

    pub fn is_editing(&self) -> bool {
        self.target.is_some() && self.editing
    }

    #[allow(dead_code)]
    pub fn is_composing(&self) -> bool {
        self.is_editing() && !self.preedit.is_empty()
    }

    /// Open the menu for `id`, anchored at `rect`, in action-list mode.
    pub fn open(&mut self, id: NoteId, rect: Rect, source: SidebarRowSource) {
        self.target = Some(id);
        self.anchor = rect;
        self.editing = false;
        self.buf.clear();
        self.preedit.clear();
        self.preedit_caret = None;
        self.source = Some(source);
        self.open_overlay = true;
    }

    /// Tear down everything (after Trash, click-outside, or Escape-while-
    /// not-editing).
    pub fn close(&mut self) {
        self.target = None;
        self.editing = false;
        self.buf.clear();
        self.preedit.clear();
        self.preedit_caret = None;
        self.source = None;
        self.close_overlay = false;
        self.open_overlay = false;
    }

    /// Switch to alias-editing mode, pre-filling the buffer with `initial`
    /// (typically the existing alias or the derived title).
    pub fn begin_editing(&mut self, initial: &str) {
        self.editing = true;
        self.buf.clear();
        self.buf.push_str(initial);
        self.preedit.clear();
        self.preedit_caret = None;
        self.close_overlay = true;
    }

    #[allow(dead_code)]
    pub fn set_preedit(&mut self, text: String, caret: Option<(usize, usize)>) {
        self.preedit = text;
        self.preedit_caret = caret;
    }

    #[allow(dead_code)]
    pub fn clear_preedit(&mut self) {
        self.preedit.clear();
        self.preedit_caret = None;
    }

    #[allow(dead_code)]
    pub fn commit_preedit(&mut self, text: &str) {
        self.buf.push_str(text);
        self.clear_preedit();
    }
}

impl Default for ContextMenuState {
    fn default() -> Self {
        Self::new()
    }
}

/// "Save changes before closing?" confirm dialog state. Rendered by chrome as
/// a centred modal overlay ([`build_confirm_dialog`]); the host opens it from
/// `apply_action(CloseWorkingNote)` when the targeted Working note is dirty.
///
/// The dialog is a true modal: the overlay layer is sized to the whole window
/// (see `build_confirm_dialog`) so loom eclipses all base widgets and there
/// is no click-outside dismissal — the user must pick a button (or press Esc,
/// handled by the host, which cancels).
pub struct ConfirmCloseState {
    /// `Some(id)` while the dialog is asking what to do with note `id`.
    pub pending_id: Option<NoteId>,
    /// Display title of the pending note, shown in the message. Captured when
    /// the dialog opens so chrome doesn't need to look it up.
    pub title: String,
    /// Set when the host opens the dialog; chrome consumes it to call
    /// `overlay_open` from the same scope that renders the overlay (so the
    /// hashed overlay id matches — same model as [`ContextMenuState`]).
    pub open_overlay: bool,
    /// Set by a dialog button to tear the overlay down this frame.
    pub close_overlay: bool,
}

impl ConfirmCloseState {
    pub fn new() -> Self {
        ConfirmCloseState {
            pending_id: None,
            title: String::new(),
            open_overlay: false,
            close_overlay: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.pending_id.is_some()
    }

    /// Open the dialog for `id` (showing `title` in the message).
    pub fn open(&mut self, id: NoteId, title: String) {
        self.pending_id = Some(id);
        self.title = title;
        self.open_overlay = true;
        self.close_overlay = false;
    }

    /// Clear all state (after a choice is made or the host cancels).
    pub fn close(&mut self) {
        self.pending_id = None;
        self.title.clear();
        self.open_overlay = false;
        self.close_overlay = false;
    }
}

impl Default for ConfirmCloseState {
    fn default() -> Self {
        Self::new()
    }
}

/// In-note find/replace state. Owned by the host (which routes keyboard
/// input and computes matches against the editor body) and rendered by
/// chrome as an inline panel at the top of the main region.
///
/// `matches` holds byte ranges against the *current* editor body — the host
/// recomputes them whenever the query or the body changes. `current` is the
/// 0-based index into `matches` of the focused match (the one Enter jumps
/// to); clamped to `matches.len() - 1`.
pub struct FindState {
    pub open: bool,
    pub query: String,
    pub replace: String,
    /// Whether the replace row is visible. Toggled from the UI (the `≡`
    /// button) or by `Ctrl+H`.
    pub show_replace: bool,
    /// Byte ranges of matches in the editor body.
    pub matches: Vec<(usize, usize)>,
    /// Index of the focused match. -1 when there are no matches.
    pub current: i32,
}

/// Which field a keystroke should target while the find bar is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindField {
    Query,
    Replace,
}

impl FindState {
    pub fn new() -> Self {
        FindState {
            open: false,
            query: String::new(),
            replace: String::new(),
            show_replace: false,
            matches: Vec::new(),
            current: -1,
        }
    }

    pub fn open(&mut self) {
        self.open = true;
        // Don't clear query: typical flow is Ctrl+F → glance → Escape →
        // Ctrl+F again to refine; preserving the last query is friendlier.
        self.matches.clear();
        self.current = -1;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.matches.clear();
        self.current = -1;
    }

    /// Recompute matches for `body` using the current `query`. Case-
    /// insensitive, plain substring (no regex). The focused index is
    /// clamped into range so the user doesn't lose their rough position
    /// across edits to the body.
    pub fn recompute(&mut self, body: &str) {
        let needle = self.query.trim().to_lowercase();
        if needle.is_empty() {
            self.matches.clear();
            self.current = -1;
            return;
        }
        let mut new_matches = Vec::new();
        let body_lower = body.to_lowercase();
        let mut from = 0;
        while let Some(idx) = body_lower[from..].find(&needle) {
            let lo = from + idx;
            let hi = lo + needle.len();
            new_matches.push((lo, hi));
            from = hi;
        }
        let max = (new_matches.len() as i32 - 1).max(0);
        if self.current > max {
            self.current = if new_matches.is_empty() { -1 } else { 0 };
        }
        self.matches = new_matches;
        if self.matches.is_empty() {
            self.current = -1;
        } else if self.current < 0 {
            self.current = 0;
        }
    }

    /// Cycle to the next match (wraps). Returns the new focused range, if
    /// any. No-op when there are no matches.
    pub fn next(&mut self) -> Option<(usize, usize)> {
        if self.matches.is_empty() {
            return None;
        }
        let n = self.matches.len() as i32;
        self.current = (self.current + 1).rem_euclid(n);
        self.matches.get(self.current as usize).copied()
    }

    /// Cycle to the previous match (wraps).
    pub fn previous(&mut self) -> Option<(usize, usize)> {
        if self.matches.is_empty() {
            return None;
        }
        let n = self.matches.len() as i32;
        // rem_euclid handles the initial `-1 → n-1` jump.
        self.current = (self.current - 1).rem_euclid(n);
        self.matches.get(self.current as usize).copied()
    }

    /// Build the highlight list for the page painter. The focused match is
    /// painted in a stronger accent so the user sees where Enter will land.
    pub fn highlights_for(&self, theme: wisp_render::Theme) -> Vec<Highlight> {
        let normal = theme.accent.with_alpha(60).to_flux();
        let focused = theme.accent.with_alpha(160).to_flux();
        self.matches
            .iter()
            .enumerate()
            .map(|(i, &(lo, hi))| Highlight {
                lo,
                hi,
                color: if i as i32 == self.current {
                    focused
                } else {
                    normal
                },
            })
            .collect()
    }

    /// `current + 1` for display (`0` shown as `-` when no matches).
    pub fn display_current(&self) -> String {
        if self.matches.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.current.max(0) + 1, self.matches.len())
        }
    }
}

impl Default for FindState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod find_tests {
    use super::*;

    fn state_with(query: &str) -> FindState {
        let mut s = FindState::new();
        s.query = query.to_string();
        s
    }

    #[test]
    fn recompute_finds_case_insensitive_substrings() {
        let mut s = state_with("the");
        s.recompute("The cat then sat on THE mat.");
        // "The", "the" (inside "then"), "THE" = 3 matches.
        assert_eq!(s.matches.len(), 3);
        assert_eq!(s.current, 0);
    }

    #[test]
    fn empty_query_clears_matches() {
        let mut s = state_with("the");
        s.recompute("the the the");
        assert_eq!(s.matches.len(), 3);
        s.query.clear();
        s.recompute("the the the");
        assert!(s.matches.is_empty());
        assert_eq!(s.current, -1);
    }

    #[test]
    fn next_and_previous_wrap_around() {
        let mut s = state_with("a");
        s.recompute("a a a");
        assert_eq!(s.matches.len(), 3);
        // Each next advances and wraps.
        assert_eq!(s.next(), Some(s.matches[1]));
        assert_eq!(s.next(), Some(s.matches[2]));
        assert_eq!(s.next(), Some(s.matches[0]));
        // Previous goes backwards.
        assert_eq!(s.previous(), Some(s.matches[2]));
        assert_eq!(s.previous(), Some(s.matches[1]));
    }

    #[test]
    fn next_on_empty_is_noop() {
        let mut s = state_with("zzz");
        s.recompute("hello world");
        assert!(s.matches.is_empty());
        assert!(s.next().is_none());
        assert!(s.previous().is_none());
    }

    #[test]
    fn display_current_handles_zero_matches() {
        let mut s = state_with("zzz");
        s.recompute("hello");
        assert_eq!(s.display_current(), "0/0");
        s.query = "l".into();
        s.recompute("hello");
        assert_eq!(s.display_current(), "1/2");
    }

    #[test]
    fn recompute_clamps_current_into_range() {
        let mut s = state_with("a");
        s.recompute("a a a a a");
        s.current = 4; // last of 5
        s.recompute("a a"); // now only 2 — should clamp to 0 (out of range).
        assert_eq!(s.current, 0);
    }
}

/// Everything the chrome reads or mutates for one frame.
pub struct ChromeState<'a> {
    pub view: &'a mut View,
    pub expanded: bool,
    pub settings: &'a mut Settings,
    pub working_notes: &'a [NoteRow],
    pub history_notes: &'a [(NoteId, String)],
    pub trash_notes: &'a [(NoteId, String)],
    /// Note bodies keyed by id, for full-text sidebar search (title/alias is
    /// matched separately via the row). Covers Working and History notes; the
    /// host keeps it fresh (current note on every edit, history on load).
    pub note_bodies: &'a HashMap<NoteId, String>,
    /// Dirty note currently open in the editor, highlighted in Working.
    pub working_current: Option<NoteId>,
    /// Saved note currently open in the editor, highlighted in History.
    pub history_current: Option<NoteId>,
    pub data_dir: &'a str,
    /// Current window logical size `(w, h)` — used to anchor overlays
    /// (menus) to window corners when no widget rect is available.
    pub display_size: (f32, f32),
    /// Editor state surfaced in the status bar. Computed by the host from
    /// the live editor + store.
    pub save_state: SaveState,
    /// Transient warning surfaced prominently in the status bar — e.g. a save
    /// failure (disk full, permission denied) or that the store couldn't be
    /// opened and edits live in memory only. `None` when there's nothing to
    /// flag. The host drives its lifecycle (set on error, cleared on success).
    pub notice: Option<&'a str>,
    /// Word count of the current editor body, surfaced in the status bar.
    pub word_count: usize,
    /// Character count of the current editor body (excluding the trailing
    /// newline), surfaced in the status bar.
    pub char_count: usize,
    pub palette: &'a mut PaletteState,
    pub sidebar_search: &'a mut SidebarSearch,
    /// Persistent edit buffer for the sidebar search field. loom's
    /// textfield owns the cursor/selection and edits this in place across
    /// frames; the host feeds keystrokes/IME via the per-frame `Input`.
    pub sidebar_search_buf: &'a mut TextBuf,
    pub context_menu: &'a mut ContextMenuState,
    pub confirm_close: &'a mut ConfirmCloseState,
    pub find: &'a mut FindState,
    pub actions: &'a mut Vec<Action>,
    /// Output: set to `true` by the build when the cursor is over a
    /// text-input widget (the search field) so the host can show a text
    /// (I-beam) cursor instead of the default arrow. The host zeroes it
    /// before each build; chrome only ever ORs into it.
    pub cursor_over_text_input: &'a mut bool,
}

/// Build one frame of chrome: activity strip, optional note-list panel, and the
/// main region (settings page, or empty so wisp paints the editor there).
pub fn build(f: &mut Frame, st: &mut ChromeState<'_>) {
    let surfaces = chrome_surfaces(f.theme());

    // The implicit root is a column, so grow the chrome row to the full window
    // height; otherwise it collapses to its content and the strip can't reach
    // the bottom edge (where the settings gear lives).
    f.flex(1.0);
    f.row(|f| {
        // --- activity strip (always visible) -------------------------------
        // The strip icons act as tabs for the sidebar panel: FileText opens
        // the notes list (Working/History), Search opens the quick-filter
        // view. Clicking the active tab collapses the panel; clicking the
        // inactive one switches the view in place. Settings is separate —
        // it swaps the main region and has no panel of its own, so entering
        // it also collapses any open panel.
        let panel_search = *st.view == View::Editor && st.sidebar_search.open;
        let panel_notes = *st.view == View::Editor && !st.sidebar_search.open;
        f.size_next(STRIP_W, 0.0);
        f.column_ex(
            &LayoutOpts {
                bg: surfaces.strip,
                ..Default::default()
            },
            |f| {
                f.size_next(STRIP_W, STRIP_W);
                if f.icon_button_active(Icon::FileText, panel_notes) {
                    if *st.view != View::Editor {
                        *st.view = View::Editor;
                        st.sidebar_search.close();
                        if !st.expanded {
                            st.actions.push(Action::ToggleSidebar);
                        }
                    } else if !st.expanded {
                        st.actions.push(Action::ToggleSidebar);
                        st.sidebar_search.close();
                    } else if st.sidebar_search.open {
                        // Switching from Search view to Notes view, panel stays.
                        st.sidebar_search.close();
                    } else {
                        // Already in Notes view → collapse.
                        st.actions.push(Action::ToggleSidebar);
                    }
                }
                f.size_next(STRIP_W, STRIP_W);
                if f.icon_button_active(Icon::Search, panel_search) {
                    if *st.view != View::Editor {
                        *st.view = View::Editor;
                        st.sidebar_search.open = true;
                        st.sidebar_search.focus();
                        if !st.expanded {
                            st.actions.push(Action::ToggleSidebar);
                        }
                    } else if !st.expanded {
                        st.actions.push(Action::ToggleSidebar);
                        st.sidebar_search.open = true;
                        st.sidebar_search.focus();
                    } else if !st.sidebar_search.open {
                        // Switch from Notes view to Search view, panel stays.
                        st.sidebar_search.open = true;
                        st.sidebar_search.focus();
                    } else {
                        // Already in Search view → collapse (and reset filter).
                        st.actions.push(Action::ToggleSidebar);
                        st.sidebar_search.close();
                    }
                }
                f.spacer(6.0);
                // Push the settings gear to the bottom of the strip.
                f.flex(1.0);
                f.spacer(0.0);
                f.size_next(STRIP_W, STRIP_W);
                if f.icon_button_active(Icon::Settings, *st.view == View::Settings) {
                    // Settings replaces the main region; it has no sidebar
                    // panel of its own. Collapse any open panel so the
                    // notes/search list doesn't sit next to the settings
                    // page. Leaving Settings via FileText/Search re-expands
                    // the panel (see those handlers above).
                    if *st.view != View::Settings {
                        *st.view = View::Settings;
                        if st.expanded {
                            st.actions.push(Action::ToggleSidebar);
                        }
                    }
                }
            },
        );

        // --- sidebar panel (collapsible) ----------------------------------
        // Two mutually-exclusive views share the panel: the notes list
        // (FileText tab) and the quick-filter results (Search tab). The
        // strip owns the switch; the panel just renders whichever view is
        // active. When the panel is collapsed `sidebar_search` is closed
        // (the host resets it on collapse), so re-expanding always lands in
        // the notes view unless the user clicks Search.
        if st.expanded {
            f.size_next(PANEL_W, 0.0);
            f.column_ex(
                &LayoutOpts {
                    bg: surfaces.panel,
                    ..Default::default()
                },
                |f| {
                    if st.sidebar_search.open && *st.view == View::Editor {
                        build_search_panel(f, st);
                    } else {
                        build_notes_panel(f, st);
                    }
                },
            );
        }

        // --- main region ---------------------------------------------------
        f.flex(1.0);
        f.column(|f| {
            if st.palette.open {
                build_palette(f, st);
                f.separator();
            }
            if st.find.open {
                build_find_bar(f, st);
                f.separator();
            }
            if *st.view == View::Settings {
                settings_page(f, st);
            }
            // View::Editor: the page painter draws here. The area below is
            // reserved by the status bar so the painter's viewport is
            // shortened by [`STATUS_BAR_H`] (see `App::redraw`).
            f.flex(1.0);
            f.spacer(0.0);
            // Status bar pinned to the bottom of the main region. Only
            // relevant in the editor view, but harmless elsewhere.
            build_status_bar(f, st);
        });

        // --- context menu overlay (drawn last so it sits on top) -----------
        // `build_context_menu` gates itself on `overlay_is_open`, so calling
        // it unconditionally lets it resync chrome state when loom
        // auto-dismissed the overlay (click-outside).
        build_context_menu(f, st);

        // --- confirm dialog (modal, above the context menu) ---------------
        // Only open while the host is asking what to do with a dirty Working
        // note the user tried to close. Gates itself like the context menu.
        build_confirm_dialog(f, st);
    });
}

/// The notes-list view of the sidebar panel — the FileText tab.
fn build_notes_panel(f: &mut Frame, st: &mut ChromeState<'_>) {
    panel_title(f, "NOTES");
    f.column_ex(
        &LayoutOpts {
            flex: 1.0,
            gap: PANEL_ROW_GAP,
            pad: PANEL_PAD,
            cross: Align::Stretch,
            ..Default::default()
        },
        |f| {
            f.flex(1.0);
            f.scroll("note-list", |f| {
                f.collapsing("WORKING", |f| {
                    if st.working_notes.is_empty() {
                        sidebar_child_label(f, "No open notes");
                    }
                    for note in st.working_notes {
                        let label = note_label(note.display_title(), note.dirty);
                        if sidebar_note_row(
                            f,
                            st,
                            note.id,
                            &label,
                            st.working_current == Some(note.id),
                            SidebarRowSource::Working,
                        ) {
                            st.actions.push(Action::OpenNote(note.id));
                        }
                    }
                });

                f.spacer(PANEL_GROUP_GAP);
                f.collapsing("HISTORY", |f| {
                    if st.history_notes.is_empty() {
                        sidebar_child_label(f, "No saved history");
                    }
                    for (id, title) in st.history_notes.iter() {
                        let label = if title.is_empty() {
                            "Untitled"
                        } else {
                            title.as_str()
                        };
                        if sidebar_note_row(
                            f,
                            st,
                            *id,
                            label,
                            st.history_current == Some(*id),
                            SidebarRowSource::History,
                        ) {
                            st.actions.push(Action::OpenNote(*id));
                        }
                    }
                });

                f.spacer(PANEL_GROUP_GAP);
                f.collapsing("TRASH", |f| {
                    if st.trash_notes.is_empty() {
                        sidebar_child_label(f, "Trash is empty");
                    }
                    for (_id, title) in st.trash_notes.iter() {
                        let label = if title.is_empty() {
                            "Untitled"
                        } else {
                            title.as_str()
                        };
                        sidebar_note_row_readonly(f, label, false);
                    }
                });
            });
        },
    );
}

/// The quick-filter view of the sidebar panel — the Search tab. Renders a
/// search field at the top, then a flat list of every note whose title matches
/// once the query is non-empty. Working notes are listed first with `*` markers
/// on dirty rows; History notes follow, deduped against Working so a note in
/// the window's working set doesn't appear twice.
///
/// loom's textfield owns the editing (cursor, selection, IME preedit); the
/// host forwards keystrokes/IME to it each frame via the `Input`. Chrome reads
/// the buffer back to filter the list.
fn build_search_panel(f: &mut Frame, st: &mut ChromeState<'_>) {
    panel_title(f, "SEARCH");
    f.column_ex(
        &LayoutOpts {
            flex: 1.0,
            gap: PANEL_ROW_GAP,
            pad: PANEL_PAD,
            cross: Align::Stretch,
            ..Default::default()
        },
        |f| {
            f.row(|f| {
                f.size_next(SEARCH_FIELD_W, 0.0);
                f.textfield("Search", st.sidebar_search_buf);
                // Mirror the live buffer into `query` for filtering. The
                // textfield edits the persistent buffer in place; this is
                // cheap and keeps the host's filter in sync every frame.
                st.sidebar_search.query = st.sidebar_search_buf.as_str().to_string();
                // Flag the host that the cursor is over a text input so it
                // shows the I-beam cursor (matching the editor's affordance).
                if f.response().hovered {
                    *st.cursor_over_text_input = true;
                }
                if f.response().focused {
                    st.sidebar_search.focus();
                }
                if f.icon_button(Icon::X) {
                    st.sidebar_search.close();
                }
            });

            f.flex(1.0);
            f.scroll("search-results", |f| {
                let query = st.sidebar_search.query.clone();
                if query.trim().is_empty() {
                    return;
                }

                // A note matches when its title/alias OR its body contains
                // the query. Title/alias comes from the row's display title;
                // bodies live in the host-owned `note_bodies` map (kept fresh
                // for the current note on every edit, history on load).
                let matches = |title: &str, id: NoteId| {
                    matches_query(title, &query)
                        || st
                            .note_bodies
                            .get(&id)
                            .map(|body| matches_query(body, &query))
                            .unwrap_or(false)
                };

                // Working notes first — keep the window's active context on top.
                let visible_working: Vec<&NoteRow> = st
                    .working_notes
                    .iter()
                    .filter(|n| matches(n.display_title(), n.id))
                    .collect();
                let working_ids: Vec<NoteId> = visible_working.iter().map(|n| n.id).collect();

                // Saved notes that aren't already shown in Working.
                let visible_history: Vec<&(NoteId, String)> = st
                    .history_notes
                    .iter()
                    .filter(|(id, title)| {
                        if working_ids.contains(id) {
                            return false;
                        }
                        let t = if title.is_empty() {
                            "Untitled"
                        } else {
                            title.as_str()
                        };
                        matches(t, *id)
                    })
                    .collect();

                if visible_working.is_empty() && visible_history.is_empty() {
                    sidebar_child_label(f, "No matches");
                }
                for note in visible_working {
                    let label = note_label(note.display_title(), note.dirty);
                    if sidebar_note_row(
                        f,
                        st,
                        note.id,
                        &label,
                        st.working_current == Some(note.id),
                        SidebarRowSource::Working,
                    ) {
                        st.actions.push(Action::OpenNote(note.id));
                    }
                }
                for (id, title) in visible_history {
                    let label = if title.is_empty() {
                        "Untitled"
                    } else {
                        title.as_str()
                    };
                    if sidebar_note_row(
                        f,
                        st,
                        *id,
                        label,
                        st.history_current == Some(*id),
                        SidebarRowSource::History,
                    ) {
                        st.actions.push(Action::OpenNote(*id));
                    }
                }
            });
        },
    );
}

fn panel_title(f: &mut Frame, title: &str) {
    f.row_ex(
        &LayoutOpts {
            height: PANEL_TITLE_H,
            pad: PANEL_PAD,
            cross: Align::Center,
            ..Default::default()
        },
        |f| {
            f.label_sized(title, 12.0);
        },
    );
}

/// The note-switcher panel. Drawn inline at the top of the main region (a
/// modal-like floating layer would require loom overlay plumbing; an
/// inline panel keeps the input model in wisp's hands and still reads as a
/// command palette).
fn build_palette(f: &mut Frame, st: &mut ChromeState<'_>) {
    f.title("Switch note");
    let query_label = if st.palette.query.is_empty() {
        "Type to search…".to_string()
    } else {
        format!("> {}", st.palette.query)
    };
    f.label(&query_label);
    f.separator();
    f.flex(1.0);
    f.scroll("palette-results", |f: &mut Frame| {
        if st.palette.results.is_empty() {
            f.label("No matches");
        }
        for (i, row) in st.palette.results.iter().enumerate() {
            let label = note_label(row.display_title(), row.dirty);
            let selected = i as i32 == st.palette.selected;
            if f.selectable(&label, selected) {
                st.actions.push(Action::OpenNote(row.id));
            }
        }
    });
    f.separator();
    f.label_sized(
        "Esc to close · Enter to open · \u{2191}\u{2193} to navigate",
        11.0,
    );
}

/// The bottom-of-editor status bar: a thin strip showing the save state
/// and word/character counts. Drawn as a row at the bottom of the main
/// region column so the chrome's layout naturally reserves space for it;
/// the page painter's viewport is shortened by [`STATUS_BAR_H`] to match.
///
/// The text is intentionally short: a single row in loom overflows
/// instead of truncating when its content exceeds the column width, so we
/// keep the left and right labels each well under half a typical window
/// and let the flex spacer absorb the slack.
fn build_status_bar(f: &mut Frame, st: &mut ChromeState<'_>) {
    let bg = f.theme().bg().with_alpha(20);
    let border = f.theme().border().with_alpha(160);
    let words = st.word_count;
    let chars = st.char_count;
    let word_plural = if words == 1 { "word" } else { "words" };
    // A save/store warning takes over the left slot so the user actually sees
    // that their last save didn't land (or that they're in memory-only mode).
    let left = if let Some(n) = st.notice {
        format!("⚠ {n}")
    } else if st.settings.show_word_count {
        format!(
            "{}    {words} {word_plural} · {chars} chars",
            st.save_state.label()
        )
    } else {
        st.save_state.label().to_string()
    };
    // Right side: stable, brief cue. Keep it short enough that left + right
    // never exceeds a 480px-wide window (the smallest we expect wisp to
    // run in). Detailed shortcuts live in docs/how-to and the README.
    let right = match *st.view {
        View::Editor => "Ctrl+S save · Ctrl+F find",
        View::Settings => "Esc back to editor",
    };
    f.size_next(0.0, STATUS_BAR_H);
    f.column_ex(
        &LayoutOpts {
            bg,
            ..Default::default()
        },
        |f| {
            f.size_next(0.0, 1.0);
            f.row_ex(
                &LayoutOpts {
                    bg: border,
                    ..Default::default()
                },
                |_| {},
            );
            f.size_next(0.0, STATUS_BAR_H - 1.0);
            f.row_ex(
                &LayoutOpts {
                    gap: 8.0,
                    pad: 0.0,
                    cross: loom::Align::Center,
                    ..Default::default()
                },
                |f| {
                    f.label_sized(&left, 11.0);
                    // Flex spacer absorbs any slack between the two labels so
                    // they sit at the window edges without overflowing.
                    f.flex(1.0);
                    f.spacer(0.0);
                    f.label_sized(right, 11.0);
                },
            );
        },
    );
}

/// The in-note find/replace bar. Mirrors the palette's inline-panel pattern
/// (a modal-like floating layer needs overlay plumbing; inline keeps the
/// keyboard model in wisp's hands). The host owns keystrokes: typing edits
/// `query`/`replace`, Enter/`Ctrl+Enter` trigger actions surfaced through
/// [`Action::FindNext`] etc.
fn build_find_bar(f: &mut Frame, st: &mut ChromeState<'_>) {
    f.title("Find");
    let query_label = if st.find.query.is_empty() {
        "Type to search…".to_string()
    } else {
        format!("> {}", st.find.query)
    };
    f.row(|f| {
        f.label(&query_label);
        f.spacer(8.0);
        f.label_sized(&st.find.display_current(), 12.0);
    });
    if st.find.show_replace {
        let replace_label = if st.find.replace.is_empty() {
            "Replace with…".to_string()
        } else {
            format!(">> {}", st.find.replace)
        };
        f.label(&replace_label);
    }
    f.separator();
    f.row(|f| {
        if f.button("Prev") {
            st.actions.push(Action::FindPrevious);
        }
        if f.button("Next") {
            st.actions.push(Action::FindNext);
        }
        if f.button(if st.find.show_replace {
            "Hide replace"
        } else {
            "Replace…"
        }) {
            st.find.show_replace = !st.find.show_replace;
        }
        if st.find.show_replace {
            if f.button("Replace") {
                st.actions.push(Action::ReplaceOne);
            }
            if f.button("All") {
                st.actions.push(Action::ReplaceAll);
            }
        }
    });
    f.label_sized(
        "Enter=next · Shift+Enter=prev · Ctrl+Enter=replace · Esc=close · Ctrl+H=toggle replace",
        11.0,
    );
}

/// Render one borderless selectable row. Returns `true` on left-click (so the
/// caller can open the note). Right-click opens the context menu overlay in
/// place: chrome owns the overlay lifecycle (open via [`Frame::overlay_open`],
/// dismissed by loom's click-outside / the host's Escape handler).
fn sidebar_note_row(
    f: &mut Frame,
    st: &mut ChromeState<'_>,
    id: NoteId,
    label: &str,
    selected: bool,
    source: SidebarRowSource,
) -> bool {
    if st.context_menu.is_editing() && st.context_menu.target == Some(id) {
        let label = alias_edit_label(st.context_menu);
        f.row(|f| {
            f.spacer(NOTE_ROW_INDENT);
            f.size_next(NOTE_ROW_W, 0.0);
            f.selectable(&label, true);
        });
        f.row(|f| {
            f.spacer(NOTE_ROW_INDENT);
            f.size_next(NOTE_ROW_W, 0.0);
            f.label_sized("Enter save · Esc cancel", 11.0);
        });
        return false;
    }

    let mut clicked = false;
    f.row(|f| {
        f.spacer(NOTE_ROW_INDENT);
        f.size_next(NOTE_ROW_W, 0.0);
        clicked = f.selectable(label, selected);
        // `f.response()` carries the *just-built* selectable's interaction
        // flags, including `right_clicked`. loom fires it on the release
        // edge inside the row's prev-frame rect.
        let r = f.response();
        if r.right_clicked {
            // Record the target and anchor; the actual overlay_open happens
            // in `build_context_menu` so the overlay id is hashed in the same
            // scope where the overlay is rendered (loom ids are scoped).
            st.context_menu.open(id, r.rect, source);
        }
    });
    clicked
}

fn sidebar_note_row_readonly(f: &mut Frame, label: &str, selected: bool) {
    f.row(|f| {
        f.spacer(NOTE_ROW_INDENT);
        f.size_next(NOTE_ROW_W, 0.0);
        f.selectable(label, selected);
    });
}

fn sidebar_child_label(f: &mut Frame, label: &str) {
    f.row(|f| {
        f.spacer(NOTE_ROW_INDENT);
        f.size_next(NOTE_ROW_W, 0.0);
        f.label_sized(label, 12.0);
    });
}

fn note_label(title: &str, dirty: bool) -> String {
    let title = if title.is_empty() { "Untitled" } else { title };
    if dirty {
        format!("{title} *")
    } else {
        title.to_string()
    }
}

fn alias_edit_label(menu: &ContextMenuState) -> String {
    let mut text = String::new();
    text.push_str(&menu.buf);
    if menu.preedit.is_empty() {
        text.push('|');
        return text;
    }

    let caret = menu
        .preedit_caret
        .map(|(lo, hi)| hi.max(lo))
        .unwrap_or(menu.preedit.len())
        .min(menu.preedit.len());
    let caret = prev_char_boundary(&menu.preedit, caret);
    let (before, after) = menu.preedit.split_at(caret);
    text.push_str(before);
    text.push('|');
    text.push_str(after);
    text
}

fn prev_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Stable overlay id for the sidebar context menu. Single-instance — only one
/// note is ever targeted at a time. Exposed so the host (`window.rs`) can
/// close the overlay outside the frame (e.g. on `Enter` in the alias editor).
pub const CTX_MENU_ID: &str = "note-context-menu";

/// Stable overlay id for the "save changes before closing?" confirm dialog.
/// Single-instance. Exposed so the host can close it outside the frame.
pub const CONFIRM_DIALOG_ID: &str = "wisp-confirm-close";

/// Render the right-click context menu as a loom overlay. The overlay is
/// anchored at `context_menu.anchor` (the row's rect) and shows Alias / Trash.
///
/// Open/close is owned by chrome via [`Frame::overlay_open`] /
/// [`Frame::overlay_close`]; loom dismisses the overlay automatically on
/// click-outside, which we detect here to resync `context_menu`. The host
/// handles `Escape` (closing the overlay) and the editing keystrokes (since
/// wisp routes keyboard input itself, not through loom's textfield).
fn build_context_menu(f: &mut Frame, st: &mut ChromeState<'_>) {
    // Open only for an explicit sidebar-row right-click. If loom closed
    // the overlay via click-outside, `target` may still be set at the start
    // of the next frame; blindly reopening here would undo that dismissal.
    if st.context_menu.open_overlay {
        if st.context_menu.is_open() && !f.overlay_is_open(CTX_MENU_ID) {
            // Open the overlay from the same scope that renders it. loom's
            // overlay id is `hash(id_stack.top, CTX_MENU_ID)`, so
            // `overlay_open` and `overlay` must be called under the same
            // scope to address the same slot.
            f.overlay_open(CTX_MENU_ID);
        }
        st.context_menu.open_overlay = false;
    }

    let overlay_open = f.overlay_is_open(CTX_MENU_ID);

    if st.context_menu.is_editing() {
        if overlay_open {
            f.overlay_close(CTX_MENU_ID);
        }
        return;
    }

    // If loom dismissed the overlay (click-outside) but our state still
    // thinks it's open, resync so the next right-click starts clean.
    if !overlay_open {
        if st.context_menu.is_open() {
            st.context_menu.close();
        }
        return;
    }
    // Overlay is open in loom — make sure our state matches. (Can happen
    // if `context_menu.close()` ran on this frame but the overlay was still
    // open from a prior frame.)
    if !st.context_menu.is_open() {
        f.overlay_close(CTX_MENU_ID);
        return;
    }

    // Sensible min width for the menu regardless of anchor size.
    let opts = OverlayOpts {
        gap: 2.0,
        pad: 4.0,
        cross: loom::Align::Stretch,
        bg: f.theme().bg(),
        border: f.theme().border(),
        border_width: 1.0,
        radius: 4.0,
        min_width: 180.0,
    };
    f.overlay(CTX_MENU_ID, st.context_menu.anchor, &opts, |f| {
        // Context-menu entries are flat rows, not filled buttons.
        if st.context_menu.source == Some(SidebarRowSource::Working) && f.selectable("Close", false)
        {
            let id = st.context_menu.target.expect("menu requires a target note");
            st.actions.push(Action::CloseWorkingNote(id));
            st.context_menu.close();
            st.context_menu.close_overlay = true;
        }
        if f.selectable("Alias", false) {
            // Pre-fill with the existing alias (or the row's derived
            // title) so the user starts from something recognizable.
            let id = st.context_menu.target.expect("menu requires a target note");
            let initial = note_title_for(st, id).unwrap_or_default();
            st.context_menu.begin_editing(&initial);
        }
        if f.selectable("Trash", false) {
            let id = st.context_menu.target.expect("menu requires a target note");
            st.actions.push(Action::TrashNote(id));
            st.context_menu.close();
            st.context_menu.close_overlay = true;
        }
    });

    // Close the overlay from the render scope if a button inside the body
    // requested it. `overlay_close` inside the body would hash against the
    // overlay's own id-stack scope and target the wrong slot.
    if st.context_menu.close_overlay {
        st.context_menu.close_overlay = false;
        f.overlay_close(CTX_MENU_ID);
    }
}

/// Render the "save changes before closing?" confirm dialog as a centred modal
/// overlay. The overlay layer is forced to the full window size (a transparent
/// dimming backdrop) so loom eclipses every base widget: the user can't
/// interact with the sidebar/editor while the dialog is up, and there's no
/// click-outside dismissal — only the three buttons (or Esc on the host, which
/// cancels) close it.
fn build_confirm_dialog(f: &mut Frame, st: &mut ChromeState<'_>) {
    if st.confirm_close.open_overlay {
        if st.confirm_close.is_open() && !f.overlay_is_open(CONFIRM_DIALOG_ID) {
            f.overlay_open(CONFIRM_DIALOG_ID);
        }
        st.confirm_close.open_overlay = false;
    }

    // If loom closed the overlay (shouldn't happen for a full-window layer,
    // but be defensive) but our state still thinks it's open, resync.
    if !f.overlay_is_open(CONFIRM_DIALOG_ID) {
        if st.confirm_close.is_open() {
            st.confirm_close.close();
        }
        return;
    }
    if !st.confirm_close.is_open() {
        f.overlay_close(CONFIRM_DIALOG_ID);
        return;
    }

    let (dw, dh) = st.display_size;
    // Anchor covers the whole window; the body's fixed-size inner column makes
    // the overlay layer measure to the full window (modal eclipse + dim).
    let anchor = Rect {
        x: 0.0,
        y: 0.0,
        w: dw,
        h: dh,
    };
    let opts = OverlayOpts {
        gap: 0.0,
        pad: 0.0,
        cross: Align::Stretch,
        // Semi-transparent backdrop dims the app behind the dialog.
        bg: Color::rgba(0, 0, 0, 120),
        border: Color::TRANSPARENT,
        border_width: 0.0,
        radius: 0.0,
        min_width: 0.0,
    };
    let id = st
        .confirm_close
        .pending_id
        .expect("confirm dialog open requires a pending note id");
    let title = st.confirm_close.title.clone();
    f.overlay(CONFIRM_DIALOG_ID, anchor, &opts, |f| {
        // Fixed full-window column so the layer measures to dw×dh (full
        // eclipse). A centered card sits inside via flex spacers.
        f.column_ex(
            &LayoutOpts {
                width: dw,
                height: dh,
                cross: Align::Center,
                ..Default::default()
            },
            |f| {
                f.flex(1.0);
                f.spacer(0.0);
                f.row_ex(
                    &LayoutOpts {
                        cross: Align::Center,
                        ..Default::default()
                    },
                    |f| {
                        f.flex(1.0);
                        f.spacer(0.0);
                        f.column_ex(
                            &LayoutOpts {
                                width: 320.0,
                                gap: 10.0,
                                pad: 16.0,
                                bg: f.theme().bg(),
                                radius: 8.0,
                                cross: Align::Stretch,
                                ..Default::default()
                            },
                            |f| {
                                f.label(&format!("Save changes to “{title}” before closing?"));
                                f.row_ex(
                                    &LayoutOpts {
                                        gap: 8.0,
                                        cross: Align::Center,
                                        ..Default::default()
                                    },
                                    |f| {
                                        if f.button("Save") {
                                            st.actions.push(Action::ConfirmCloseSave(id));
                                            st.confirm_close.close_overlay = true;
                                        }
                                        if f.button("Don't Save") {
                                            st.actions.push(Action::ConfirmCloseDiscard(id));
                                            st.confirm_close.close_overlay = true;
                                        }
                                        if f.button("Cancel") {
                                            st.actions.push(Action::ConfirmCloseCancel);
                                            st.confirm_close.close_overlay = true;
                                        }
                                    },
                                );
                            },
                        );
                        f.flex(1.0);
                        f.spacer(0.0);
                    },
                );
                f.flex(1.0);
                f.spacer(0.0);
            },
        );
    });

    if st.confirm_close.close_overlay {
        st.confirm_close.close_overlay = false;
        f.overlay_close(CONFIRM_DIALOG_ID);
    }
}

/// Best-effort lookup of a note's display title from the chrome's current
/// frame state — used to pre-fill the alias editor. Returns the derived title
/// when no alias is set.
fn note_title_for(st: &ChromeState<'_>, id: NoteId) -> Option<String> {
    for row in st.working_notes {
        if row.id == id {
            return Some(row.display_title().to_string());
        }
    }
    for (nid, title) in st.history_notes {
        if *nid == id {
            return Some(title.clone());
        }
    }
    None
}

/// Index into `presets` of the value nearest `value` (clamped to the range).
/// Maps a live scalar back onto a dropdown selection; shared by every
/// discrete-preset dropdown (font size, tab width, …).
fn nearest_preset_index(presets: &[f32], value: f32) -> i32 {
    presets
        .iter()
        .copied()
        .enumerate()
        .min_by(|(_, a), (_, b)| (a - value).abs().total_cmp(&(b - value).abs()))
        .map(|(i, _)| i as i32)
        .unwrap_or(0)
}

fn settings_page(f: &mut Frame, st: &mut ChromeState<'_>) {
    // The form scrolls inside a padded column so the many controls never clip
    // on small windows and have breathing room on large ones.
    f.scroll("settings", |f| {
        f.column_ex(
            &LayoutOpts {
                pad: SETTINGS_PAD,
                gap: SETTINGS_GAP,
                cross: Align::Stretch,
                ..Default::default()
            },
            |f| {
                f.title("Settings");
                f.separator();

                // Each control gets a small caption emitted just above it as a
                // direct sibling in this column (the column's gap spaces them).
                // Short radio groups lay out in a row so a small set of choices
                // reads as one control rather than a tall stack.
                let radio_row = LayoutOpts {
                    gap: 18.0,
                    cross: Align::Center,
                    ..Default::default()
                };

                // ---- Appearance -------------------------------------------
                f.label("Appearance");
                let mut theme_sel = match st.settings.theme {
                    ThemeMode::Light => 0,
                    ThemeMode::Dark => 1,
                    ThemeMode::Auto => 2,
                };
                f.label_sized("Theme", SETTINGS_CAPTION_SIZE);
                f.row_ex(&radio_row, |f| {
                    f.radio("Light", &mut theme_sel, 0);
                    f.radio("Dark", &mut theme_sel, 1);
                    f.radio("Match system", &mut theme_sel, 2);
                });
                st.settings.theme = match theme_sel {
                    1 => ThemeMode::Dark,
                    2 => ThemeMode::Auto,
                    _ => ThemeMode::Light,
                };
                // Font size: a discrete dropdown of common sizes — font sizes
                // are not really continuous, so a slider gave imprecise values.
                let mut size_sel = nearest_preset_index(&FONT_SIZES, st.settings.font_size);
                let size_items: Vec<String> =
                    FONT_SIZES.iter().map(|s| format!("{s:.0}")).collect();
                let size_refs: Vec<&str> = size_items.iter().map(|s| s.as_str()).collect();
                f.label_sized("Body text size##cap", SETTINGS_CAPTION_SIZE);
                f.dropdown("Body text size", &mut size_sel, &size_refs);
                let idx = (size_sel as usize).min(FONT_SIZES.len() - 1);
                st.settings.font_size = FONT_SIZES[idx];
                let mut fam_sel = match st.settings.font_family {
                    FontFamily::Sans => 0,
                    FontFamily::Serif => 1,
                    FontFamily::Mono => 2,
                };
                f.label_sized("Font family", SETTINGS_CAPTION_SIZE);
                f.row_ex(&radio_row, |f| {
                    f.radio("Sans", &mut fam_sel, 0);
                    f.radio("Serif", &mut fam_sel, 1);
                    f.radio("Mono", &mut fam_sel, 2);
                });
                st.settings.font_family = match fam_sel {
                    1 => FontFamily::Serif,
                    2 => FontFamily::Mono,
                    _ => FontFamily::Sans,
                };
                f.label_sized("Line height##cap", SETTINGS_CAPTION_SIZE);
                f.slider(
                    "Line height",
                    &mut st.settings.line_height,
                    MIN_LINE_HEIGHT,
                    MAX_LINE_HEIGHT,
                );
                f.label_sized("Page width##cap", SETTINGS_CAPTION_SIZE);
                f.slider(
                    "Page width",
                    &mut st.settings.page_width,
                    MIN_PAGE_WIDTH,
                    MAX_PAGE_WIDTH,
                );

                // ---- Editor -----------------------------------------------
                f.spacer(SETTINGS_SECTION_GAP);
                f.label("Editor");
                let mut tab_sel = nearest_preset_index(&TAB_WIDTHS, st.settings.tab_width);
                let tab_items: Vec<String> = TAB_WIDTHS.iter().map(|w| format!("{w:.0}")).collect();
                let tab_refs: Vec<&str> = tab_items.iter().map(|w| w.as_str()).collect();
                f.label_sized("Tab width (spaces)##cap", SETTINGS_CAPTION_SIZE);
                f.dropdown("Tab width (spaces)", &mut tab_sel, &tab_refs);
                let tab_idx = (tab_sel as usize).min(TAB_WIDTHS.len() - 1);
                st.settings.tab_width = TAB_WIDTHS[tab_idx];
                f.checkbox("Code line numbers", &mut st.settings.code_line_numbers);
                f.checkbox("Show invisible spaces", &mut st.settings.show_invisibles);
                f.checkbox("Auto-pair brackets and quotes", &mut st.settings.auto_pair);
                f.checkbox("Show word count", &mut st.settings.show_word_count);
                let mut startup_sel = match st.settings.startup {
                    StartupMode::LastNote => 0,
                    StartupMode::NewNote => 1,
                };
                f.label_sized("On launch", SETTINGS_CAPTION_SIZE);
                f.radio("Open last note on launch", &mut startup_sel, 0);
                f.radio("Open a new note on launch", &mut startup_sel, 1);
                st.settings.startup = if startup_sel == 1 {
                    StartupMode::NewNote
                } else {
                    StartupMode::LastNote
                };

                // ---- Sidebar ----------------------------------------------
                f.spacer(SETTINGS_SECTION_GAP);
                f.label("Sidebar");
                f.checkbox(
                    "Start with sidebar expanded",
                    &mut st.settings.sidebar_expanded,
                );

                // ---- Storage ----------------------------------------------
                f.spacer(SETTINGS_SECTION_GAP);
                f.label("Storage");
                f.label(st.data_dir);
                f.label("Notes are managed for you — no files to maintain.");

                // While the Settings view is open, edits go to a host-owned
                // draft snapshot rather than the live settings. These buttons
                // commit, discard, or reset that draft. Reset stays on the
                // page so the user can review the defaults before deciding.
                f.spacer(SETTINGS_SECTION_GAP);
                f.row_ex(
                    &LayoutOpts {
                        gap: 8.0,
                        cross: Align::Center,
                        ..Default::default()
                    },
                    |f| {
                        if f.button("Reset to defaults") {
                            st.actions.push(Action::SettingsReset);
                        }
                        f.flex(1.0);
                        f.spacer(0.0);
                        if f.button("Cancel") {
                            st.actions.push(Action::SettingsCancel);
                        }
                        if f.button("Save") {
                            st.actions.push(Action::SettingsSave);
                        }
                    },
                );
            },
        );
    });
}

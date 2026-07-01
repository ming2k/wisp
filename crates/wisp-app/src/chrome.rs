//! The app chrome — a VS Code-style collapsible sidebar and a settings page —
//! built with lens (immediate mode) on top of the same flux canvas the
//! editor paints into.
//!
//! lens owns the sidebar (an always-visible activity strip plus a note-list
//! panel toggled from the notes icon) and the settings page; wisp's own page
//! painter draws the document into the region to the right (see
//! [`crate::page`]). The split is by fixed widths so the app knows the editor's
//! origin without querying lens's layout: [`sidebar_width`].

use iris::{Align, Color, Frame, Icon, LayoutOpts, OverlayOpts, Rect, TextBuf, Theme};

use std::collections::HashMap;

use wisp_core::settings::{MAX_LINE_HEIGHT, MAX_PAGE_WIDTH, MIN_LINE_HEIGHT, MIN_PAGE_WIDTH};
use wisp_core::{FontFamily, NoteId, Settings, StartupMode, ThemeMode};

use crate::page::Highlight;

/// Width of the always-visible activity strip, logical pixels.
pub const STRIP_W: f32 = 44.0;
/// Width of the note-list panel shown when the sidebar is expanded.
pub const PANEL_W: f32 = 220.0;
/// Height of the bottom status bar in the editor view. The editor's
/// viewport is shortened by this so the bar never overlaps the page.
///
/// lens labels currently paint with the theme's built-in 8px text inset,
/// so this must be tall enough for 11px status text plus that inset.
pub const STATUS_BAR_H: f32 = 30.0;
const PANEL_PAD: f32 = 18.0;
const PANEL_ROW_GAP: f32 = 3.0;
const PANEL_GROUP_GAP: f32 = 8.0;
const PANEL_TITLE_H: f32 = 30.0;
const SEARCH_FIELD_W: f32 = 164.0;
const NOTE_ROW_H: f32 = 30.0;
/// Sidebar scrollbar width, logical px. Mirrors the `scrollbar_width`
/// token configured in [`chrome_theme`]: lens reserves this much
/// cross-axis space inside a scrolling panel, so [`NOTE_ROW_W`] subtracts
/// it too and rows never paint under the thumb (and don't reflow when the
/// bar appears/disappears). Keep the two values in sync.
const SIDEBAR_SCROLLBAR_W: f32 = 6.0;
const NOTE_ROW_W: f32 = PANEL_W - PANEL_PAD * 2.0 - SIDEBAR_SCROLLBAR_W;

/// Settings panel layout, logical px.
const SETTINGS_PANEL_W: f32 = 680.0;
const SETTINGS_NAV_W: f32 = 180.0;
const SETTINGS_BODY_W: f32 = SETTINGS_PANEL_W - SETTINGS_NAV_W;
const SETTINGS_PAD: f32 = 18.0;
const SETTINGS_ROW_H: f32 = 60.0;
const SETTINGS_SECTION_GAP: f32 = 16.0;
const SETTINGS_LABEL_W: f32 = 230.0;
const SETTINGS_CONTROL_W: f32 = 180.0;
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

/// Which sidebar panel tab is active. The strip icons act as tab selectors;
/// the panel renders whichever view is current. Owned by the host (`App`)
/// and reflected through [`ChromeState::panel_tab`] so chrome can both read
/// it (to dispatch the build) and mutate it (when the user clicks a strip
/// icon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelTab {
    /// `FileText` — every active note, most-recent-first.
    #[default]
    Notes,
    /// `Search` — quick title/alias/body filter over the same note list.
    Search,
    /// `Star` — user-defined groups, each a collapsible section of notes.
    Favorites,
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
    // Scrollbar pills: white-on-dark / black-on-light, calm at rest and
    // brightening through hover to drag. The sidebar surface is tinted a
    // few ticks off the body bg, so a neutral pill reads cleanly over it.
    let (pr, pg, pb) = if dark {
        (0xff, 0xff, 0xff)
    } else {
        (0x00, 0x00, 0x00)
    };
    let track_a = if dark { 0x00 } else { 0x08 };
    theme
        .with_corner_radius(6.0)
        .with_border_width(1.0)
        // Calm active state for the activity strip: drop the accent bar and
        // accent-tinted glyph, keep only the background tint. The strip
        // reads as a quiet flat column instead of a row of accent marks.
        .with_active_indicator_width(0.0)
        .with_scrollbar_width(SIDEBAR_SCROLLBAR_W)
        .with_scrollbar_radius(SIDEBAR_SCROLLBAR_W * 0.5)
        .with_scrollbar_min_thumb_h(28.0)
        .with_scrollbar_track_color(Color::rgba(pr, pg, pb, track_a))
        .with_scrollbar_thumb_color(Color::rgba(pr, pg, pb, if dark { 0x26 } else { 0x2a }))
        .with_scrollbar_thumb_hover_color(Color::rgba(pr, pg, pb, if dark { 0x4a } else { 0x44 }))
        .with_scrollbar_thumb_active_color(Color::rgba(pr, pg, pb, if dark { 0x72 } else { 0x66 }))
}

fn chrome_surfaces(theme: Theme) -> ChromeSurfaces {
    let panel = if theme.is_dark() {
        Color::rgba(0x1f, 0x1f, 0x1f, 0xff)
    } else {
        Color::rgba(0xf6, 0xf6, 0xf4, 0xff)
    };
    let strip = panel;
    ChromeSurfaces { strip, panel }
}

/// A request from the chrome to be applied by the app after the frame (kept
/// out of the build closure so it doesn't need the store/editor). The chrome
/// owns the overlay's open/close lifecycle (via [`Frame::overlay_open`] /
/// [`Frame::overlay_close`]); these actions are the semantic consequences.
pub enum Action {
    OpenNote(NoteId),
    ToggleSidebar,
    /// Move `id` from active notes into the store trash.
    TrashNote(NoteId),
    /// Move `id` from the store trash back into active notes.
    RestoreNote(NoteId),
    /// Permanently remove `id` from the trash (cannot be undone).
    DeletePermanently(NoteId),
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
    /// Create a fresh blank note (from the panel context menu or Ctrl+N).
    NewNote,
    /// Favorites: create a new empty group named `name`.
    CreateGroup(String),
    /// Favorites: rename group `old` to `new`. The host ignores empty/blank
    /// `new` names (clears the inline editor without persisting).
    ///
    /// *Deferred:* the host handler is wired but no UI emits this yet.
    /// Inline rename-from-header lands in a follow-up; the variant stays so
    /// the host's match arm doesn't bit-rot in the meantime.
    #[allow(dead_code)]
    RenameGroup(String, String),
    /// Favorites: delete group `name` and all its memberships. Notes
    /// themselves are untouched.
    DeleteGroup(String),
    /// Favorites: add note `id` to group `name` (creating the group if it
    /// doesn't exist yet).
    AddToGroup(NoteId, String),
    /// Favorites: remove note `id` from group `name`.
    RemoveFromGroup(NoteId, String),
}

/// One note row rendered by the sidebar. `alias` overrides `title` when shown.
#[derive(Clone)]
pub struct NoteRow {
    pub id: NoteId,
    pub title: String,
    pub alias: Option<String>,
    pub dirty: bool,
}

impl NoteRow {
    /// The text the sidebar should render: alias if set, otherwise title.
    pub fn display_title(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.title)
    }
}

/// One user-defined group rendered by the Favorites panel: the group's name
/// plus the notes that belong to it (in the order the host prefers —
/// typically most-recently-modified first, matching the notes list). Notes
/// that were trashed are filtered out by the host so the panel never offers
/// a row whose click would land in a read-only trash preview by accident.
///
/// Owns its `name` so a `Vec<GroupRow>` can move across borrow boundaries
/// (built before the mutable borrow in `chrome::build`, consumed inside it).
#[derive(Clone)]
pub struct GroupRow {
    pub name: String,
    pub notes: Vec<NoteRow>,
}

/// Note-search palette state. Lives on `ChromeState` so the build closure can
/// paint it as a lens overlay without poking the store itself.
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
    /// When `true`, `target` lives in the trash directory. The menu then
    /// offers Restore / Delete permanently instead of Alias / Trash.
    pub target_in_trash: bool,
    /// When `Some(name)`, `target` was right-clicked inside the Favorites
    /// panel under group `name`. The menu then offers
    /// "Remove from <name>" instead of "Add to <name>". `None` for rows in
    /// the Notes / Search panels (or for trashed rows, where group
    /// operations don't apply).
    pub target_group: Option<String>,
    /// Anchor rect for the menu, in UI logical pixels. Right-click menus use
    /// a 1px rect at the cursor so the popup tracks the actual click point.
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
    /// Set by widgets that want the overlay closed this frame. The actual
    /// `overlay_close` call must happen in `build_context_menu` (the same
    /// scope that opens/renders the overlay) so the hashed overlay id matches.
    pub close_overlay: bool,
    /// Set when a sidebar row right-click has requested a fresh overlay open.
    /// This distinguishes a deliberate open from lens's click-outside
    /// dismissal, which otherwise leaves `target` set until chrome resyncs.
    pub open_overlay: bool,
    /// `true` when a row's right-click opened the context menu THIS frame.
    /// Checked by `build_panel_menu` to suppress the empty-space menu —
    /// a single right-click should only ever open one menu. Cleared at
    /// the end of `chrome::build`.
    pub opened_this_frame: bool,
}

impl ContextMenuState {
    pub fn new() -> Self {
        ContextMenuState {
            target: None,
            target_in_trash: false,
            target_group: None,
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
            close_overlay: false,
            open_overlay: false,
            opened_this_frame: false,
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
    /// `in_trash` switches the menu to Restore / Delete permanently.
    /// `in_group` is `Some(name)` when the row lives under a Favorites
    /// panel group — the menu then offers "Remove from <name>" instead of
    /// "Add to <name>".
    pub fn open(&mut self, id: NoteId, in_trash: bool, in_group: Option<&str>, rect: Rect) {
        self.target = Some(id);
        self.target_in_trash = in_trash;
        self.target_group = in_group.map(|s| s.to_string());
        self.anchor = rect;
        self.editing = false;
        self.buf.clear();
        self.preedit.clear();
        self.preedit_caret = None;
        self.open_overlay = true;
        self.opened_this_frame = true;
    }

    /// Tear down everything (after Trash, click-outside, or Escape-while-
    /// not-editing).
    pub fn close(&mut self) {
        self.target = None;
        self.target_in_trash = false;
        self.target_group = None;
        self.editing = false;
        self.buf.clear();
        self.preedit.clear();
        self.preedit_caret = None;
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
    /// Current window/content height in logical pixels. The activity strip
    /// uses this to keep bottom-pinned controls independent of main content
    /// height.
    pub viewport_h: f32,
    pub settings: &'a mut Settings,
    /// Every active note, most-recently-modified first. The host refreshes
    /// this from `Store::list` whenever the set or ordering changes (save,
    /// trash, alias). Dirty rows carry `NoteRow::dirty` and render with `*`.
    pub notes: &'a [NoteRow],
    pub trash_notes: &'a [(NoteId, String)],
    /// Note bodies keyed by id, for full-text sidebar search (title/alias is
    /// matched separately via the row). The host keeps it fresh: the current
    /// note on every edit, others on load.
    pub note_bodies: &'a HashMap<NoteId, String>,
    /// Note currently open in the editor, highlighted in the list.
    pub current: Option<NoteId>,
    /// True when the current editor note is a brand-new blank buffer with no
    /// persisted row yet. The notes panel renders a temporary selected row
    /// for orientation, but it is not part of `notes`.
    pub show_new_note_placeholder: bool,
    /// True when the editor is previewing a trashed note read-only. The
    /// status bar reflects this so the user knows why their keystrokes
    /// don't land; restore / permanently delete are reachable via the
    /// row's right-click menu.
    pub viewing_trash: bool,
    pub data_dir: &'a str,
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
    /// Persistent edit buffer for the sidebar search field. lens's
    /// textfield owns the cursor/selection and edits this in place across
    /// frames; the host feeds keystrokes/IME via the per-frame `Input`.
    pub sidebar_search_buf: &'a mut TextBuf,
    /// Which sidebar panel tab is active (Notes / Search / Favorites). The
    /// strip icons mutate this; the panel dispatches on it. The host owns
    /// the persistent copy so the active tab survives collapse/expand.
    pub panel_tab: &'a mut PanelTab,
    /// User-defined groups + their notes, in the order the host prefers
    /// (lexicographic by name is the natural default). Only read by the
    /// Favorites panel.
    pub groups: Vec<GroupRow>,
    /// Persistent edit buffer for the favorites-panel "new group" inline
    /// editor. Owned by the host so keystrokes route through the same
    /// path as the search field.
    pub group_edit_buf: &'a mut TextBuf,
    /// Output: set by the favorites panel's "new group" textfield when it
    /// holds focus. The host reads this to decide whether to route printable
    /// keystrokes to the editor (it skips them while the group field is
    /// focused, matching the sidebar-search field's behaviour). The host
    /// zeroes it before each build; chrome only ever ORs into it.
    pub group_edit_focused: &'a mut bool,
    pub context_menu: &'a mut ContextMenuState,
    pub find: &'a mut FindState,
    pub actions: &'a mut Vec<Action>,
    /// Set by the host when a right-click landed in the panel's empty
    /// space (not on a row). chrome::build opens a small context menu
    /// anchored at this rect; clicking "New Note" pushes Action::NewNote,
    /// clicking "New Group" pushes Action::CreateGroup. The host clears
    /// this after the build.
    pub panel_menu_open: bool,
    pub panel_menu_anchor: Rect,
    /// Current cursor position in UI logical pixels. Used to anchor row
    /// context menus to the actual right-click point.
    pub cursor: (f32, f32),
    /// Output: set to `true` by the build when the cursor is over a
    /// text-input widget (the search field) so the host can show a text
    /// (I-beam) cursor instead of the default arrow. The host zeroes it
    /// before each build; chrome only ever ORs into it.
    pub cursor_over_text_input: &'a mut bool,
    /// Host sets this `true` on the very first build frame so chrome can
    /// seed lens's retained widget state (e.g. `collapsing_set_open` for
    /// the sidebar section defaults). Chrome sets it `false` after seeding.
    pub first_frame: bool,
}

/// Build one frame of chrome: activity strip, optional note-list panel, and the
/// main region (settings page, or empty so wisp paints the editor there).
pub fn build(f: &mut Frame, st: &mut ChromeState<'_>) {
    apply_chrome_theme_overrides(f);

    let surfaces = chrome_surfaces(f.theme());

    // The implicit root is a column, so grow the chrome row to the full window
    // height; otherwise it collapses to its content and the strip can't reach
    // the bottom edge (where the settings gear lives).
    f.flex(1.0);
    f.row(|f| {
        // --- activity strip (always visible) -------------------------------
        // The strip icons act as tabs for the sidebar panel: FileText opens
        // the notes list, Search opens the quick-filter view, Star opens the
        // user-defined groups (favorites). Clicking the active tab collapses
        // the panel; clicking an inactive one switches the view in place
        // (or expands the panel if it was collapsed). Settings is separate —
        // it swaps the main region and has no panel of its own, so entering
        // it also collapses any open panel.
        let active_tab = if *st.view == View::Editor {
            *st.panel_tab
        } else {
            PanelTab::Notes
        };
        let panel_visible = st.expanded && *st.view == View::Editor;
        let sidebar_w = sidebar_width(panel_visible);
        let chrome_h = st.viewport_h.max(1.0);
        f.size_next(sidebar_w, chrome_h);
        f.row_ex(
            &LayoutOpts {
                width: sidebar_w,
                height: chrome_h,
                bg: surfaces.panel,
                ..Default::default()
            },
            |f| {
                f.column_ex(
                    &LayoutOpts {
                        width: STRIP_W,
                        height: chrome_h,
                        bg: surfaces.strip,
                        ..Default::default()
                    },
                    |f| {
                        f.size_next(STRIP_W, STRIP_W);
                        if f.icon_button(Icon::FileText) {
                            select_panel_tab(st, PanelTab::Notes);
                        }
                        f.size_next(STRIP_W, STRIP_W);
                        if f.icon_button(Icon::Search) {
                            select_panel_tab(st, PanelTab::Search);
                        }
                        f.size_next(STRIP_W, STRIP_W);
                        if f.icon_button(Icon::Star) {
                            select_panel_tab(st, PanelTab::Favorites);
                        }
                        f.spacer((chrome_h - STRIP_W * 4.0 - 6.0).max(6.0));
                        f.size_next(STRIP_W, STRIP_W);
                        if f.icon_button(Icon::Settings) {
                            // Settings replaces the main region; it has no sidebar
                            // panel of its own. Collapse any open panel so the
                            // notes/search/favorites list doesn't sit next to the
                            // settings page. Leaving Settings via a panel tab
                            // re-expands the panel (see `select_panel_tab`).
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
                // Three mutually-exclusive views share the panel: the notes list
                // (FileText tab), the quick-filter results (Search tab), and the
                // user-defined groups (Star tab). The strip owns the switch; the
                // panel just renders whichever view is active. When the panel is
                // collapsed the host resets `panel_tab` to Notes (and closes the
                // search field), so re-expanding always lands in the notes view
                // unless the user clicks another strip icon.
                if panel_visible {
                    f.column_ex(
                        &LayoutOpts {
                            width: PANEL_W,
                            height: chrome_h,
                            bg: surfaces.panel,
                            ..Default::default()
                        },
                        |f| match active_tab {
                            PanelTab::Search => build_search_panel(f, st),
                            PanelTab::Favorites => build_favorites_panel(f, st),
                            PanelTab::Notes => build_notes_panel(f, st),
                        },
                    );
                }
            },
        );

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
        // it unconditionally lets it resync chrome state when lens
        // auto-dismissed the overlay (click-outside).
        build_context_menu(f, st);

        // --- panel empty-space context menu (right-click in sidebar bg) ----
        build_panel_menu(f, st);

        // Clear the one-frame mutual-exclusion flag so next frame starts
        // clean. If no row was right-clicked, it's already false.
        st.context_menu.opened_this_frame = false;
    });
}

fn apply_chrome_theme_overrides(f: &mut Frame) {
    // The windowed Iris path installs the default Lens theme before Wisp gets
    // a frame. Apply Wisp's chrome tokens before any widgets are rendered.
    f.set_theme(chrome_theme(f.theme().is_dark()));
}

/// Handle a strip-icon click for `tab`. Shared by FileText / Search / Star.
///
/// Behaviour matrix:
/// - **Settings view active** → switch to Editor, expand the panel, activate
///   `tab`. (Leaving Settings via a panel tab re-opens the panel.)
/// - **Panel collapsed** → expand the panel and activate `tab`.
/// - **Panel expanded, different tab active** → switch the panel to `tab`
///   in place.
/// - **Panel expanded, `tab` already active** → collapse the panel (and
///   reset to Notes so the next expand lands there, matching the long-
///   standing behaviour).
///
/// `SidebarSearch.open` is kept in sync with `panel_tab == Search` so the
/// host's keyboard-dispatch and cursor-hover checks (which still read it)
/// keep working.
fn select_panel_tab(st: &mut ChromeState<'_>, tab: PanelTab) {
    if *st.view != View::Editor {
        *st.view = View::Editor;
        activate_panel_tab(st, tab);
        if !st.expanded {
            st.actions.push(Action::ToggleSidebar);
        }
        return;
    }
    if !st.expanded {
        st.actions.push(Action::ToggleSidebar);
        activate_panel_tab(st, tab);
        return;
    }
    if *st.panel_tab != tab {
        activate_panel_tab(st, tab);
        return;
    }
    // Already on this tab → collapse. Reset to Notes so the next expand
    // matches the "collapse always lands on Notes" invariant.
    st.actions.push(Action::ToggleSidebar);
    activate_panel_tab(st, PanelTab::Notes);
}

/// Flip `panel_tab` to `tab` and bring `SidebarSearch` into sync. Centralised
/// so every strip-icon click routes through one place; the host's
/// `Action::ToggleSidebar` handler assumes the invariant
/// `sidebar_search.open == (panel_tab == Search)`.
fn activate_panel_tab(st: &mut ChromeState<'_>, tab: PanelTab) {
    *st.panel_tab = tab;
    if tab == PanelTab::Search {
        st.sidebar_search.open = true;
        st.sidebar_search.focus();
    } else {
        st.sidebar_search.close();
    }
}

/// The notes-list view of the sidebar panel — the FileText tab. Renders a
/// single flat list of every active note (most-recently-modified first,
/// supplied by the host) followed by the trashed-note group. Dirty rows
/// carry an `*`; the row matching `st.current` is highlighted.
fn build_notes_panel(f: &mut Frame, st: &mut ChromeState<'_>) {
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
                // Seed collapsing defaults every frame. The C side
                // (loom_collapsing_set_open) only applies the value when
                // the node is freshly created (no prev_rect), so user
                // toggles are never overridden. This handles the panel-
                // switch case: when the user leaves the Notes strip and
                // comes back, lens recreates the nodes (has_prev=false),
                // and the defaults are re-applied.
                f.collapsing_set_open("Recents", true);
                f.collapsing_set_open("Trash", false);
                f.collapsing("Recents", |f| {
                    if st.show_new_note_placeholder {
                        sidebar_new_note_placeholder(f, st);
                    }
                    if st.notes.is_empty() && !st.show_new_note_placeholder {
                        sidebar_child_label(f, "No notes yet");
                    }
                    for note in st.notes {
                        let label = note_label(note.display_title(), note.dirty);
                        if sidebar_note_row(
                            f,
                            st,
                            note.id,
                            &label,
                            st.current == Some(note.id),
                            false,
                            None,
                        ) {
                            st.actions.push(Action::OpenNote(note.id));
                        }
                    }
                });

                f.spacer(PANEL_GROUP_GAP);
                f.collapsing("Trash", |f| {
                    if st.trash_notes.is_empty() {
                        sidebar_child_label(f, "Trash is empty");
                    }
                    for (id, title) in st.trash_notes.iter() {
                        let label = if title.is_empty() {
                            "Untitled"
                        } else {
                            title.as_str()
                        };
                        if sidebar_note_row(f, st, *id, label, st.current == Some(*id), true, None)
                        {
                            st.actions.push(Action::OpenNote(*id));
                        }
                    }
                });
            });
        },
    );
}

/// The quick-filter view of the sidebar panel — the Search tab. Renders a
/// search field at the top, then a flat list of every note whose title,
/// alias, or body matches the query. The list is the same mtime-sorted
/// `notes` slice the notes panel shows; the filter just narrows it.
///
/// lens's textfield owns the editing (cursor, selection, IME preedit); the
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
                // for the current note on every edit, others on load).
                let matches = |title: &str, id: NoteId| {
                    matches_query(title, &query)
                        || st
                            .note_bodies
                            .get(&id)
                            .map(|body| matches_query(body, &query))
                            .unwrap_or(false)
                };

                let visible: Vec<&NoteRow> = st
                    .notes
                    .iter()
                    .filter(|n| matches(n.display_title(), n.id))
                    .collect();

                if visible.is_empty() {
                    sidebar_child_label(f, "No matches");
                }
                for note in visible {
                    let label = note_label(note.display_title(), note.dirty);
                    if sidebar_note_row(
                        f,
                        st,
                        note.id,
                        &label,
                        st.current == Some(note.id),
                        false,
                        None,
                    ) {
                        st.actions.push(Action::OpenNote(note.id));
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

/// The favorites view of the sidebar panel — the Star tab. Renders one
/// collapsible section per user-defined group; each section lists the notes
/// that belong to it (most-recently-modified first, supplied by the host).
/// Right-click a row offers "Remove from <group>"; right-click the panel's
/// empty space offers "New Note" (the regular sidebar action). A small
/// textfield at the top creates new groups. Groups themselves are pure
/// presentation over the same note store — joining or leaving a group never
/// moves a note on disk.
fn build_favorites_panel(f: &mut Frame, st: &mut ChromeState<'_>) {
    // Snapshot first_frame before entering the closures (ChromeState is
    // borrowed mutably inside them). Same scoping rule as build_notes_panel:
    // collapsing_set_open must run inside the same scroll scope as collapsing.
    let first_frame = st.first_frame;
    st.first_frame = false;

    panel_title(f, "FAVORITES");
    f.column_ex(
        &LayoutOpts {
            flex: 1.0,
            gap: PANEL_ROW_GAP,
            pad: PANEL_PAD,
            cross: Align::Stretch,
            ..Default::default()
        },
        |f| {
            // Inline "new group" field. lens's textfield owns the editing
            // (cursor, selection, IME); the host forwards keystrokes to it
            // each frame via the per-frame `Input`. The Create button
            // commits the buffer; an empty name is a no-op (the host
            // validates).
            f.row(|f| {
                f.size_next(SEARCH_FIELD_W, 0.0);
                f.textfield("New group", st.group_edit_buf);
                if f.response().hovered {
                    *st.cursor_over_text_input = true;
                }
                if f.response().focused {
                    *st.group_edit_focused = true;
                } else if !*st.cursor_over_text_input {
                    // If nothing text-input-shaped is hovered and the field
                    // lost focus, mirror that. Cheap to do every frame.
                    *st.group_edit_focused = false;
                }
                if f.icon_button(Icon::Plus) {
                    let name = st.group_edit_buf.as_str().to_string();
                    if !name.trim().is_empty() {
                        st.actions.push(Action::CreateGroup(name));
                        st.group_edit_buf.set("");
                    }
                }
            });

            f.flex(1.0);
            f.scroll("favorites-list", |f| {
                if st.groups.is_empty() {
                    sidebar_child_label(f, "No groups yet");
                    sidebar_child_label(f, "Type a name above and press +");
                    return;
                }
                // Seed every group section expanded on the first frame so the
                // user sees the contents immediately on first visit. The
                // collapsing id is the group name itself (scoped via
                // `collapsing_scoped`'s push_id), so it stays stable across
                // count-suffix changes in the label.
                if first_frame {
                    for grp in &st.groups {
                        f.collapsing_scoped_set_open(&grp.name, &grp.name, true);
                    }
                }
                // Snapshot each group's render data up front so the
                // collapsing closure can capture `st` mutably (it pushes to
                // `st.actions`) without fighting the immutable borrow from
                // `&st.groups`. The snapshot is small (titles + flags).
                let group_snapshots: Vec<(String, Vec<NoteRow>)> = st
                    .groups
                    .iter()
                    .map(|grp| (grp.name.clone(), grp.notes.clone()))
                    .collect();
                let current = st.current;
                let mut last = true;
                for (name, notes) in &group_snapshots {
                    if !last {
                        f.spacer(PANEL_GROUP_GAP);
                    }
                    last = false;
                    let header = if notes.is_empty() {
                        name.clone()
                    } else {
                        format!("{name} ({})", notes.len())
                    };
                    let name_clone = name.clone();
                    let notes_clone = notes.clone();
                    f.collapsing_scoped(name, &header, |f| {
                        if notes_clone.is_empty() {
                            sidebar_child_label(f, "Empty group");
                        }
                        for note in &notes_clone {
                            let label = note_label(note.display_title(), note.dirty);
                            if sidebar_note_row(
                                f,
                                st,
                                note.id,
                                &label,
                                current == Some(note.id),
                                false,
                                Some(name_clone.as_str()),
                            ) {
                                st.actions.push(Action::OpenNote(note.id));
                            }
                        }
                    });
                    // Right-click on the collapsing header (the response
                    // carries the header's prev-frame interaction flags) →
                    // push a Delete-group action. Rename is deferred until a
                    // dedicated inline-edit flow lands; the host accepts the
                    // action but no UI emits it yet.
                    let r = f.response();
                    if r.right_clicked {
                        st.actions.push(Action::DeleteGroup(name.clone()));
                    }
                }
            });
        },
    );
}

/// The note-switcher panel. Drawn inline at the top of the main region (a
/// modal-like floating layer would require lens overlay plumbing; an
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
/// The text is intentionally short: a single row in lens overflows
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
    // A trash-preview notice is surfaced the same way so the user understands
    // why their keystrokes don't land.
    let left = if let Some(n) = st.notice {
        format!("⚠ {n}")
    } else if st.viewing_trash {
        "Trash preview · read-only".to_string()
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
    let right = if st.viewing_trash {
        "Read-only"
    } else {
        match *st.view {
            View::Editor if st.settings.source_mode => "Source",
            View::Editor => "Preview",
            View::Settings => "Settings",
        }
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
                    cross: Align::Center,
                    ..Default::default()
                },
                |f| {
                    f.spacer(8.0);
                    f.label_compact_sized(&left, 11.0);
                    // Flex spacer absorbs any slack between the two labels so
                    // they sit at the window edges without overflowing.
                    f.flex(1.0);
                    f.spacer(0.0);
                    f.label_compact_sized(right, 11.0);
                    f.spacer(8.0);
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
}

/// Render one borderless selectable row. Returns `true` on left-click (so the
/// caller can open the note). Right-click opens the context menu overlay in
/// place: chrome owns the overlay lifecycle (open via [`Frame::overlay_open`],
/// dismissed by lens's click-outside / the host's Escape handler).
///
/// `in_trash` flips the context menu between Alias / Trash (active notes) and
/// Restore / Delete permanently (trashed notes). `in_group` is `Some(name)`
/// when the row lives under a Favorites panel group — the menu then offers
/// "Remove from <name>" alongside the standard entries.
fn sidebar_note_row(
    f: &mut Frame,
    st: &mut ChromeState<'_>,
    id: NoteId,
    label: &str,
    selected: bool,
    in_trash: bool,
    in_group: Option<&str>,
) -> bool {
    if st.context_menu.is_editing() && st.context_menu.target == Some(id) {
        let label = alias_edit_label(st.context_menu);
        sidebar_note_row_body(f, &label, true);
        sidebar_child_label(f, "Enter save · Esc cancel");
        return false;
    }

    let clicked = sidebar_note_row_body(f, label, selected);
    // `f.response()` carries the just-built selectable's interaction flags,
    // including `right_clicked`.
    let r = f.response();
    if r.right_clicked {
        // Record the target and anchor; the actual overlay_open happens
        // in `build_context_menu` so the overlay id is hashed in the same
        // scope where the overlay is rendered (lens ids are scoped).
        st.context_menu.open(
            id,
            in_trash,
            in_group,
            Rect {
                x: st.cursor.0,
                y: st.cursor.1,
                w: 1.0,
                h: 1.0,
            },
        );
    }
    clicked
}

fn sidebar_new_note_placeholder(f: &mut Frame, st: &mut ChromeState<'_>) {
    sidebar_note_row_body(f, "New note", true);
    if f.response().right_clicked {
        // This row has no NoteId, so suppress the background menu rather
        // than exposing note actions for a non-persisted buffer.
        st.panel_menu_open = false;
    }
}

fn sidebar_child_label(f: &mut Frame, label: &str) {
    f.size_next(NOTE_ROW_W, 24.0);
    f.row_ex(
        &LayoutOpts {
            width: NOTE_ROW_W,
            height: 24.0,
            cross: Align::Center,
            ..Default::default()
        },
        |f| {
            f.label_sized(label, 12.0);
        },
    );
}

fn sidebar_note_row_body(f: &mut Frame, label: &str, selected: bool) -> bool {
    f.size_next(NOTE_ROW_W, NOTE_ROW_H);
    f.selectable(label, selected)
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

/// Stable overlay id for the panel empty-space context menu (right-click in
/// the sidebar background, not on a row).
pub const PANEL_MENU_ID: &str = "panel-context-menu";

const MENU_ROW_H: f32 = 40.0;
const MENU_MIN_W: f32 = 220.0;

fn context_menu_opts(theme: Theme) -> OverlayOpts {
    OverlayOpts {
        gap: 0.0,
        pad: 4.0,
        cross: Align::Stretch,
        bg: if theme.is_dark() {
            Color::rgba(0x20, 0x20, 0x20, 0xff)
        } else {
            Color::rgba(0xff, 0xff, 0xff, 0xff)
        },
        border: if theme.is_dark() {
            Color::rgba(0x35, 0x35, 0x35, 0xff)
        } else {
            Color::rgba(0xd8, 0xd8, 0xd8, 0xff)
        },
        border_width: 1.0,
        radius: 8.0,
        min_width: MENU_MIN_W,
    }
}

fn menu_item(f: &mut Frame, label: &str) -> bool {
    f.size_next(0.0, MENU_ROW_H);
    f.selectable(label, false)
}

/// Panel empty-space context menu. Shown when the user right-clicks the
/// sidebar background (not a row). Host sets `panel_menu_open` +
/// `panel_menu_anchor`; this opens the overlay, renders "New Note", and
/// pushes [`Action::NewNote`] on click. lens dismisses on click-outside.
fn build_panel_menu(f: &mut Frame, st: &mut ChromeState<'_>) {
    // Mutual exclusion: if a row's right-click opened the context menu
    // this frame, suppress the empty-space menu. A single right-click
    // should only ever open one menu.
    if st.panel_menu_open && !st.context_menu.opened_this_frame {
        f.overlay_open(PANEL_MENU_ID);
    }
    st.panel_menu_open = false;
    let opts = context_menu_opts(f.theme());
    let mut close = false;
    f.overlay(PANEL_MENU_ID, st.panel_menu_anchor, &opts, |f| {
        if menu_item(f, "New Note") {
            st.actions.push(Action::NewNote);
            close = true;
        }
    });
    if close {
        f.overlay_close(PANEL_MENU_ID);
    }
}

/// Render the right-click context menu as a lens overlay. The overlay is
/// anchored at `context_menu.anchor` (the row's rect) and shows Alias / Trash
/// for active notes, or Restore / Delete permanently for trashed notes.
///
/// Open/close is owned by chrome via [`Frame::overlay_open`] /
/// [`Frame::overlay_close`]; lens dismisses the overlay automatically on
/// click-outside, which we detect here to resync `context_menu`. The host
/// handles `Escape` (closing the overlay) and the editing keystrokes (since
/// wisp routes keyboard input itself, not through lens's textfield).
fn build_context_menu(f: &mut Frame, st: &mut ChromeState<'_>) {
    // Open only for an explicit sidebar-row right-click. If lens closed
    // the overlay via click-outside, `target` may still be set at the start
    // of the next frame; blindly reopening here would undo that dismissal.
    if st.context_menu.open_overlay {
        if st.context_menu.is_open() && !f.overlay_is_open(CTX_MENU_ID) {
            // Open the overlay from the same scope that renders it. lens's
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

    // If lens dismissed the overlay (click-outside) but our state still
    // thinks it's open, resync so the next right-click starts clean.
    if !overlay_open {
        if st.context_menu.is_open() {
            st.context_menu.close();
        }
        return;
    }
    // Overlay is open in lens — make sure our state matches. (Can happen
    // if `context_menu.close()` ran on this frame but the overlay was still
    // open from a prior frame.)
    if !st.context_menu.is_open() {
        f.overlay_close(CTX_MENU_ID);
        return;
    }

    let opts = context_menu_opts(f.theme());
    f.overlay(CTX_MENU_ID, st.context_menu.anchor, &opts, |f| {
        // Context-menu entries are flat rows, not filled buttons. Trash
        // targets get Restore / Delete permanently; active notes get the
        // usual Alias / Trash pair.
        if st.context_menu.target_in_trash {
            if menu_item(f, "Restore") {
                let id = st.context_menu.target.expect("menu requires a target note");
                st.actions.push(Action::RestoreNote(id));
                st.context_menu.close();
                st.context_menu.close_overlay = true;
            }
            if menu_item(f, "Delete permanently") {
                let id = st.context_menu.target.expect("menu requires a target note");
                st.actions.push(Action::DeletePermanently(id));
                st.context_menu.close();
                st.context_menu.close_overlay = true;
            }
        } else {
            if menu_item(f, "Alias") {
                // Pre-fill with the existing alias (or the row's derived
                // title) so the user starts from something recognizable.
                let id = st.context_menu.target.expect("menu requires a target note");
                let initial = note_title_for(st, id).unwrap_or_default();
                st.context_menu.begin_editing(&initial);
            }
            if menu_item(f, "Trash") {
                let id = st.context_menu.target.expect("menu requires a target note");
                st.actions.push(Action::TrashNote(id));
                st.context_menu.close();
                st.context_menu.close_overlay = true;
            }
            // Favorites group entries. If the row was right-clicked inside a
            // group, offer "Remove from <group>"; otherwise offer "Add to
            // <group>" for every existing group. A trashed row never gets
            // these — group membership is for active notes.
            let id = st.context_menu.target.expect("menu requires a target note");
            if let Some(group) = st.context_menu.target_group.as_deref() {
                let label = format!("Remove from {group}");
                if menu_item(f, &label) {
                    st.actions
                        .push(Action::RemoveFromGroup(id, group.to_string()));
                    st.context_menu.close();
                    st.context_menu.close_overlay = true;
                }
            } else {
                for grp in &st.groups {
                    let in_group = grp.notes.iter().any(|n| n.id == id);
                    let label = if in_group {
                        format!("✓ Add to {}", grp.name)
                    } else {
                        format!("Add to {}", grp.name)
                    };
                    if menu_item(f, &label) {
                        st.actions.push(Action::AddToGroup(id, grp.name.clone()));
                        st.context_menu.close();
                        st.context_menu.close_overlay = true;
                    }
                }
            }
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

/// Best-effort lookup of a note's display title from the chrome's current
/// frame state — used to pre-fill the alias editor. Returns the derived title
/// when no alias is set.
fn note_title_for(st: &ChromeState<'_>, id: NoteId) -> Option<String> {
    st.notes
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.display_title().to_string())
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

fn settings_surface(theme: Theme) -> Color {
    if theme.is_dark() {
        Color::rgba(0x20, 0x20, 0x20, 0xff)
    } else {
        Color::rgba(0xff, 0xff, 0xff, 0xff)
    }
}

fn settings_nav_surface(theme: Theme) -> Color {
    if theme.is_dark() {
        Color::rgba(0x1d, 0x1d, 0x1d, 0xff)
    } else {
        Color::rgba(0xf3, 0xf3, 0xf1, 0xff)
    }
}

fn settings_row(f: &mut Frame, label: &str, body: impl FnOnce(&mut Frame)) {
    f.size_next(SETTINGS_BODY_W - SETTINGS_PAD * 2.0, SETTINGS_ROW_H);
    f.row_ex(
        &LayoutOpts {
            width: SETTINGS_BODY_W - SETTINGS_PAD * 2.0,
            height: SETTINGS_ROW_H,
            gap: 12.0,
            cross: Align::Center,
            ..Default::default()
        },
        |f| {
            f.size_next(SETTINGS_LABEL_W, SETTINGS_ROW_H);
            f.label_sized(label, 14.0);
            f.size_next(SETTINGS_CONTROL_W, 0.0);
            body(f);
        },
    );
    f.separator();
}

fn settings_checkbox_row(
    f: &mut Frame,
    id: &str,
    label: &str,
    help: Option<&str>,
    value: &mut bool,
) {
    let h = if help.is_some() { 68.0 } else { SETTINGS_ROW_H };
    f.size_next(SETTINGS_BODY_W - SETTINGS_PAD * 2.0, h);
    f.row_ex(
        &LayoutOpts {
            width: SETTINGS_BODY_W - SETTINGS_PAD * 2.0,
            height: h,
            gap: 12.0,
            cross: Align::Center,
            ..Default::default()
        },
        |f| {
            f.size_next(SETTINGS_LABEL_W, h);
            f.column_ex(
                &LayoutOpts {
                    gap: 4.0,
                    ..Default::default()
                },
                |f| {
                    f.label_sized(label, 14.0);
                    if let Some(help) = help {
                        f.label_compact_sized(help, 11.0);
                    }
                },
            );
            f.size_next(24.0, 24.0);
            f.checkbox(id, value);
        },
    );
    f.separator();
}

fn settings_page(f: &mut Frame, st: &mut ChromeState<'_>) {
    let theme = f.theme();
    f.column_ex(
        &LayoutOpts {
            pad: 28.0,
            cross: Align::Start,
            ..Default::default()
        },
        |f| {
            f.size_next(SETTINGS_PANEL_W, 0.0);
            f.row_ex(
                &LayoutOpts {
                    width: SETTINGS_PANEL_W,
                    bg: settings_surface(theme),
                    radius: 8.0,
                    cross: Align::Stretch,
                    ..Default::default()
                },
                |f| {
                    f.column_ex(
                        &LayoutOpts {
                            width: SETTINGS_NAV_W,
                            pad: 8.0,
                            gap: 4.0,
                            bg: settings_nav_surface(theme),
                            ..Default::default()
                        },
                        |f| {
                            f.size_next(SETTINGS_NAV_W - 16.0, 34.0);
                            f.selectable("General", true);
                            f.size_next(SETTINGS_NAV_W - 16.0, 34.0);
                            f.selectable("Appearance", false);
                            f.size_next(SETTINGS_NAV_W - 16.0, 34.0);
                            f.selectable("Editor", false);
                            f.size_next(SETTINGS_NAV_W - 16.0, 34.0);
                            f.selectable("Sidebar", false);
                            f.size_next(SETTINGS_NAV_W - 16.0, 34.0);
                            f.selectable("Storage", false);
                        },
                    );

                    f.column_ex(
                        &LayoutOpts {
                            width: SETTINGS_BODY_W,
                            pad: SETTINGS_PAD,
                            gap: 0.0,
                            cross: Align::Stretch,
                            ..Default::default()
                        },
                        |f| {
                            f.label_compact_sized("General", 16.0);
                            f.spacer(SETTINGS_SECTION_GAP);
                            f.separator();

                            let mut theme_sel = match st.settings.theme {
                                ThemeMode::Light => 0,
                                ThemeMode::Dark => 1,
                                ThemeMode::Auto => 2,
                            };
                            let theme_items = ["Light", "Dark", "System"];
                            settings_row(f, "Appearance", |f| {
                                f.dropdown("Appearance##theme", &mut theme_sel, &theme_items);
                            });
                            st.settings.theme = match theme_sel {
                                1 => ThemeMode::Dark,
                                2 => ThemeMode::Auto,
                                _ => ThemeMode::Light,
                            };

                            let mut fam_sel = match st.settings.font_family {
                                FontFamily::Sans => 0,
                                FontFamily::Serif => 1,
                                FontFamily::Mono => 2,
                            };
                            let fam_items = ["Sans", "Serif", "Mono"];
                            settings_row(f, "Font family", |f| {
                                f.dropdown("Font family##font", &mut fam_sel, &fam_items);
                            });
                            st.settings.font_family = match fam_sel {
                                1 => FontFamily::Serif,
                                2 => FontFamily::Mono,
                                _ => FontFamily::Sans,
                            };

                            let mut size_sel =
                                nearest_preset_index(&FONT_SIZES, st.settings.font_size);
                            let size_items: Vec<String> =
                                FONT_SIZES.iter().map(|s| format!("{s:.0}")).collect();
                            let size_refs: Vec<&str> =
                                size_items.iter().map(|s| s.as_str()).collect();
                            settings_row(f, "Body text size", |f| {
                                f.dropdown("Body text size##font-size", &mut size_sel, &size_refs);
                            });
                            let idx = (size_sel as usize).min(FONT_SIZES.len() - 1);
                            st.settings.font_size = FONT_SIZES[idx];

                            settings_row(f, "Line height", |f| {
                                f.slider(
                                    "Line height##line-height",
                                    &mut st.settings.line_height,
                                    MIN_LINE_HEIGHT,
                                    MAX_LINE_HEIGHT,
                                );
                            });
                            settings_row(f, "Page width", |f| {
                                f.slider(
                                    "Page width##page-width",
                                    &mut st.settings.page_width,
                                    MIN_PAGE_WIDTH,
                                    MAX_PAGE_WIDTH,
                                );
                            });

                            f.spacer(SETTINGS_SECTION_GAP);
                            f.label_compact_sized("Editor", 16.0);
                            f.spacer(SETTINGS_SECTION_GAP);
                            f.separator();

                            let mut tab_sel =
                                nearest_preset_index(&TAB_WIDTHS, st.settings.tab_width);
                            let tab_items: Vec<String> =
                                TAB_WIDTHS.iter().map(|w| format!("{w:.0}")).collect();
                            let tab_refs: Vec<&str> =
                                tab_items.iter().map(|w| w.as_str()).collect();
                            settings_row(f, "Tab width", |f| {
                                f.dropdown("Tab width##tab-width", &mut tab_sel, &tab_refs);
                            });
                            let tab_idx = (tab_sel as usize).min(TAB_WIDTHS.len() - 1);
                            st.settings.tab_width = TAB_WIDTHS[tab_idx];

                            settings_checkbox_row(
                                f,
                                "##code-line-numbers",
                                "Code line numbers",
                                None,
                                &mut st.settings.code_line_numbers,
                            );
                            settings_checkbox_row(
                                f,
                                "##show-invisibles",
                                "Show invisible spaces",
                                None,
                                &mut st.settings.show_invisibles,
                            );
                            settings_checkbox_row(
                                f,
                                "##source-mode",
                                "Source mode",
                                Some("Show Markdown markup in the editor."),
                                &mut st.settings.source_mode,
                            );
                            settings_checkbox_row(
                                f,
                                "##auto-pair",
                                "Auto-pair brackets and quotes",
                                None,
                                &mut st.settings.auto_pair,
                            );
                            settings_checkbox_row(
                                f,
                                "##word-count",
                                "Show word count",
                                None,
                                &mut st.settings.show_word_count,
                            );
                            settings_checkbox_row(
                                f,
                                "##sidebar-expanded",
                                "Start with sidebar expanded",
                                None,
                                &mut st.settings.sidebar_expanded,
                            );

                            let mut startup_sel = match st.settings.startup {
                                StartupMode::LastNote => 0,
                                StartupMode::NewNote => 1,
                            };
                            let startup_items = ["Last note", "New note"];
                            settings_row(f, "On launch", |f| {
                                f.dropdown("On launch##startup", &mut startup_sel, &startup_items);
                            });
                            st.settings.startup = if startup_sel == 1 {
                                StartupMode::NewNote
                            } else {
                                StartupMode::LastNote
                            };

                            f.spacer(SETTINGS_SECTION_GAP);
                            f.label_compact_sized("Storage", 16.0);
                            f.spacer(SETTINGS_SECTION_GAP);
                            f.separator();
                            settings_row(f, "Data directory", |f| {
                                f.label_compact_sized(st.data_dir, 12.0);
                            });

                            f.spacer(SETTINGS_SECTION_GAP);
                            f.row_ex(
                                &LayoutOpts {
                                    gap: 8.0,
                                    cross: Align::Center,
                                    ..Default::default()
                                },
                                |f| {
                                    if f.button("Reset") {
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
                },
            );
        },
    );
}

#[cfg(test)]
mod favorites_tests {
    use super::*;

    #[test]
    fn panel_tab_defaults_to_notes() {
        // Re-expanding after a collapse always lands on Notes; the host
        // relies on `Default` producing that value.
        assert_eq!(PanelTab::default(), PanelTab::Notes);
    }
}

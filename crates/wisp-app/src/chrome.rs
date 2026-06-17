//! The app chrome — a VS Code-style collapsible sidebar and a settings page —
//! built with flux-ui (immediate mode) on top of the same flux canvas the
//! editor paints into.
//!
//! flux-ui owns the sidebar (an always-visible activity strip plus a note-list
//! panel toggled from the notes icon) and the settings page; wisp's own page
//! painter draws the document into the region to the right (see
//! [`crate::page`]). The split is by fixed widths so the app knows the editor's
//! origin without querying flux-ui's layout: [`sidebar_width`].

use flux_ui::{Frame, Icon, Theme};

use wisp_core::settings::{MAX_FONT_SIZE, MIN_FONT_SIZE};
use wisp_core::{NoteId, Settings};

/// Width of the always-visible activity strip, logical pixels.
pub const STRIP_W: f32 = 48.0;
/// Width of the note-list panel shown when the sidebar is expanded.
pub const PANEL_W: f32 = 210.0;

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
    theme.with_corner_radius(4.0).with_border_width(1.0)
}

/// A request from the chrome to be applied by the app after the frame (kept
/// out of the build closure so it doesn't need the store/editor).
pub enum Action {
    OpenNote(NoteId),
    ToggleSidebar,
}

/// One note row rendered by the sidebar.
pub struct NoteRow {
    pub id: NoteId,
    pub title: String,
    pub dirty: bool,
}

/// Note-search palette state. Lives on `ChromeState` so the build closure can
/// paint it as a flux-ui overlay without poking the store itself.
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

/// Everything the chrome reads or mutates for one frame.
pub struct ChromeState<'a> {
    pub view: &'a mut View,
    pub expanded: bool,
    pub settings: &'a mut Settings,
    pub working_notes: &'a [NoteRow],
    pub history_notes: &'a [(NoteId, String)],
    /// Dirty note currently open in the editor, highlighted in Working.
    pub working_current: Option<NoteId>,
    /// Saved note currently open in the editor, highlighted in History.
    pub history_current: Option<NoteId>,
    pub data_dir: &'a str,
    pub palette: &'a mut PaletteState,
    pub actions: &'a mut Vec<Action>,
}

/// Build one frame of chrome: activity strip, optional note-list panel, and the
/// main region (settings page, or empty so wisp paints the editor there).
pub fn build(f: &mut Frame, st: &mut ChromeState<'_>) {
    // The implicit root is a column, so grow the chrome row to the full window
    // height; otherwise it collapses to its content and the strip can't reach
    // the bottom edge (where the settings gear lives).
    f.flex(1.0);
    f.row(|f| {
        // --- activity strip (always visible) -------------------------------
        // Flat, VS Code-style icons: transparent until hovered, with the
        // current view highlighted (accent glyph + left accent bar).
        f.size_next(STRIP_W, 0.0);
        f.column(|f| {
            f.size_next(STRIP_W, STRIP_W);
            if f.icon_button_active(Icon::FileText, *st.view == View::Editor) {
                if *st.view == View::Editor {
                    st.actions.push(Action::ToggleSidebar);
                } else {
                    *st.view = View::Editor;
                    if !st.expanded {
                        st.actions.push(Action::ToggleSidebar);
                    }
                }
            }
            f.spacer(6.0);
            // Push the settings gear to the bottom of the strip.
            f.flex(1.0);
            f.spacer(0.0);
            f.size_next(STRIP_W, STRIP_W);
            if f.icon_button_active(Icon::Settings, *st.view == View::Settings) {
                *st.view = View::Settings;
            }
        });

        // --- note-list panel (collapsible) ---------------------------------
        if st.expanded {
            f.size_next(PANEL_W, 0.0);
            f.column(|f| {
                f.title("Notes");
                f.separator();
                f.scroll("note-list", |f| {
                    f.collapsing("WORKING", |f| {
                        if st.working_notes.is_empty() {
                            sidebar_child_label(f, "No active notes");
                        }
                        for note in st.working_notes {
                            let label = note_label(&note.title, note.dirty);
                            if sidebar_note_row(f, &label, st.working_current == Some(note.id)) {
                                st.actions.push(Action::OpenNote(note.id));
                            }
                        }
                    });

                    f.separator();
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
                            // Borderless, full-width nav rows (VS Code-style):
                            // the open note stays highlighted, the rest are
                            // flat.
                            if sidebar_note_row(f, label, st.history_current == Some(*id)) {
                                st.actions.push(Action::OpenNote(*id));
                            }
                        }
                    });
                });
            });
        }

        // --- main region ---------------------------------------------------
        f.flex(1.0);
        f.column(|f| {
            if st.palette.open {
                build_palette(f, st);
                f.separator();
            }
            if *st.view == View::Settings {
                settings_page(f, st);
            }
            // View::Editor: left empty; wisp's page painter draws here.
        });
    });
}

/// The note-switcher panel. Drawn inline at the top of the main region (a
/// modal-like floating layer would require flux-ui overlay plumbing; an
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
            let label = note_label(&row.title, row.dirty);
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

fn sidebar_note_row(f: &mut Frame, label: &str, selected: bool) -> bool {
    let mut clicked = false;
    f.row(|f| {
        f.spacer(22.0);
        clicked = f.selectable(label, selected);
    });
    clicked
}

fn sidebar_child_label(f: &mut Frame, label: &str) {
    f.row(|f| {
        f.spacer(22.0);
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

fn settings_page(f: &mut Frame, st: &mut ChromeState<'_>) {
    f.title("Settings");
    f.separator();

    f.label("Appearance");
    let mut theme_sel = if st.settings.dark { 1 } else { 0 };
    f.radio("Light", &mut theme_sel, 0);
    f.radio("Dark", &mut theme_sel, 1);
    st.settings.dark = theme_sel == 1;

    f.spacer(10.0);
    f.label("Editor");
    f.slider(
        "Body text size",
        &mut st.settings.font_size,
        MIN_FONT_SIZE,
        MAX_FONT_SIZE,
    );

    f.spacer(10.0);
    f.label("Sidebar");
    f.checkbox(
        "Start with sidebar expanded",
        &mut st.settings.sidebar_expanded,
    );

    f.spacer(10.0);
    f.label("Storage");
    f.label(st.data_dir);
    f.label("Notes are managed for you — no files to maintain.");
}

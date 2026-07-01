# Components

The chrome is one `build` function that composes several named regions. This
page catalogs each region: where it lives, what state it reads, and how it
behaves. The geometry each region occupies is in [Layout](layout.md); the
mechanics of how actions and overlays move between regions are in
[Interaction](interaction.md).

## Activity strip

The always-visible leftmost column (`STRIP_W` = 48 px). It is a VS Code-style
**activity bar** on its own background surface: flat icon buttons that are
transparent at rest, gain a subtle fill on hover, and show a steady background
tint for the active view.

| Icon | `Icon` variant | Effect |
|------|----------------|--------|
| File text | `Icon::FileText` | Toggle the panel; or, from settings, return to the editor |
| Search | `Icon::Search` | Toggle the [sidebar quick-filter](#sidebar-quick-filter) |
| Settings | `Icon::Settings` | Open the [settings page](#settings-page) (pinned to the strip's bottom) |

The strip is a `column` whose last child is `flex(1.0)` followed by the gear, so
the gear is pushed to the bottom edge and the navigation icons sit at the top.

## Note-list panel

The collapsible column to the right of the strip (`PANEL_W` = 232 px), shown
only when `expanded`. It paints a panel background distinct from the strip and
editor region, then renders a compact title row (`NOTES` for the note list or
`SEARCH` for quick-filter mode). The note-list body contains two `collapsing`
groups inside one `scroll` keyed `"note-list"`:

- **NOTES** — every active note, most-recently-modified first. The host
  supplies them as `NoteRow`s; dirty rows carry `NoteRow::dirty` and render
  with `*`. When the editor holds a brand-new unsaved buffer, this group
  starts with a selected `New note` placeholder that is not part of the
  persisted note list.
- **TRASH** — trashed notes, as `(NoteId, String)` title pairs.

Each note renders as a fixed-width `selectable` row via `sidebar_note_row`, so
hover fills align with the panel instead of shrinking to the title text. The
row matching `current` (the note open in the editor) is highlighted. A left
click pushes `Action::OpenNote(id)`; a right click opens the
[context menu](#context-menu) overlay anchored at that row's rect.

The `New note` placeholder renders as a selected row for orientation only. It
has no `NoteId`, so it does not open the note context menu and is replaced by
a real row after the first edit persists the note.

Trash rows render the same way and pass `in_trash = true` to
`sidebar_note_row`. Left click opens the trashed note as a read-only preview
(the host's `viewing_trash` flag suppresses edits; the status bar shows
"Trash preview · read-only"). Right click opens the context menu with
**Restore** / **Delete permanently** instead of **Alias** / **Trash**.

When a group has no visible rows the panel shows a muted child label —
`"No notes yet"`, `"Trash is empty"`, or `"No matches"` if a filter is active.

### Sidebar quick-filter

`SidebarSearch` is an inline filter toggled from the strip's search icon. While
the search field is focused, the host routes printable keystrokes, IME preedit,
IME commits, and `Backspace` into `query`, and the panel filters the unified
notes list through `matches_query` (case-insensitive substring over title,
alias, and body; empty query keeps the results area blank). The search view has
its own `SEARCH` title row and a bordered search field; a close `✕` in the
field row dismisses it without reaching back to the strip. It is distinct from
the [palette](#note-palette): the filter stays inline and only narrows the rows
already shown, while the palette is a `Ctrl+P` modal over *all* notes.

## Settings page

The main-region content when `View::Settings` is active. Built by
`settings_page`, it groups preferences under labeled sections using lens
widgets:

| Section | Widget | Bound state |
|---------|--------|-------------|
| Appearance | `radio` Light / Dark / Match system | `Settings::theme` (`ThemeMode`) |
| Appearance | `slider` "Body text size" | `Settings::font_size` (clamped to `MIN_FONT_SIZE`..`MAX_FONT_SIZE`) |
| Appearance | `radio` Sans / Serif / Mono | `Settings::font_family` (`FontFamily`) |
| Appearance | `slider` "Line height" | `Settings::line_height` (clamped to `MIN_LINE_HEIGHT`..`MAX_LINE_HEIGHT`) |
| Appearance | `slider` "Page width" | `Settings::page_width` (clamped to `MIN_PAGE_WIDTH`..`MAX_PAGE_WIDTH`) |
| Editor | `slider` "Tab width (spaces)" | `Settings::tab_width` (clamped to `MIN_TAB_WIDTH`..`MAX_TAB_WIDTH`) |
| Editor | `checkbox` / `radio` (line numbers, invisibles, auto-pair, word count, startup mode) | the matching `Settings` field |
| Sidebar | `checkbox` "Start with sidebar expanded" | `Settings::sidebar_expanded` |
| Storage | `label` (read-only) | `data_dir` |

`Esc` (handled by the host) returns to the editor. The settings fields
themselves are documented in the [API reference](../../reference/api.md).

## Status bar

A thin strip pinned to the bottom of the main region (`STATUS_BAR_H` = 30 px).
It is always present but only carries editor-relevant text. The left label
combines the save state with word and character counts; the right label is a
short context cue.

| `SaveState` | Label |
|-------------|-------|
| `Saved` | `Saved` |
| `Modified` | `• Modified` |
| `InMemory` | `In memory (no store)` |

The right cue is `Ctrl+S save · Ctrl+F find` in the editor and
`Esc back to editor` in settings. Both labels are kept short because a
single-row label in lens overflows instead of truncating; a flex spacer
absorbs the slack between them.

## Note palette

`PaletteState` is a note-switcher drawn inline at the top of the main region
when `palette.open` is set. It is opened with `Ctrl+P` (host-owned) and renders:

1. A `title` "Switch note".
2. The current query as `> {query}`, or `Type to search…` when empty.
3. A `scroll` of `selectable` result rows (`palette.results`, most-recently-
   modified first), with `palette.selected` highlighted.
4. A footer hint: `Esc to close · Enter to open · ↑↓ to navigate`.

It is inline rather than a floating modal because a modal layer would need
overlay plumbing; keeping it inline leaves the keyboard model entirely in
wisp's hands. The host owns the query buffer, arrow-key navigation, and match
computation against the store.

## Find bar

`FindState` is an in-note find/replace bar drawn inline at the top of the main
region when `find.open` is set (toggled with `Ctrl+F`). It shows the query, the
match counter (`current/total`, `0/0` when none), an optional replace row
(toggled by `Ctrl+H` or the `Replace…` button), and Prev / Next / Replace /
All buttons.

The host recomputes `matches` (byte ranges in the editor body) whenever the
query or body changes via `FindState::recompute` — case-insensitive plain
substring, no regex. The focused match is painted by the page painter in a
stronger accent; `FindState::highlights_for` produces the `Highlight` list the
painter consumes. See [Interaction](interaction.md#find-bar) for the keyboard
map.

## Context menu

`ContextMenuState` is a right-click menu over a sidebar note row, rendered as a
lens **overlay** anchored at the row's rect. The `target_in_trash` flag picks
which set of entries the menu shows. It is a small state machine:

| State | `target` | `editing` | Shown |
|-------|----------|-----------|-------|
| Closed | `None` | — | Nothing |
| Menu (active note) | `Some(id)` | `false` | Flat `Alias` / `Trash` rows |
| Menu (trashed note) | `Some(id)` | `false` | Flat `Restore` / `Delete permanently` rows |
| Editing | `Some(id)` | `true` | Inline alias editor in the sidebar row |

`Alias` pre-fills the inline editor with the existing alias or the derived
title; the row shows a caret, IME pre-edit text, and an Enter/Esc hint. Enter
commits through the host (empty text clears the alias). `Trash` pushes
`Action::TrashNote(id)`. `Restore` pushes `Action::RestoreNote(id)` (moves
the note back to the active list); `Delete permanently` pushes
`Action::DeletePermanently(id)` (removes the note from the store,
irreversible). The
overlay's open/close lifecycle is owned by chrome via `Frame::overlay_open` /
`overlay_close` keyed `CTX_MENU_ID`; lens auto-dismisses it on click-outside,
which chrome detects and resyncs from. Aliases themselves are documented in
[ADR-0010](../../adr/0010-sqlite-store.md).

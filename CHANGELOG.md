# Changelog

User-visible changes to wisp. This project follows semantic versioning; while
pre-1.0, minor versions may include breaking changes.

## Unreleased

### Internals

- **Four-crate workspace: `wisp-md` extracted.** The Markdown stack — block
  parsing, inline spans, the caret-driven editor model, and Markdown → HTML
  export — moves from `wisp-core` into its own `wisp-md` crate. `wisp-core`
  is now just identity (`NoteId`, `Note`) + the store + user data
  (aliases / groups / settings). Neither `wisp-md` nor `wisp-core` depends
  on the other; `wisp-app` depends on both. The split drops a long-standing
  smell where the `Editor` held a whole `Note` (id + body + timestamps) and
  mutated `note.modified_ms` on every edit, even though nobody read that
  field — `Store::save` overwrites `modified_ms` from the file mtime
  anyway. `Editor::new` now takes a body buffer (`impl Into<String>`) and
  owns no identity; `Editor::empty()` is replaced by `Editor::default()`;
  `Editor::note()` / `note_mut()` are gone. Callers that previously relied
  on `editor.note().id` now keep the `Note` themselves (the `App` struct
  gained a `note` field paired with the editor via a small
  `set_editor_note` helper). See
  [ADR-0008](docs/adr/0008-extract-markdown-stack.md). Naming rationale: the
  crate is named after the **format/domain** it processes, not the editor
  — the editor is one replaceable consumer of the parsed view, alongside
  the page painter, the search indexer, and the exporter.
- **Store state consolidated in SQLite.** Notes, trash state, aliases,
  user-defined groups, and crash-recovery drafts now live in `wisp.db`.
  Media remain content-addressed files under `media/`, and settings/session
  remain in the config root. Existing `aliases`, `groups`, and
  `drafts/*.md` sidecars import automatically on first open and are then
  removed best-effort so stale files cannot overwrite later DB edits.

### Editor

- **New-note placeholder in Recents.** Starting a blank note now shows a
  selected `New note` placeholder at the top of Recents until the first edit
  persists the note as a real row. The empty editor also keeps an I-beam
  cursor and shows a muted `Start typing...` hint.
- **Stronger crash recovery for unsaved notes.** Dirty notes are now written
  to the crash-recovery draft table before they leave the active editor
  (switch note, start a new note, preview trash) and once more on normal
  window close. Autosave failures are surfaced in the status bar and retried
  instead of being silently marked complete.
- **Selection formatting toolbar.** Selecting text now shows a compact,
  rounded floating toolbar near the selection with rich-text actions for
  bold, italic, strikethrough, and inline code. These actions apply typed
  document marks directly instead of asking users to type Markdown syntax.
- **Exit code blocks with `Ctrl+Enter`.** Typing inside a fenced code
  block no longer boxes you in: `Ctrl+Enter` either appends a closing
  fence (matching the opener's backtick count) at the end of the block
  and lands the caret on a fresh line below, or — if the block already
  has a closer — jumps the caret past it. Outside a code block the
  shortcut behaves like a plain `Enter`, so it's safe to press
  habitually. The closing fence uses the same number of backticks as
  the opener, so 4-backtick "wrapper" fences keep working.

- **Source mode (`Ctrl+/`).** A single-keystroke toggle flips the editor
  between the default **preview** view (the WYSIWYG form — headings,
  bullets, bold, links, and images render live) and **source mode**,
  which shows every line's Markdown verbatim: `#`/`-`/`>` markers,
  `**bold**` / `` `code` `` / `[[wikilink]]` syntax, `![alt](src)`
  image source, and fenced-code opening/closing backticks. Code-block
  syntax highlighting and the gutter stay on in source mode. The choice
  persists in `settings` (`source_mode=…`) so it survives restarts, and
  there's a **Source mode** checkbox on the settings page. Useful for
  inspecting formatting, copy-pasting Markdown out, or editing markup
  the preview hides.
- **Paragraph breaks render again.** A blank line (`\n\n`) now paints as one
  empty row, so a double newline reads as a real paragraph break with a clear
  gap — distinct from a single `\n`, which stays a CommonMark soft-break and
  flows into the same wrapped line. A regression had collapsed blank lines to
  zero height, jamming paragraphs and headings against the text above them.
  Blank lines are now a fixed-height row whether or not the caret rests on
  them, so moving the caret onto or off a blank line no longer reflows the
  paragraphs below it.
- **Cleaner in-paragraph editing.** When the caret enters a paragraph, each
  source `\n` (a CommonMark soft break) keeps flowing inline with the text —
  the paragraph still wraps as one continuous block. The `\n` reveals as a
  `\n` glyph at its inline position only when the caret is adjacent (or in
  source mode). The caret / selection / click mapping is a direct 1:1 over
  source bytes.
- **Paragraph caret / click no longer off by one.** The inline renderer's
  `byte_to_x` table had a stray leading entry that shifted every
  `byte_to_x[N]` to mean byte `N-1`, so the caret painted one byte to the
  left of where it actually was and clicks landed one byte to the right.
  This also made the `\n`-reveal trigger feel misaligned when cursoring
  toward a source newline inside a paragraph.
- **Caret tracks the actual insertion byte.** The `byte_to_x` table had
  two bugs that made the caret visibly disagree with where text would be
  inserted: a stray leading entry that shifted every `byte_to_x[N]` to
  mean byte `N-1` (off-by-one — caret painted one byte to the left), and
  one entry per *char* rather than per *byte* in plain text (multi-byte
  UTF-8 / CJK / emoji — caret jumped to the wrong position or to the end
  of the line). Both are fixed. Markup-text bytes still share their
  element's start x (the caret snaps to the element boundary when the
  element's markers are hidden); this is a known precision trade-off to
  avoid per-byte shaping calls on every frame.
- **Enter at a paragraph soft break no longer splits the paragraph.** A
  paragraph's source lines are separated by single `\n`s (CommonMark soft
  breaks). Pressing Enter with the caret on one of those `\n`s used to
  insert another `\n`, producing `\n\n` and breaking the paragraph — the
  opposite of the soft-break model. Enter now steps past the `\n` to the
  next source line (no insertion, no save churn). A second Enter inserts
  `\n` on the next source line's content, producing `\n\n` and a real
  paragraph break, so double Enter at end of line still creates a paragraph
  gap. Enter at a `\n\n` boundary inserts normally so blank lines remain
  addable.
- **Unified inline-markup reveal.** `**bold**`, `` `code` ``, and
  `[[wikilink]]` now reveal their source markers the same way everywhere:
  only the element the caret is next to (within one source byte) draws its
  `**`, `` ` ``, or `[[`/`]]`; every other inline element on the same line
  renders styled with markers hidden. Previously a `**bold**` inside a
  bullet, blockquote, task item, or heading flipped the whole line to raw
  source as soon as the caret landed on it, while a `**bold**` inside a
  paragraph revealed per element — the two paths now share one renderer.
  Headings additionally pick up bold/code/link styling on non-caret lines
  (they previously drew the literal `**` markers). Source mode
  (`Ctrl+/`) still reveals every marker on every line.
- **Down-arrow no longer stalls.** Visual-line Up/Down stepped by the caret's
  glyph height, which is shorter than the row, so pressing Down often landed
  back inside the same row and the caret got stuck. It now steps by the row's
  true stride (a new page metric), so Down advances line-by-line symmetrically
  with Up.

### Sidebar

- **User-defined groups (Favorites).** A new **Star** icon on the activity
  strip opens a third sidebar tab — **Favorites** — where you collect notes
  into named groups of your own. Type a name in the panel's "New group"
  field and click **+** to create one; right-click any note (in any panel)
  for an **Add to \<group\>** entry per existing group; right-click a note
  inside a group for **Remove from \<group\>**; right-click a group header
  to delete it. Groups are pure presentation over the existing note store —
  joining or leaving one never moves a note — so the feature layers on top
  of the durable store without changing note bodies. A note may belong to
  any number of groups (or none), and trashed notes are filtered out of the
  panel automatically. Membership is stored in `wisp.db`; groups that lose
  their last member auto-evict.
- **Renamed notes panel title.** The Notes tab's panel header is now
  **ALL NOTES** instead of the redundant **NOTES** (the activity strip's
  FileText icon already carries the "notes" meaning; the panel title now
  describes the view — every active note, most-recent-first).
- **Unified notes list.** The sidebar's separate **Working** and **History**
  groups are merged into one flat list, sorted most-recently-modified first.
  Every note you start appears in the list immediately on first edit (no more
  "I created a note but can't find it"), and unsaved edits still show a `*`.
  The per-window "Working set" concept is gone — the close action and the
  "save before closing?" confirm dialog are removed with it. Trashing a note
  is now the only way to remove it from the list.
- **Session file simplification.** The `session` file no longer persists a
  `working=` line; only the last-active note id (`current=`) is recorded.
  Old session files migrate cleanly (the legacy line is ignored).
- **Trash preview and management.** Trashed notes are now left-clickable in
  the sidebar: they open in the editor as a read-only preview (status bar
  shows "Trash preview · read-only") so you can confirm what you're about
  to lose. Right-click a trashed row for **Restore** (move back to active
  notes) or **Delete permanently** (irreversible).

### loom

- **`Icon::Star`** added to the safe Rust wrapper (the C side already had
  `LOOM_ICON_STAR`; only the binding was missing).
- **`Frame::collapsing_scoped`** and **`Frame::collapsing_scoped_set_open`**
  added — like the existing `collapsing` / `collapsing_set_open` pair but
  with a separate identity (`id`) and visible `label`. Use these when the
  label is dynamic (e.g. a count suffix) so the open/collapsed state stays
  stable across label changes.
- **`Frame::push_id` / `Frame::pop_id`** exposed — the underlying id-stack
  primitives that `collapsing_scoped` is built on. Useful for disambiguating
  same-labelled widgets in a loop.

## 0.1.0 — 2026-06-20

The first tagged release. wisp remains pre-1.0: the on-disk format and CLI
are stable, but the library APIs and UI may still change between minor
versions.

### Production hardening

- **Durable saves.** Note, settings, alias, media, and draft writes now go
  through one `fsutil::write_atomic` that `fsync`s the file *and* the parent
  directory after rename, so a power loss right after `Ctrl+S` can no longer
  leave the new file full of zeros in the page cache.
- **Save failures are no longer silent.** A failed `Ctrl+S` or autosave
  surfaces a warning in the status bar (was: logged to stderr only, so a full
  disk looked like a successful save).
- **No more silent in-memory fallback.** If the store can't be opened, the
  status bar warns "editing in memory only"; if it's locked by another wisp
  instance, the app refuses to start instead of silently racing on
  `aliases`/`settings`.
- **Single-instance lock.** The editor takes an advisory exclusive lock on
  the store so a second instance fails fast rather than corrupting shared
  state. Read-only CLI paths (`--export`, `--png`) still open freely.
- **Path-traversal confinement.** Media references (`![…](media/…)`) can no
  longer resolve outside the store's `media/` directory.
- **HTML export scheme allowlist.** `[x](javascript:…)` and similar
  script-capable URLs are stripped on export so a note body can't become a
  stored-XSS payload in the exported HTML.
- **Crash logging.** A panic hook writes a timestamped, backtraced log into
  the config dir's `crashlogs/` (and stderr) before the `panic = "abort"`
  tears the process down, so a crash is no longer a silent disappearance.
- **Bounded memory.** Undo history gains a 64 MiB byte budget (on top of the
  200-step cap) so pasting a multi-megabyte log can't retain ~1 GiB of
  snapshots; the sidebar's body cache caps at 512 entries.
- **Faster search.** `Store::search` memoises note bodies by mtime, so a
  keystroke-by-keystroke palette query no longer re-reads every note file.
- **Crash-recovery integration test.** A store-level `save → crash → reopen
  → draft-wins` test exercises the autosave-recovery path end to end.
- **X11 support.** The Linux build now enables winit's X11 backend alongside
  Wayland and sets `WM_CLASS` for both, so the editor runs on X11 desktops
  (was: Wayland-only — launched and immediately crashed on X11).
- **Cross-platform CI.** The model/store track runs on Linux, macOS, and
  Windows; the full GUI track is now gating (was: `continue-on-error`).
- **Distributable build mode.** `WISP_RELEASE=1` (wisp's own rpath) plus
  `FLUX_USE_INSTALLED=1` (the flux `-sys` crates) produce a binary that links
  installed flux via pkg-config with no dev-tree rpath — the foundation for
  Linux packaging (see `docs/dev/release.md`).

### Added

- **Linux desktop identity and resources.** Linux installs now use the
  `com.hihusky.wisp` application id, matching the `.desktop`, icon, window
  class, and AppStream metainfo resources. The app also has a redesigned
  scalable SVG icon for desktop launchers.
- **Sidebar panel title and calmer surfaces.** The expanded sidebar now has a
  compact `NOTES` / `SEARCH` title above the panel contents, with distinct
  strip and panel background layers so the activity strip, panel, and editor
  region read as separate areas. Collapsible section headers now sit on the
  panel surface at rest and only lift on hover.
- **Roomier editor chrome.** The sidebar panel is wider with consistent
  group spacing, and wide editor windows keep the document column closer to
  the sidebar instead of centring it across all available space.
- **Sidebar search view.** The activity strip's new search icon (below the
  notes icon) is a second tab for the sidebar panel: click it to switch the
  panel from the notes list (Working/History) to a search-box view. Type to
  show and narrow note matches by title (case-insensitive substring),
  `Backspace` to edit, `Escape` or the `✕` icon to close. Working notes
  stay on top with `*` markers on dirty rows; saved notes follow, deduped
  against Working so a note already in the window context doesn't appear
  twice. Clicking the active tab collapses the sidebar; clicking the inactive
  one switches views in place.
  Ctrl-prefixed shortcuts still work while the filter is open.
- **Calmer activity strip.** The strip's selected state no longer paints
  a left accent bar or accent-tinted glyph — only a quiet background tint,
  matching wisp's clean, focused aesthetic. The change is opt-in via a
  new flux-ui theme token, `active_indicator_width` (default 2.0 preserves
  the previous accent-bar look for other consumers); wisp's `chrome_theme`
  sets it to 0.
- **Status bar**: a thin strip at the bottom of the editor shows the save
  state ("Saved" / "• Modified" / "In memory (no store)"), live word and
  character counts, and a static hint of the most useful keyboard
  shortcuts. The editor viewport shrinks to fit so the last line is
  never hidden behind it.
- **Wikilinks between notes.** Type `[[Note Title]]` in any note and it
  renders as an accent-coloured link. `Ctrl`-click (or `Cmd`-click on
  macOS) jumps to the target note, resolved case-insensitively by alias
  first, then derived title, then title prefix. A dangling link is a
  silent no-op. Plain click still places the caret so the link text stays
  editable.
- **In-note find and replace**: `Ctrl+F` opens a find bar at the top of
  the editor. Matches highlight live as you type (case-insensitive,
  substring), the current match is emphasised, and `Enter` / `Shift+Enter`
  cycle forward/backward. `Ctrl+H` reveals the replace row; `Ctrl+Enter`
  replaces the current match, `Replace all` replaces every match.
  `Ctrl+G` / `Ctrl+Shift+G` jump to the next/previous match even when the
  bar is closed. Selecting text before `Ctrl+F` seeds the query.
- **Crash recovery via autosaved drafts.** While a note has unsaved edits,
  wisp writes a shadow copy into `wisp.db` every ~2.5 s. If wisp or the
  system exits before you save, the next launch silently loads the draft
  body and marks the note dirty (shown in the window title and status bar)
  so you can review before saving. An explicit save deletes its draft.
- **Window title reflects the current note**: `<title> — wisp`, prefixed
  with `•` while there are unsaved edits. Updates live as you type, save,
  rename, or switch notes.
- **Proper CLI**: `wisp --help` / `-h` prints full usage to stdout (exit 0);
  unknown arguments print a usage error + help to stderr (exit 2). All
  subcommands (`--png`, `--png-media`, `--png-chrome`, `--png-sel`,
  `--export`) are documented in one place.
- **Structured logging**: `wisp-core` logs through the `log` facade;
  `wisp-app` installs `env_logger`, so `RUST_LOG=wisp=info` surfaces
  diagnostic output (default: warn + error to stderr).
- Right-click a note row in the sidebar (Working or History) for a context
  menu with **Alias** (set a custom display title that overrides the
  derived first-line title) and **Trash** (moves the note into the sidebar's
  Trash group). Aliases are persisted in `wisp.db` and show up in the sidebar,
  the `Ctrl+P` palette (which also matches against them), and search. Type
  inline in the row, `Enter` to save, `Esc` to cancel.

### Changed

- **Fenced code blocks render with a continuous background and defer until
  the fence is committed.** The code-block background is now a single
  unbroken surface — each content line's bar bridges the line gap so
  consecutive bars tile edge-to-edge, instead of the old per-line bars that
  left visible seams between lines. A code block also no longer snaps into
  its rendered form (background + syntax highlighting) while the caret is on
  the opening ` ```lang ` fence: the whole block paints as raw source until
  the caret leaves the fence (typically by pressing Enter), so editing the
  language hint doesn't trigger mid-keystroke re-rendering. Click mapping in
  the uncommitted state follows the raw-source layout.

- **Sidebar context menu polish.** Right-click menus now show vertical,
  flat hover rows for Alias and Trash instead of a horizontal pair of filled
  buttons, and clicking elsewhere dismisses the menu reliably.
- **Inline alias editor focus.** Editing a sidebar alias now owns text input:
  the main editor caret is hidden, IME pre-edit/commit goes into the alias,
  and the row shows a caret plus Enter/Esc hint.
- **Sidebar panel layout and Working semantics.** Sidebar note rows now use
  consistent panel-width hit targets with calmer padding, alias editing drops
  the old `>` prompt, and Working now means notes opened in the current window
  rather than only dirty drafts. Working rows also support **Close** in their
  right-click menu.
- **Sidebar panel header restored.** The note-list and search panels now keep a
  compact top label so the expanded activity-strip panel has a clear current
  view indicator.
- **flux-ui theme token.** `fx_theme` gained `active_indicator_width` for
  theme-driven control over the active state of `fx_icon_button_active`
  (width of the left accent bar; 0 suppresses both the bar and the accent
  glyph, leaving only the background tint). `fx_theme_default` /
  `fx_theme_dark` normalise it to 2.0, preserving the previous behaviour
  for any consumer that doesn't override it.
- **IME composition is no longer interrupted by editing keys.** Previously,
  arrow keys, Backspace, and other movement keys during an active IME
  pre-edit moved the editor's body caret, leaving the pre-edit text
  rendered at the wrong position and the editor/IME state out of sync.
  Now, while composing, all non-shortcut key events are swallowed (the
  IME handles them through its own platform path), so the caret navigates
  *within* the pre-edit text rather than in the document body. Ctrl/Cmd
  shortcuts still work; Escape cancels the composition.
- **Pre-edit caret rendering fixed.** The regular caret bar was drawn
  unconditionally — even during IME composition — producing a static blue
  bar at the pre-edit start that looked "stuck." Now it's suppressed while
  composing, and the IME's own caret indicator (the highlighted range
  within the pre-edit) is the only visible caret, so it visibly moves as
  the IME updates its composition cursor.

- **Bounded image cache.** `wisp_render::ImageCache` now caps at 64
  uploaded textures and evicts the oldest entry on overflow (the dropped
  `flux::Image` releases its GPU memory). Keeps image-heavy notes from
  growing memory unbounded across a long session.
- **Block parse cache.** The image-reference scan in the redraw loop now
  memoizes `wisp_core::parse(body)` across frames, so redraws that don't
  change the body (mouse moves, hover) skip re-parsing the
  whole document.
- `NoteId::to_string` (inherent) renamed to `NoteId::encode_base32` to fix
  the long-standing `clippy::inherent_to_string_shadow_display` lint; the
  `Display` impl is now the canonical `to_string()` and no longer recurses
  through `ToString`. `cargo clippy --workspace` now passes cleanly.

- `wisp_core::Store::list` and `Store::search` now take an `&Aliases`
  argument so listings and searches can populate `NoteMeta.alias`. Callers
  that don't care about aliases pass `&Aliases::new()`.

### Infrastructure

- **Continuous integration** (GitHub Actions): a fast `core` track runs
  `cargo fmt --check`, `cargo clippy -p wisp-core`, `cargo test -p
  wisp-core`, and `cargo doc` on every push and pull request — no flux or
  Vulkan needed, so feedback is sub-minute. A `full` track builds the
  whole workspace against a sibling flux checkout using Clang 19 and
  lavapipe (software Vulkan), runs the full test suite, and renders
  headless smoke-test PNGs.
- Text selection in the editor: drag with the mouse to select a range,
  double-click to select a word, triple-click to select a line, and
  `Ctrl+Left`/`Ctrl+Right` to jump the caret one word at a time. The selected
  range is highlighted (light + dark themes) and replaced when you type, or
  deleted by `Backspace`/`Delete`. `Ctrl+C` / `Ctrl+X` / `Ctrl+V` shuttle
  text through the system clipboard; `Ctrl+V` also ingests a clipboard image
  when no text is available.
- Undo/redo: every editing step is recorded. `Ctrl+Z` steps back, `Ctrl+Y`
  or `Ctrl+Shift+Z` steps forward. Consecutive character typing (or
  Backspace) collapses into a single undo step; moving the caret or
  selecting starts a new step.
- Richer Markdown rendering: nested bullets (indent-based), GFM task lists
  (`- [ ]` / `- [x]` with a checkbox glyph), blockquotes (drawn with a
  soft left bar and muted text), and GFM pipe tables (column-aligned, with
  a tinted header row). The structured-block parser in `wisp-core` keeps
  these as paragraphs/bullets for export compatibility; rendering is in the
  page painter.
- Image ingestion: drag a PNG/JPEG onto the window, or `Ctrl+V` a clipboard
  image, and wisp stores it content-addressed and inserts a Markdown
  reference at the caret. The image renders inline once the editor leaves
  its source line.
- Syntax-tinted code blocks: fenced code with a language hint
  (```` ```rust ```` ) is highlighted via `syntect`, with the theme picked
  to match the editor's light/dark mode. Multi-line constructs (block
  comments, raw strings) highlight correctly across lines.
- Note switcher: press `Ctrl+P` for a palette that searches across all
  notes (title + body) and jumps to the selected match. Type to filter,
  `Up`/`Down` to navigate, `Enter` to open, `Esc` to close.
- IME pre-edit display: composition (CJK, dead keys, etc.) renders in-line
  at the caret with an underline + caret bar, and the OS candidate window
  follows the caret via `set_ime_cursor_area`.
- Export: `wisp --export md|html|pdf [PATH]` writes the current note in the
  chosen format. Markdown is the body verbatim; HTML is a self-contained
  document (escaped, with light/dark CSS via `prefers-color-scheme`); PDF
  rasterizes the page offscreen and embeds it via `printpdf`. HTML emission
  is unit-tested in `wisp-core`.
- flux-md Rust bindings (in the sibling `flux` repo): `flux-md-sys` (bindgen
  over `<flux/md.h>`) and `flux-md` (safe `Md` renderer + `Theme`). Includes
  a fix to `flux/text/meson.build` so flux-text builds correctly as a
  flux-md subproject (flux core's include dir is now added explicitly).
- Editor window: open wisp to the most recent note or a blank one, type to
  edit, move the caret with the arrow/Home/End keys, and scroll with the
  mouse wheel. Press `Ctrl+S` to save and `Ctrl+N` to start a new note.
- Live, Typora-style Markdown rendering: headings, paragraphs, bullets, and
  fenced code blocks render styled, with `**bold**` and `` `code` `` inline.
  The line being edited shows its raw Markdown markers.
- Auto-managed note store: notes are Markdown text in `wisp.db`, listed
  most-recently-modified first, with case-insensitive title and body search.
  The store derives titles; empty notes are pruned.
- Inline images: `![alt](src)` renders an embedded picture; images are stored
  content-addressed and deduplicated.
- Headless rendering: `wisp --png` and `wisp --png-media` render a note to a
  PNG without a window.
- Collapsible sidebar (built with flux-ui), styled after VS Code: an
  always-visible activity strip of flat icon buttons (the current view
  highlighted, the settings gear pinned to the bottom edge) plus a note-list
  panel opened and closed from the notes icon. The list is split into
  collapsible Working and History groups: Working lists dirty in-memory drafts
  and marks them with `*`, while History lists saved notes. Rows use flux-ui's
  borderless `selectable` style — flat, full-width, clickable anywhere, with
  the open note highlighted — sitting flush in the panel with no bordered
  button pills or framed list box.
- Settings page (sidebar gear): switch theme (light/dark), adjust the editor
  body text size, choose whether the sidebar starts expanded, and see where
  notes are stored. Settings persist next to the note store.
- Release packaging: `cargo build --release` produces a small, LTO-stripped
  binary. `packaging/linux/` carries an XDG `.desktop` entry, an SVG icon,
  and an `install.sh` to drop them into `/usr/local` (or any prefix).
  `packaging/macos/` carries an `Info.plist` and a `bundle.sh` that wraps
  the release binary in a `.app` bundle.

### Fixed

- **Sidebar search field shows the text cursor on hover.** Hovering the
  search input in the sidebar now changes the mouse cursor to the I-beam
  (text) cursor, matching the editor's affordance and signalling that the
  field is typeable. The chrome reports whether the cursor is over a
  text-input widget each frame and the window sets the cursor icon
  accordingly.
- **Sidebar search focus and IME.** The expanded search panel no longer steals
  main-editor focus by itself. Only the search field hides the editor caret and
  captures text input; clicking the editor restores the editor caret while the
  panel stays open. IME preedit and commit events go into the search query when
  the search field is focused.
- WYSIWYG marker reveal: when the caret lands on a heading, bullet, task
  item, or blockquote line, the editor now draws the *raw* Markdown source
  (`# Foo`, `- foo`, `- [ ] foo`, `> foo`) instead of the styled-and-stripped
  form, so the markup itself is editable. The bullet glyph, checkbox, and
  quote bar are suppressed on the focused line to avoid duplication; the
  selection highlight and caret position map to raw bytes on that line. Off
  the caret line the styled rendering stays as before.
- IME on startup: `set_ime_allowed` is now toggled on every
  `WindowEvent::Focused` transition. The initial enable in `resumed` races
  the compositor on some Wayland stacks; the focus handler re-establishes
  it the first time the window is actually mapped and focused.
- Glyph weight: flux-text's regular slot was initialised with
  `FC_WEIGHT_REGULAR` (= 80) passed in where a CSS weight (1–1000) was
  expected. `weight_to_fc(80)` clamped into the THIN bucket, so fontconfig
  matched the thinnest available face — most visible on CJK (more strokes
  per em than Latin), but Latin glyphs were starved too. The slot is now
  initialised with `400.0f`, which `weight_to_fc` maps to
  `FC_WEIGHT_REGULAR` (80) as intended. Fix lives in
  `flux/text/src/face.c`.
- Scroll flicker on short documents: the mouse-wheel handler now clamps
  `scroll_y` against the cached content height from the previous paint
  before applying the delta. Previously a document shorter than the
  viewport could be scrolled by a wheel tick, then snapped back to 0 on
  the next paint — the in-between frame read as flicker.
- Scroll get reverted on long documents: the caret-tracking block ran on
  every paint and forced `scroll_y` back to wherever the caret sat, so
  scrolling up (or dragging the new scrollbar) to read earlier content
  was undone on the next frame. Caret-tracking is now gated on
  `editor.caret() != last_caret` — it only re-anchors when the caret
  actually moves (typing, click, undo, paste), not on wheel / scrollbar
  input.
- Visible scrollbar: the editor now paints a right-edge scrollbar (track +
  thumb) when the content overflows the viewport. The thumb is draggable
  (cursor follows the grab point 1:1), and clicks on the empty track page
  toward the click. The cursor switches to a pointer over the scrollbar.
- Selection highlight was invisible (and any semi-transparent fill, including
  the blockquote bar and table tint, rendered as the wrong colour). The flux
  canvas blends premultiplied SRC_OVER, but `Rgba::to_flux` was packing
  straight-alpha colours through `flux::rgba` — fine for opaque colours but
  read as already-premultiplied at alpha < 255. `to_flux` now premultiplies
  on the Rust side, mirroring flux's `flux_color_rgba_premul`. The selection
  tint was also bumped from alpha 48 → 96 so it reads at a glance.
- Editor hit testing: clicking inside the editor now moves the caret to the
  clicked text position, and hovering the editor uses the system text cursor.
- First-run window state: the real editor now opens to a blank note when the
  store is empty instead of injecting the `Welcome to wisp` sample. The sample
  remains available in headless `--png` renders.
- Sidebar hierarchy: Working and History now use vector chevron icons and
  indented child rows instead of text disclosure markers.
- Sidebar focus styling: clicking disclosure headers or note rows no longer
  leaves an extra focus border; hover, selection fill, and the selected-row
  accent carry the visible state.
- Sidebar layout polish: activity-strip icons now use square hit targets with
  centered glyphs, and expanded disclosure headers no longer paint a
  background behind their child rows.
- Sidebar grouping: the safe Rust `collapsing` wrapper now closes the opened
  container after its body, so expanding Working no longer nests History under
  it.
- Sidebar toggle is now immediate. Chrome actions (toggle sidebar, open note)
  mutate state read by the *next* frame, but no repaint was requested —
  so under `ControlFlow::Wait` the change only appeared on the next unrelated
  input event, reading as a laggy toggle. The frame now requests a redraw when
  an action fires. The editor offset also derives from the same sidebar-state
  snapshot used to build the chrome, so a toggle can no longer reserve panel
  space the chrome hasn't drawn yet (briefly showing an empty gap).
- HiDPI rendering: the editor now lays out and draws correctly at fractional
  and integer display scales (e.g. 200% on Wayland) instead of crowding into
  a corner with mis-sized text. The flux canvas owns the content scale and
  flux-text rasterises glyphs to match it.
- Anti-aliased UI: flux's canvas now renders to a 4x MSAA target, and rounded
  rectangles and circles (buttons, checkboxes, radios) go through a
  signed-distance-field fill for resolution-independent edges — crisp at 100%
  scale, not just on HiDPI.

### Notes

wisp is pre-1.0 and unstable; APIs and the UI may change between minor
versions. The on-disk note format (plain Markdown + content-addressed media)
is stable.

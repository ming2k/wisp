# API Reference

Public Rust API of the `wisp-md`, `wisp-core`, and `wisp-render` crates. For
task examples, see the [how-to guides](../how-to/index.md); for terms, see
the [Glossary](glossary.md).

Coverage grows with the code; this lists the current public surface. Types
are pre-1.0 and may change.

## `wisp-md`

The Markdown stack: block/inline parsing, the editor model, and HTML export.
Owns no identity and does no I/O — callers hand it a body buffer.

### `doc`

Markdown parsing into a flat block model. See
[Rendering Pipeline](../explanation/rendering-pipeline.md) for how blocks and
spans are used.

| Item | Signature |
|------|-----------|
| `parse` | `fn(&str) -> Vec<Block>` |
| `inline_spans` | `fn(&str) -> Vec<Span>` |
| `opening_fence` / `is_closing_fence` | `fn(&str) -> Option<usize>` / `fn(&str, usize) -> bool` |
| `code_block_at` | `fn(&str, usize) -> Option<CodeBlockAt>` | Context for the fenced block containing a byte offset (used by the editor's `Ctrl+Enter` exit) |
| `wikilink_at` | `fn(&str, usize) -> Option<String>` | `[[target]]` under a byte offset, for Ctrl-click navigation |

`Block` variants: `Heading { level: u8, text: String }`,
`Paragraph { lines: Vec<String> }`, `Bullet { text: String }`,
`Code { lines: Vec<String> }`, `Image { alt: String, src: String }`.

`Span` fields: `text: String`, `bold: bool`, `code: bool`, `link: Option<String>`.
Unmatched inline markers are returned as literal text.

### `Editor`

A Markdown source buffer plus a caret (a byte offset kept on a UTF-8
boundary). Owns no identity — callers track the surrounding `Note`
themselves. See [ADR-0003](../adr/0003-active-line-reveals-markup.md) and
[ADR-0008](../adr/0008-extract-markdown-stack.md).

| Item | Signature | Notes |
|------|-----------|-------|
| `Editor::new` | `fn(impl Into<String>) -> Editor` | Caret at end of body |
| `Editor::default` | `fn() -> Editor` | Editor on an empty body |
| `Editor::body` | `fn(&self) -> &str` | The Markdown source |
| `Editor::body_mut` | `fn(&mut self) -> &mut String` | Mutable access (bypasses undo history) |
| `Editor::caret` | `fn(&self) -> usize` | Caret byte offset |
| `Editor::set_caret` | `fn(&mut self, usize)` | Move the caret, snapping to a valid UTF-8 boundary |
| `Editor::caret_line_col` | `fn(&self) -> (usize, usize)` | `(line_index, byte_column)` |
| `Editor::insert` / `insert_char` | `fn(&mut self, &str)` / `fn(&mut self, char)` | Insert at caret |
| `Editor::newline` | `fn(&mut self)` | Insert `"\n"` |
| `Editor::backspace` / `delete_forward` | `fn(&mut self) -> bool` | Delete a char; returns whether anything changed |
| `Editor::move_left` / `move_right` | `fn(&mut self)` | Char-wise caret movement |
| `Editor::move_home` / `move_end` | `fn(&mut self)` | Line start / end |
| `Editor::move_up` / `move_down` | `fn(&mut self)` | Line-wise, preserving a goal column |

Implements `Default`.

### `export`

| Item | Signature | Notes |
|------|-----------|-------|
| `to_html` | `fn(&str) -> String` | Markdown → self-contained HTML document; escapes body content and strips script-capable URL schemes |

## `wisp-core`

### `NoteId`

A sortable, time-ordered 128-bit note identifier (ULID layout): 48 bits of
millisecond timestamp followed by 80 random bits, rendered as 26 Crockford
base-32 characters. Lexicographic order matches creation order.

| Item | Signature | Notes |
|------|-----------|-------|
| `NoteId::new` | `fn() -> NoteId` | Mints a fresh id stamped now |
| `NoteId::timestamp_ms` | `fn(&self) -> u64` | Embedded creation time, ms since the Unix epoch |
| `NoteId::to_string` | `fn(&self) -> String` | 26-char Crockford base-32 form |
| `NoteId::parse` | `fn(&str) -> Option<NoteId>` | Parses the base-32 form |

Implements `Copy`, `Ord`, `Hash`, `Display`, and `Default` (= `new`).

### `Note`

A single note. Fields are public.

| Field | Type | Meaning |
|-------|------|---------|
| `id` | `NoteId` | Identity |
| `body` | `String` | Markdown source (source of truth) |
| `created_ms` | `u64` | Creation time, ms since the Unix epoch |
| `modified_ms` | `u64` | Last-modified time, ms since the Unix epoch |

| Item | Signature | Notes |
|------|-----------|-------|
| `Note::new` | `fn() -> Note` | Empty note stamped now |
| `Note::from_markdown` | `fn(impl Into<String>) -> Note` | Note from existing Markdown |
| `Note::title` | `fn(&self) -> &str` | First non-empty line, heading markers stripped; `"Untitled"` if empty |
| `Note::is_empty` | `fn(&self) -> bool` | True if the body is blank |

### `Store`

The auto-managed note store. Notes, trash state, aliases, groups, and
crash-recovery drafts live in `<root>/wisp.db`; media are content-addressed
under `<root>/media/`. See
[ADR-0010](../adr/0010-sqlite-store.md) and
[Storage Model](../explanation/storage-model.md). All fallible operations
return `std::io::Result`.

| Item | Signature | Notes |
|------|-----------|-------|
| `Store::open` | `fn(impl AsRef<Path>) -> io::Result<Store>` | Creates/opens `wisp.db` and `media/` |
| `Store::acquire_lock` | `fn(&mut self) -> io::Result<()>` | Takes the store write lock; imports legacy sidecars once |
| `Store::open_default` | `fn() -> io::Result<Store>` | `$XDG_DATA_HOME/wisp` or `~/.local/share/wisp` |
| `Store::notes_dir` / `trash_dir` | `fn(&self) -> &Path` | Compatibility accessors; notes/trash are DB state |
| `Store::media_dir` | `fn(&self) -> &Path` | Content-addressed media directory |
| `Store::create` | `fn(&self) -> Note` | A fresh note (not written until saved) |
| `Store::save` | `fn(&self, &mut Note) -> io::Result<()>` | SQLite upsert; saving an empty note removes it |
| `Store::load` | `fn(&self, NoteId) -> io::Result<Note>` | Reads a note by id |
| `Store::trash` | `fn(&self, NoteId) -> io::Result<()>` | Sets the note's trashed flag |
| `Store::delete` | `fn(&self, NoteId) -> io::Result<()>` | Idempotent |
| `Store::list` | `fn(&self, &Aliases) -> io::Result<Vec<NoteMeta>>` | Most-recently-modified first; `NoteMeta.alias` populated from the map |
| `Store::list_trash` | `fn(&self, &Aliases) -> io::Result<Vec<NoteMeta>>` | Trashed notes, most-recently-modified first |
| `Store::search` | `fn(&self, &str, &Aliases) -> io::Result<Vec<NoteMeta>>` | Case-insensitive alias + title + body; empty query lists all |
| `Store::load_aliases` | `fn(&self) -> Aliases` | Loads the alias map from SQLite (empty if absent) |
| `Store::save_aliases` | `fn(&self, &Aliases) -> io::Result<()>` | Replaces the SQLite alias table |
| `Store::set_alias` | `fn(&self, NoteId, &str, &mut Aliases) -> io::Result<()>` | Set/replace; empty `alias` clears the entry; persists |
| `Store::clear_alias` | `fn(&self, NoteId, &mut Aliases) -> io::Result<()>` | Remove the alias if any; persists |
| `Store::aliases_path` | `fn(&self) -> PathBuf` | Legacy import path, `<root>/aliases` |
| `Store::load_groups` / `save_groups` | `fn(&self) -> Groups` / `fn(&self, &Groups) -> io::Result<()>` | Load/replace user-defined groups in SQLite |
| `Store::save_draft` / `load_draft` / `discard_draft` | `fn(&self, NoteId, &str) -> io::Result<()>` / `fn(&self, NoteId) -> Option<String>` / `fn(&self, NoteId) -> io::Result<()>` | Crash-recovery draft rows |
| `Store::add_media` | `fn(&self, &[u8], &str) -> io::Result<String>` | Stores a blob, returns `media/<hash>.<ext>` |
| `Store::media_path` | `fn(&self, &str) -> Option<PathBuf>` | Resolves a media reference to an absolute path if it stays inside `media/` |
| `Store::read_media` | `fn(&self, &str) -> io::Result<Vec<u8>>` | Reads a media blob |

`NoteMeta` fields: `id: NoteId`, `title: String` (derived from the body),
`alias: Option<String>` (user-set, takes precedence over `title`),
`created_ms: u64`, `modified_ms: u64`. Use `NoteMeta::display_title` to get
the UI-facing title (`alias` if set, otherwise `title`).

### `Aliases`

User-set note titles. `Store` persists aliases in SQLite; `Aliases` remains
the in-memory map type and still has plain-file `load`/`save` helpers for
legacy import and tests. Empty/whitespace aliases clear the entry on insert.

| Item | Signature | Notes |
|------|-----------|-------|
| `Aliases::new` | `fn() -> Aliases` | Empty map |
| `Aliases::load` | `fn(impl AsRef<Path>) -> Aliases` | Empty if missing/unreadable; malformed lines skipped |
| `Aliases::save` | `fn(&self, impl AsRef<Path>) -> io::Result<()>` | Atomic write; embedded newlines stripped |
| `Aliases::get` | `fn(&self, NoteId) -> Option<&str>` | The alias for `id`, if any |
| `Aliases::set` | `fn(&mut self, NoteId, &str)` | Set/replace; empty `alias` clears |
| `Aliases::clear` | `fn(&mut self, NoteId)` | Remove the alias for `id` |
| `Aliases::len` / `is_empty` | `fn(&self) -> usize` / `fn(&self) -> bool` | Size of the map |
| `Aliases::iter` | `fn(&self) -> impl Iterator<Item = (NoteId, &str)>` | Borrow the entries |

Implements `Clone`, `Default`, and `PartialEq`.

The store also persists user preferences via [`Settings`](#settings):
`Store::settings_path`, `Store::load_settings` (defaults if absent), and
`Store::save_settings`.

### `Groups`

User-defined note groups. `Store` persists groups in SQLite; `Groups` remains
the in-memory map type and still has plain-file `load`/`save` helpers for
legacy import and tests. A group is a named set of note ids, and notes can
belong to any number of groups.

### `Settings`

User preferences, persisted as a plain `key=value` file in the config root.
No graphics dependency, so the model stays headless and testable. Unknown keys
are ignored and missing keys fall back to defaults. A legacy `dark=true|false`
line is still honoured on load and maps onto `theme`.

| Field | Type | Meaning |
|-------|------|---------|
| `theme` | `ThemeMode` | Light / Dark / Auto (follow system); default `Light` |
| `font_size` | `f32` | Editor body text size, logical px (default 17, clamped 12–28) |
| `font_family` | `FontFamily` | Sans / Serif / Mono typeface (default `Sans`) |
| `line_height` | `f32` | Line-height multiplier (default 1.5, clamped 1.0–2.0) |
| `page_width` | `f32` | Max editor text-column width, logical px (default 720, clamped 480–1600) |
| `tab_width` | `f32` | Spaces the Tab key inserts (default 4, clamped 1–8) |
| `code_line_numbers` | `bool` | Show line numbers beside fenced code blocks (default `false`) |
| `show_invisibles` | `bool` | Mark trailing whitespace (default `false`) |
| `auto_pair` | `bool` | Auto-pair brackets, quotes, and backticks (default `true`) |
| `show_word_count` | `bool` | Show word / char count in the status bar (default `true`) |
| `sidebar_expanded` | `bool` | Whether the sidebar starts expanded (default `true`) |
| `startup` | `StartupMode` | Open the last note or a fresh note on launch (default `LastNote`) |

| Item | Signature | Notes |
|------|-----------|-------|
| `Settings::load` | `fn(impl AsRef<Path>) -> Settings` | Defaults if missing/unreadable |
| `Settings::save` | `fn(&self, impl AsRef<Path>) -> io::Result<()>` | Atomic write |
| `Settings::is_dark` | `fn(self, Option<bool>) -> bool` | Resolves `theme` given the system preference |
| `ThemeMode::resolve` | `fn(self, Option<bool>) -> bool` | `Auto` follows the system; others are fixed |

Implements `Copy`, `PartialEq`, and `Default`. `ThemeMode`, `StartupMode`,
and `FontFamily` implement `Copy`, `Default`, `PartialEq`, and `Eq`.

The body family is mapped onto a `flux::text` family at the render seam
(`wisp_render::Family`); fenced code always renders monospace regardless of
the chosen body family.

## `wisp-render`

Re-exports the `flux` crate, so flux's own types are
reachable as `wisp_render::flux::*` (for example `wisp_render::flux::Format`,
the pixel format enum).

### Colour and theme

| Item | Signature | Notes |
|------|-----------|-------|
| `Rgba::new` | `fn(u8, u8, u8, u8) -> Rgba` | Straight-alpha RGBA |
| `Rgba::rgb` | `fn(u8, u8, u8) -> Rgba` | Opaque |
| `Rgba::hex` | `fn(u32) -> Rgba` | `0xRRGGBB`, opaque |
| `Rgba::with_alpha` | `fn(self, u8) -> Rgba` | Same colour, new opacity |
| `Rgba::to_flux` | `fn(self) -> u32` | Packed `flux_color` |
| `Theme::light` / `dark` | `fn() -> Theme` | Presets; `Default` = `light` |

`Theme` fields: `background`, `text`, `muted`, `accent`, `selection`,
`code_bg`, all `Rgba`.

### Text

| Item | Signature | Notes |
|------|-----------|-------|
| `TextEngine::new` | `fn(&flux::Device) -> Result<TextEngine, Box<dyn Error>>` | Pairs a `flux::text` context with a per-frame arena |
| `TextEngine::set_scale` | `fn(&self, f32)` | Device-pixel (HiDPI) scale for measuring; drawing uses the canvas's content scale |
| `TextEngine::frame_reset` | `fn(&self)` | Reclaim glyph scratch; call once per frame |
| `TextEngine::measure` | `fn(&self, &str, &Style) -> Metrics` | Shaped extent, logical pixels |
| `TextEngine::draw` | `fn(&self, &flux::Canvas, f32, f32, &str, &Style)` | Paint a run at a top-left position |
| `TextEngine::shaper` | `fn(&self) -> &flux::text::Text` | Underlying context for caret mapping |
| `style` | `fn(f32, Rgba) -> Style` | Build a `Style` from a size and colour |
| `headless_device` | `fn() -> Result<flux::Device, flux::Error>` | A headless flux device for offscreen rendering |

`Style`, `Metrics`, and `XRange` are re-exported from `flux::text`.

### Images

| Item | Signature | Notes |
|------|-----------|-------|
| `ImageCache::new` | `fn() -> ImageCache` | Empty cache |
| `ImageCache::contains` | `fn(&self, &str) -> bool` | Whether a key is uploaded |
| `ImageCache::get` | `fn(&self, &str) -> Option<&CachedImage>` | Uploaded image for a key |
| `ImageCache::load` | `fn(&mut self, &flux::Device, &str, &[u8]) -> Result<(), Box<dyn Error>>` | Decode (PNG/JPEG) and upload once |

`CachedImage` fields: `image: flux::Image`, `width: u32`, `height: u32`.

## See Also

- [CLI Reference](cli.md)
- [Glossary](glossary.md)
- [How-to guides](../how-to/index.md)

# wisp roadmap

Milestones are vertical slices: each one ends with something that runs and is
verified, not a layer left dangling. Status legend: ✅ done · 🚧 in progress ·
⬜ planned.

## M0 — Foundation ✅
- Cargo workspace (`wisp-core`, `wisp-render`, `wisp-app`).
- Architecture + roadmap docs.
- flux core binding wired in; build reproducible via `FLUX_BUILD_DIR`.
- Added offscreen surface + `read_pixels` to the safe `flux` crate.

## M1 — Headless canvas → PNG ✅
- `wisp-app` renders to an **offscreen** flux surface, reads pixels back,
  writes a PNG. Full Rust ↔ flux-core pipeline proven with no window.
- Basis for pixel-level visual tests.

## M3 — Text on the canvas ✅
- Rust bindings for **flux-text** landed in `flux/text/bindings/rust`
  (`flux-text-sys` + safe `flux-text`).
- `wisp-render::TextEngine` pairs a flux-text context with a per-frame arena.
- Real shaped text renders headlessly: headings, body, code block (see
  `scratch/wisp-note.png`).
- (Soft-wrapping deferred until flux-text grows a Layer-1 wrapping API.)

## M4 — Document model + store (wisp-core) ✅
- `Note` (Markdown source-of-truth) + `doc::parse` → flat `Block` model
  (headings, paragraphs, bullets, fenced code), shared by the renderer.
- Auto-managed `Store`: stable ids, atomic save, empty-note pruning, listing
  most-recent-first, case-insensitive title+body search; plain `.md` on disk
  under the platform data dir.
- Fully unit-tested (16 tests), no GPU.
- Remaining for the editor: rope-backed editing + incremental retokenisation
  (folded into M5).

## M2 — Windowed app ✅
- `winit` window → `VkSurfaceKHR` via `ash-window` from flux's `VkInstance`,
  wrapped by `flux::Surface::from_vk`.
- flux swapchain frame loop on screen; resize + HiDPI scale handling.
- Reuses the M3/M4 page painter; `wisp` opens the window, `wisp --png`
  renders headlessly. Verified live on Wayland and X11 (see `scratch/wisp-window.png`).

## M5 — WYSIWYG editor ✅
Done:
- ✅ Editor model (`wisp_core::Editor`): caret on a UTF-8 boundary,
  insert/backspace/delete, char/line movement with goal-column. Unit-tested.
- ✅ Caret-aware page layout: per-line styling with exact caret placement.
- ✅ Live inline Markdown styling (Typora-style): `**bold**` / `` `code` ``
  render styled with markers hidden, *except* on the caret's line, which stays
  raw so markup reveals exactly where you edit. Inline parser unit-tested.
- ✅ Live keyboard input + explicit save: window keystrokes drive the editor;
  `Ctrl+S` writes the current note back to the store. Open app →
  most-recent / blank note → type → save, no file management surfaced.
- ✅ Vertical scrolling with caret-tracking (mouse wheel; auto-scroll to keep
  the caret in view).
- ✅ Mouse click → caret via hit-testing.
- ✅ Selection: drag, double-click word, triple-click line, `Shift+arrow`
  (incl. `Shift+Ctrl+arrow` word jumps), `Ctrl+A` select-all. Selection is
  rendered via `flux_text_selection_rects` and is replaced/deleted by
  typing/`Backspace`/`Delete`. Word boundaries + selection model are
  unit-tested in `wisp-core`.
- ✅ Undo/redo (`Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`): a ring of editor
  snapshots, with consecutive single-char inserts/deletes coalesced into one
  step. Movement and selection break coalescing. Unit-tested.
- ✅ IME pre-edit display: winit's `WindowEvent::Ime` drives an in-line
  preedit string rendered at the caret with an underline + caret bar.
  `window.set_ime_cursor_area` follows the caret so the OS candidate window
  tracks it. (No flux-text API change was needed — `measure` + `draw` +
  `fill_rect` cover it.)
- ✅ Richer blocks: nested bullets (indent-based), GFM task lists
  (`- [ ]` / `- [x]` with checkbox glyph), blockquotes (left bar + muted
  text), and GFM pipe tables (column-aligned, tinted header). Rendered in
  the page painter; the structured `wisp_core::doc` parser still emits
  paragraphs/bullets for export compatibility.

## M6 — Media ✅
Done:
- ✅ Content-addressed media store (`Store::add_media`/`read_media`, FNV-1a
  names, dedupe). Unit-tested.
- ✅ `![alt](src)` image block parsing (unit-tested).
- ✅ Decode (PNG/JPEG via `image`) + GPU upload cache (`wisp_render::ImageCache`)
  + inline render via `flux_canvas_draw_image`, aspect-correct, hidden behind
  the raw markdown on the caret's line. Verified with `wisp --png-media`.
- ✅ Drag-and-drop ingestion: dropping a PNG/JPEG on the window stores it
  content-addressed and embeds the reference at the caret (`arboard` +
  `WindowEvent::DroppedFile`).
- ✅ Clipboard paste: `Ctrl+V` reads the system clipboard image, re-encodes to
  PNG, and ingests it the same way as a drop.
- ✅ Syntax-tinted code blocks via `syntect` (bundled Sublime syntax + theme
  dumps; light/dark themes auto-picked). Multi-line constructs highlight
  correctly. Unit-tested in `crates/wisp-app/src/syntax.rs`.

## Verifying visually
- `cargo run -p wisp-app -- --png        scratch/a.png`  (text + inline styling)
- `cargo run -p wisp-app -- --png-media  scratch/b.png`  (embedded image)
- `cargo run -p wisp-app`                                (live window)

## M7 — Product polish ✅
Done:
- ✅ Collapsible sidebar (M5/early-M7): VS Code-style activity strip + note
  list, Working/History split, `selectable` rows.
- ✅ Settings page: light/dark theme, font size, sidebar default, store path.
- ✅ Note switcher (`Ctrl+P`): palette with body+title search via the
  `Store::search` API, keyboard navigable.
- ✅ Release packaging: LTO + stripped `release` profile; XDG `.desktop` +
  SVG icon + `install.sh` under `packaging/linux/`; `Info.plist` +
  `bundle.sh` under `packaging/macos/`.
- ✅ Export (Markdown / HTML / PDF). `wisp --export md|html|pdf [PATH]`
  writes the current note. Markdown is the body verbatim; HTML is a
  self-contained document emitted by `wisp_core::to_html` (8 unit tests);
  PDF rasterizes the page offscreen and embeds it via `printpdf`.
- ✅ flux-md Rust bindings: `flux-md-sys` (bindgen over `<flux/md.h>`) and
  `flux-md` (safe `Md` renderer with `Theme`) live in
  `flux/md/bindings/rust/`. They build against the same sibling flux + flux-text
  `.so` files wisp uses; the flux-text meson bug that blocked them
  (subproject include propagation) is fixed at `flux/text/meson.build`.

Remaining:
- ⬜ Code signing / notarisation for macOS distribution; MSI / flatpak for
  Linux distribution.
- ⬜ Switch PDF export to flux-md for word-wrapped, multi-page output.

## Decisions still needed before 1.0

Production-readiness work that requires a product / maintainer call (or
external credentials) before it can land — captured here so it isn't lost:

- **macOS support (M6).** wisp targets Linux (Wayland + X11). If macOS is ever
  in scope, `packaging/macos/bundle.sh` would need signing / notarisation and
  MoltenVK bundling — currently it wraps the binary in a `.app` without either.
- **Linux packaging format.** Choose the distribution format(s): `.deb`,
  `.rpm`, Flatpak, AppImage, or system-package-manager source. The
  distributable build mode (`WISP_RELEASE=1` + `FLUX_USE_INSTALLED=1`) and the
  XDG `.desktop` / icon / `install.sh` scaffolding under `packaging/linux/`
  are ready; the format-specific packaging is the remaining step.
- **Release cadence / support policy.** `SECURITY.md` currently lists only
  "the current default branch" as supported. Before 1.0, decide whether old
  minors get security backports and write the version-support table.

No auto-update or telemetry is planned: wisp is a Linux desktop app that
ships through the OS package manager, which owns updates.

## Flux contributions expected along the way
These belong in the flux repos, landed as wisp needs them:
- core: grow the safe `flux` crate (done: offscreen/read_pixels; next: paint,
  paths, gradients, glyph-run wrappers, image update).
- text: create the Rust bindings crate; possibly italic + per-run font-family
  if the editor needs them before flux-text grows them.
- md: not blocking wisp's editor, but image/table/interaction support there
  benefits the export path.

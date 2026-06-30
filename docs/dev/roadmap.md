# wisp roadmap

Milestones are vertical slices: each one ends with something that runs and is
verified, not a layer left dangling. Status legend: ✅ done · 🚧 in progress ·
⬜ planned.

## M0 — Foundation ✅
- Cargo workspace (`wisp-core`, `wisp-render`, `wisp-app`).
- Architecture + roadmap docs.
- flux binding wired in; build reproducible via `FLUX_BUILD_DIR`.
- Added offscreen surface + `read_pixels` to the safe `flux` crate.

## M1 — Headless canvas → PNG ✅
- `wisp-app` renders to an **offscreen** flux surface, reads pixels back,
  writes a PNG. Full Rust ↔ flux pipeline proven with no window.
- Basis for pixel-level visual tests.

## M3 — Text on the canvas ✅
- flux's text module exposed through the safe `flux::text` submodule
  (`flux/crates/flux/src/text.rs`).
- `wisp-render::TextEngine` pairs a `flux::text` context with a per-frame
  arena.
- Real shaped text renders headlessly: headings, body, code block (see
  `scratch/wisp-note.png`).
- (Soft-wrapping was deferred from M3; it has since landed — see M8.)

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
  renders headlessly. Verified live on Wayland (see `scratch/wisp-window.png`).

## M5 — WYSIWYG editor ✅
Done:
- ✅ Editor model (`wisp_md::Editor`): caret on a UTF-8 boundary,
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
  rendered via `flux::text::Text::selection_rects` and is replaced/deleted by
  typing/`Backspace`/`Delete`. Word boundaries + selection model are
  unit-tested in `wisp-core`.
- ✅ Undo/redo (`Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`): a ring of editor
  snapshots, with consecutive single-char inserts/deletes coalesced into one
  step. Movement and selection break coalescing. Unit-tested.
- ✅ IME pre-edit display: winit's `WindowEvent::Ime` drives an in-line
  preedit string rendered at the caret with an underline + caret bar.
  `window.set_ime_cursor_area` follows the caret so the OS candidate window
  tracks it. (No `flux::text` API change was needed — `measure` + `draw` +
  `fill_rect` cover it.)
- ✅ Richer blocks: nested bullets (indent-based), GFM task lists
  (`- [ ]` / `- [x]` with checkbox glyph), blockquotes (left bar + muted
  text), and GFM pipe tables (column-aligned, tinted header). Rendered in
  the page painter; the structured `wisp_md::doc` parser still emits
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
  self-contained document emitted by `wisp_md::to_html` (8 unit tests);
  PDF rasterizes the page offscreen and embeds it via `printpdf`.

Remaining:
- ⬜ Code signing / notarisation for macOS distribution; MSI / flatpak for
  Linux distribution.
- ⬜ Multi-page word-wrapped PDF export. The wrapping layer now exists
  (`flux-text-layout`, see M8); what remains is paginating the wrapped
  block flow across PDF pages.

## M8 — Typography & layout 🚧
The Layer-1 wrapping layer deferred since M3 has landed, and is now the home
for paragraph-quality work:

- ✅ **Layer-1 wrap** in the `flux-text-layout` crate (pure-Rust composition
  over `flux::text::Text::measure`). The editor soft-wraps via
  `TextEngine::wrap`; this mirrors the Layer-0 / Layer-1 split recorded in
  `../optics/docs/adr/0015-text-layering.md`.
- ✅ **Inter-script auto-space.** A ¼-em gap is inserted at CJK↔non-CJK
  boundaries in the shaper (`libflux` `text/layout.c`) and mirrored in
  `wrap`'s width accounting, so "你好hello" no longer renders glued.
  Measure / draw / caret stay consistent because all four consume one
  placed-glyph list.
- ✅ **Multi-run measurement.** `wrap` now comes in a `wrap_with` form that
  takes a caller-supplied measure over byte ranges, so atoms are measured at
  their *drawn* width (hidden markup, bold weight) rather than the raw
  source. The paragraph painter feeds it a per-byte drawn-width table from
  one measure-only pass of the inline renderer; `flux-text-layout` stays
  free of any markup model.
- ✅ **Knuth-Plass optimal line breaking.** `wrap_optimal_with` chooses
  break points to minimise whole-paragraph demerit (badness + fitness-class
  evenness) via the classic K-P DP, dropping in over the same `measure`
  contract. Paragraph body now wraps optimally (no stranded final lines,
  balanced CJK); greedy remains as the fallback for pathological length
  (>3000 atoms) and for code blocks.
- ✅ **CJK punctuation (kinsoku + bracket compression).** Kinsoku shori in
  `flux-text-layout` forbids a no-start char (。，、）》」…) at a line start
  and a no-end opening bracket （（《「… at a line end — both greedy and
  K-P honour it. The shaper (`libflux`) trims the empty ½-em half of
  full-width brackets so they attach to their content. (Stop punctuation
  。，、still full-width; its corner-placed ink needs a per-glyph policy
  deferred to a later pass.)

## M9 — Document-IR migration (ADR-0009) 🚧
The typed object-graph IR (`wisp-doc`) is the intended in-memory truth of a
note, but the migration from "edit the Markdown source" to "edit the IR" is
half-done:

- ✅ **IR types + read model** (ADR-0009 milestone 1). `Doc` / `Obj` /
  `ObjKind` shipped; `wisp_md::parse_md` / `serialize_md` are the
  bidirectional Markdown ↔ Doc bridge.
- 🚧 **View projection** (milestone 2). The renderer reads `Doc` for
  paragraphs and headings (`paragraphs_from_doc`), but tables, blockquotes,
  task lists, and horizontal rules are still drawn from source-line
  scanning — they are **not** first-class `ObjKind`s yet (`Page / Heading /
  Paragraph / Bullet / Code / Image` only).
- ⬜ **Editor over the IR** (milestone 3). `wisp_md::Editor` still edits the
  Markdown source buffer; the editor does not mutate `Doc` directly. This
  is what gates block-level structured editing, stable block references,
  and the non-text `ObjKind`s (`Score / Audio / Formula`, see
  `wisp-doc/src/lib.rs`).

## Decisions still needed before 1.0

Production-readiness work that requires a product / maintainer call (or
external credentials) before it can land — captured here so it isn't lost:

- **macOS support (M6).** wisp targets Linux (Wayland). If macOS is ever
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

## Flux / lens / iris contributions expected along the way
These belong in the sibling repos, landed as wisp needs them:
- flux: grow the safe `flux` crate (done: offscreen/read_pixels; next: paint,
  paths, gradients, glyph-run wrappers, image update).
- flux::text: possibly italic + per-run font-family. (A Layer-1 wrapping
  API the editor can consume for soft-wrapping has landed in
  `flux-text-layout` — see M8.)
- lens: widget coverage the chrome still grows on demand (icons, layout
  helpers, overlay patterns).
- iris: candidates for incremental adoption in wisp-app are the system
  colour-scheme watcher (currently wisp reads `gsettings` itself) and the
  portal file picker (for export / media ingest).

# ADR-0007: Adopt the split flux stack (flux + loom, weave deferred)

- Status: Accepted
- Date: 2026-06-20
- Update (2026-07-01): The stack has since been unified into a single
  `optics` meson project (`../optics`) containing all three C libraries
  (`libs/{flux,lens,iris}`) and their Rust bindings
  (`bindings/{flux-rs,lens-rs,iris-rs}`). The libraries formerly called
  **loom** and **weave** are now **lens** and **iris**, and all three share
  one build directory wired through `FLUX/LENS/IRIS_BUILD_DIR`
  (all `../optics/build`). The narrative below is frozen as written; for the
  *current* layout, paths, and commands, read
  [Setup](../dev/setup.md) and [The optics stack](../explanation/flux-stack.md).
- Supersedes: [ADR-0004](0004-own-flux-text-bindings.md) (flux-text is no
  longer a separate library)
- Amends: [ADR-0001](0001-flux-graphics-stack.md) (the stack composition)

## Context

flux was reorganised for v0.1. The old monorepo held four libraries
(`flux-core`, `flux-text`, `flux-md`, `flux-ui`); the new layout is three
separate repositories, one library each:

```
L1  flux   (../flux)   rendering engine: Vulkan + canvas + text (one lib)
L2  loom   (../loom)   immediate-mode UI engine (was flux-ui)
L3  weave  (../weave)  application toolkit: windows, event loop, a11y
```

Two consequences forced changes in wisp:

- `flux-text` was merged into `libflux` as the `text` module (`flux::text`).
  There is no longer a separate library or `-sys` crate to bind, so
  [ADR-0004](0004-own-flux-text-bindings.md) is void.
- `flux-ui` became [`loom`](https://github.com/ming2k/loom), a standalone
  repo. Its API is ABI-identical to the old `flux-ui` binding; only the
  crate name and the build wiring changed (`flux_ui::` → `loom::`).
- `flux-md` was removed outright. Markdown rendering is a format concern, not
  a rendering-engine concern; consumers parse their own format and draw
  through flux + loom. wisp never actually used it at runtime.

weave (L3) is the application entry point. wisp-app's `window::run()` is
`weave::Application::run(Config, build, Some(paint))` — weave owns the window,
GPU device, event loop, IME protocol, system theme watching, and the AT-SPI
a11y bridge. wisp owns the document model, the page painter (called from the
paint closure, compositing under loom's chrome), and the Editor's input
routing (driven from the per-frame `loom::Input` snapshot weave hands to the
build closure).

To enable this shape, weave's per-frame closure had to grow: the original
`Application::run(Config, FnMut(&mut Frame))` signature gave the closure only
a `&mut Frame`, with no canvas and no input snapshot. wisp's two-renderer
composition (loom chrome + wisp's flux-canvas page painter) and its
self-owned Editor caret / IME / scroll routing cannot fit that closure. The
weave public API was extended as part of this ADR (see "weave API additions"
below) so a host can both composite its own document surface under the chrome
*and* consume the per-frame input snapshot.

The current `window.rs` is a near-feature-complete weave port (~1450 lines,
vs the pre-migration 3111-line winit/ash implementation). It opens the
window, renders the current note through `page::paint_note`, renders the
chrome through `chrome::build`, routes keyboard / scroll / mouse / IME
through the input snapshot, and persists notes. Features ported:

- **Editor keyboard**: typing, caret moves (incl. Ctrl+arrow word jumps),
  Backspace/Delete/Return/Tab, Ctrl+S/N/Z/Y/A/C/X/V, Escape clears
  selection / closes overlays.
- **Mouse**: click-to-caret (`page::hit_test_note`), drag-select,
  double-click word select, triple-click line select, scrollbar drag.
- **Scroll**: wheel + scrollbar drag, clamped to content height.
- **Find/replace**: Ctrl+F opens, Ctrl+H toggles replace, Enter/Shift+Enter
  next/prev, Ctrl+Enter replaces one, Tab switches fields, Replace All.
- **Palette**: Ctrl+P opens the note switcher, arrow keys navigate, Enter
  opens, store-side full-text search.
- **Chrome interactions**: sidebar collapse/expand, note open, working-note
  close (with dirty-confirm dialog), trash, inline alias edit (right-click
  context menu), settings page save/cancel/reset.
- **IME preedit**: read from the per-frame `loom_input.preedit_utf8` and
  passed to `page::paint_note` for in-line composition rendering.

Still deferred (preserved in git history):

- **Caret auto-scroll-into-view** on caret moves (the page metrics are
  already published by the paint closure; the re-anchor logic needs wiring).
- **Image clipboard paste** (`arboard::Clipboard::get_image` → re-encode
  → `Store::add_media` → Markdown reference). Inline image rendering via
  `![](ref)` *is* wired up — the paint closure scans `parsed_blocks` for
  `Block::Image`, reads bytes from `Store::read_media`, uploads via
  `ImageCache::load` borrowing weave's device, and `page::paint_note`
  draws from the cache.
- **File drop** (was winit `WindowEvent::DroppedFile`; needs weave to
  expose drop events to the build closure, the same way it exposes input).
- **Window title updates** on note switch (was `winit::window::Window::
  set_title`; needs a weave accessor).

HiDPI, cursor appearance, and scroll direction are handled by weave (the
L3-owns-the-window layer), not wisp:

- weave reports the current `wl_surface.preferred_buffer_scale` through
  `PaintHost::scale()`; the paint closure wraps page draw in
  `canvas.save / scale(s, s) / ... / restore` plus `engine.set_scale(s)`.
- `weave_set_cursor(WEAVE_CURSOR_TEXT)` etc. use the modern
  **`wp_cursor_shape_v1`** protocol (wayland-protocols ≥ 1.32): the
  compositor renders the cursor with **its own configured theme**, so the
  cursor always matches the user's desktop (Adwaita on GNOME, Breeze on
  KDE, …). The previous approach (`wayland-cursor` + `wl_cursor_theme_load`)
  hard-coded the legacy "default" X11 theme and produced visually
  mismatched cursors; that path was removed entirely. Compositors that
  don't support cursor-shape-v1 leave `weave_set_cursor` as a no-op (the
  compositor's default arrow stays).
- weave passes Wayland's native scroll sign through unchanged (positive =
  content moves up) and implements `wl_pointer.axis.value120` (modern
  compositors deliver wheel events there, not the deprecated `axis` event).
  The old "negate to match GLFW convention" code inverted the scroll
  direction and was removed.

The whole stack is Wayland-only. wisp-app no longer depends on `winit`,
`ash`, `ash-window`, or `raw-window-handle` — weave owns the window end to
end. X11 references in the docs were dropped; if a future X11 / macOS /
Windows port happens, it will be a weave backend (`app_x11.c` /
`app_cocoa.m` / `app_win32.c`) and wisp-app stays unchanged.

None of those deferred items block the editing loop or the chrome.

## Decision

wisp builds against the split stack:

1. **flux** — single path dependency on `../flux/crates/flux`; text reaches
   wisp as the `flux::text` submodule. No `flux-text` dependency.
2. **loom** — single path dependency on `../loom/crates/loom`; replaces the
   former `flux-ui` dependency. All `flux_ui::*` references in wisp become
   `loom::*`.
3. **weave** — per-crate dependency of `wisp-app`. `window::run()` is
   `weave::Application::run(Config, build, Some(paint))`. The build closure
   consumes the per-frame `loom::Input` for Editor + chrome actions; the
   paint closure runs `page::paint_note` under loom's chrome.
4. **flux-md** — dependency removed (it was declared but never `use`d).

The dev build wires `FLUX_BUILD_DIR`, `LOOM_BUILD_DIR`, and `WEAVE_BUILD_DIR`
in `.cargo/config.toml`. `loom-sys` and `weave-sys` grew dev-mode
`<LIB>_BUILD_DIR` mirrors of flux-sys's logic (and prepend their deps'
uninstalled trees to `PKG_CONFIG_PATH` so `Requires:` chains resolve to the
matching freshly-built libraries, not any stale system copy).

## weave API additions (performed as part of this ADR)

To make the eventual migration feasible, the weave public API was extended
in the same change:

- `weave_build_fn` now takes `(loom *ui, const loom_input *in, void *user)`,
  giving the host the same per-frame input snapshot loom is consuming —
  enough to drive an editor's keyboard / mouse / scroll / IME routing
  without owning the event loop.
- `weave_paint_fn` runs inside an open `flux_canvas_begin/end` pair,
  *before* `loom_render`, and receives **the canvas, the device weave
  owns, and the current device-pixel ratio**: `(flux_canvas *canvas,
  flux_device *device, float scale, void *user)`. The device is critical:
  hosts that need a device-dependent context (e.g. `flux::text::Text` for
  shaping) MUST borrow weave's device rather than opening their own — two
  `flux_device`s in one process is unsupported and segfaults. The scale
  is critical for HiDPI: hosts painting canvas content directly must wrap
  their draw in `flux_canvas_save / scale / ... / restore` (and call
  `flux_text_set_scale`) — loom handles its own chrome scaling; the host
  only scales its document-surface portion. wisp wraps the borrowed
  pointers in a `ManuallyDrop`-protected RAII handle so the temporary
  does not release / destroy weave's device or canvas.
- `loom::Input` gained `from_raw_ref(*const loom_input) -> &Input` so a host
  receiving a borrowed snapshot from weave can wrap it without copying.

With these, the target shape is:

```text
weave::Application::run(config, |frame, input| { /* chrome + editor input */ },
                                       Some(|host| {
                                           // page paint via host.canvas(),
                                           // device-dependent setup via
                                           // host.device(), HiDPI scaling
                                           // via host.scale()
                                       }))?;
```

The Wayland backend's frame loop was updated to call `paint` between
`flux_canvas_begin` and `loom_render`, passing the live device. The same C
contract is the forward-compat target for the future Win32 / Cocoa backends.

## Alternatives

- **Adopt weave's `Application::run` as-is (pre-extension).** Rejected: the
  original signature gave the closure only `&mut Frame`, with no canvas and
  no input snapshot. wisp's two-renderer composition (loom chrome + wisp's
  flux canvas page painter) and its self-owned Editor caret / IME / scroll
  routing cannot fit that closure without weave first growing the API.
- **Vendor loom into the flux checkout.** Rejected: the project deliberately
  split loom out so it can evolve independently with its own release cadence.
- **Keep depending on the old monorepo paths.** Rejected: those paths no
  longer exist; `../flux/core/bindings/...`, `../flux/text/...`,
  `../flux/ui/...` are all gone.

## Consequences

- `cargo check` and all 122 tests pass against the split stack.
- `wisp-render` no longer re-exports a `flux_text` crate; `wisp-render::text`
  types now come from `flux::text`. Callers that wrote
  `use wisp_render::flux_text::...` must switch to `flux::text::...`.
- `.cargo/config.toml` carries `FLUX_BUILD_DIR`, `LOOM_BUILD_DIR`, and
  `WEAVE_BUILD_DIR`.
- The loom checkout must be present beside flux and wisp (`../loom`).
  `loom/crates/loom/Cargo.toml` previously pointed at a non-existent
  `../flux-new`; that was corrected to `../flux` as part of this ADR.
- weave's public API now exposes the input snapshot and the canvas to host
  closures. This is a breaking change for existing weave examples (their
  `build` fn gained an `in` parameter) but is what non-loom-only hosts
  need.
- `window.rs` is a near-feature-complete weave port (~1450 lines, down from
  the pre-migration 3111). The deferred items (caret auto-scroll, image
  paste, file drop, window title updates) are listed in the body above;
  none block the editing loop or the chrome.

## See Also

- [The flux Stack](../explanation/flux-stack.md)
- [ADR-0001: Render through the flux graphics stack](0001-flux-graphics-stack.md)
- [ADR-0004: wisp owns the flux-text Rust bindings](0004-own-flux-text-bindings.md) (superseded)
- [Setup](../dev/setup.md)

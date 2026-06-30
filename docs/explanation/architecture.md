# Architecture

wisp is a what-you-see-is-what-you-get note-taking application written in
Rust. It renders through the [optics](../optics) graphics stack
(flux / lens / iris) and keeps notes in a built-in, auto-managed store so the
user never thinks about files. This page is the system overview; the sibling
pages cover the
[rendering pipeline](rendering-pipeline.md), the
[storage model](storage-model.md), and [the optics stack](flux-stack.md) in
depth.

## Product principles

1. **Capture is instant.** Launch lands the user in a writable buffer — the
   most recent note or a blank one. `Ctrl+N` starts another note, and `Ctrl+S`
   saves without exposing a file dialog.
2. **The Markdown is the document.** Like Typora, there is no split
   editor/preview. Source and rendered form are one surface; the caret's line
   shows raw Markdown while other lines render styled. See
   [ADR-0003](../adr/0003-active-line-reveals-markup.md).
3. **Notes are managed, not filed.** The store owns persistence: stable ids,
   explicit saves, listing, and search. The user organizes by writing and
   searching.
   See [ADR-0002](../adr/0002-plain-markdown-managed-store.md).
4. **Media is first-class.** An embedded image is stored content-addressed
   alongside notes and rendered inline.

## Crates

wisp is a Cargo workspace of four crates with a strict dependency direction:
`wisp-app` depends on `wisp-core`, `wisp-md`, and `wisp-render`; `wisp-render`
depends on flux; `wisp-app` additionally depends on lens for the chrome and
iris for the window/event loop; neither `wisp-core` nor `wisp-md` depends on
anything graphical or on each other.

| Crate | Responsibility | Depends on |
|-------|----------------|------------|
| `wisp-md` | The Markdown stack: block parsing, inline spans, the caret-driven editor over a Markdown source buffer, and Markdown → HTML export. No identity, no I/O. | std only |
| `wisp-core` | Note identity (`NoteId`, `Note`), the auto-managed note store, and user data (aliases, groups, settings). | std only |
| `wisp-render` | Drawing over flux: colour, theme, text shaping, image upload. | `flux` (incl. `flux::text`) |
| `wisp-app` | The binary: the iris `Application::run` entry point, the per-frame input routing, the page painter invocation, the chrome build, and the open-note + Editor state. | `wisp-core`, `wisp-md`, `wisp-render`, `lens`, `iris` |

Because `wisp-md` and `wisp-core` have no graphics dependency, the parser,
editor, store, and settings are fully unit-testable without a GPU and
reusable for headless tooling. See [Project Layout](../dev/project-layout.md)
for the module map and [ADR-0008](../adr/0008-extract-markdown-stack.md) for
why the Markdown stack lives in its own crate.

## Two render paths, one painter

`wisp-app` can drive flux two ways, and both call the same page painter:

- **Headless** renders to an offscreen flux surface and reads the pixels back
  to a PNG — deterministic and windowless.
- **Windowed** renders to a flux swapchain on a `VkSurfaceKHR` obtained from a
  winit window.

Sharing one painter means a correct headless image implies a correct window
frame. The mechanics are in [Rendering Pipeline](rendering-pipeline.md).

## Why the editor carries its own render path

A Typora-style surface needs a caret model, exact hit mapping, and live inline
styling on top of a read-only Markdown renderer. Rather than wire those into a
separate rendering library, wisp builds its own line-based layout directly
over `flux::text` and the flux canvas. See
[The WYSIWYG Editor](wysiwyg-editor.md) for the full boundary and
[The flux Stack](flux-stack.md).

## Current limits

wisp is early. The editor supports caret movement, click-to-place-caret,
editing, inline styling, and scrolling, but not yet selection or undo/redo;
images render but are not yet ingested from paste or drop. The
[Roadmap](../dev/roadmap.md) tracks what is done versus planned.

## See Also

- [Rendering Pipeline](rendering-pipeline.md)
- [Storage Model](storage-model.md)
- [The flux Stack](flux-stack.md)
- [Architecture Decision Records](../adr/index.md)

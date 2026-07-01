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
2. **Plain text is the capture surface.** The editor presents one live
   writing surface and stores the in-memory note as a typed document graph.
   Markdown remains a portable serialization and source-view format, not the
   primary editing interface. See
   [ADR-0009](../adr/0009-typed-object-graph-ir.md).
3. **Notes are managed, not filed.** The store owns persistence: stable ids,
   explicit saves, listing, and search. The user organizes by writing and
   searching.
   See [ADR-0010](../adr/0010-sqlite-store.md).
4. **Media is first-class.** An embedded image is stored content-addressed
   alongside notes and rendered inline.

## Crates

wisp is a Cargo workspace with a strict dependency direction: `wisp-app`
depends on `wisp-core`, `wisp-doc`, `wisp-md`, and `wisp-render`;
`wisp-render` depends on flux; `wisp-app` additionally depends on lens for
the chrome and iris for the window/event loop. The core document, Markdown
bridge, store, and renderer stay separated so Markdown parsing is one
replaceable boundary instead of the editor's source of truth.

| Crate | Responsibility | Depends on |
|-------|----------------|------------|
| `wisp-doc` | Typed document graph, spans, marks, and structural editing operations. No identity, no I/O. | std only |
| `wisp-md` | Markdown bridge: parse Markdown into `wisp-doc`, serialize `wisp-doc` back to Markdown, and export Markdown-derived HTML/PDF. No identity, no I/O. | `wisp-doc` |
| `wisp-core` | Note identity (`NoteId`, `Note`), the auto-managed note store, and user data (aliases, groups, settings). | std only |
| `wisp-render` | Drawing over flux: colour, theme, text shaping, image upload. | `flux` (incl. `flux::text`) |
| `wisp-app` | The binary: the iris `Application::run` entry point, the per-frame input routing, the page painter invocation, the chrome build, and the open-note + Editor state. | `wisp-core`, `wisp-md`, `wisp-render`, `lens`, `iris` |

Because `wisp-doc`, `wisp-md`, and `wisp-core` have no graphics dependency,
the document model, Markdown bridge, store, and settings are fully
unit-testable without a GPU and reusable for headless tooling. See
[Project Layout](../dev/project-layout.md) for the module map and
[ADR-0009](../adr/0009-typed-object-graph-ir.md) for why the typed document
graph is the editor truth.

## Two render paths, one painter

`wisp-app` can drive flux two ways, and both call the same page painter:

- **Headless** renders to an offscreen flux surface and reads the pixels back
  to a PNG — deterministic and windowless.
- **Windowed** renders to a flux swapchain on a `VkSurfaceKHR` obtained from a
  winit window.

Sharing one painter means a correct headless image implies a correct window
frame. The mechanics are in [Rendering Pipeline](rendering-pipeline.md).

## Why the editor carries its own render path

A structured WYSIWYG surface needs a caret model, exact hit mapping, rich-text
marks, selection affordances, and live inline styling on top of typed document
objects. Rather than wire those into a separate rendering library, wisp builds
its own line-based layout directly over `flux::text` and the flux canvas. See
[The WYSIWYG Editor](wysiwyg-editor.md) for the full boundary and
[The flux Stack](flux-stack.md).

## Current limits

wisp is early. The editor supports caret movement, click-to-place-caret,
selection, undo/redo, inline styling, scrolling, pasted images, and typed
blocks, but richer dialogs for marks that need extra data, such as links, are
still growing. The
[Roadmap](../dev/roadmap.md) tracks what is done versus planned.

## See Also

- [Rendering Pipeline](rendering-pipeline.md)
- [Storage Model](storage-model.md)
- [The flux Stack](flux-stack.md)
- [Architecture Decision Records](../adr/index.md)

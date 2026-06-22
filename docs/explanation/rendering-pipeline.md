# Rendering Pipeline

How a note becomes pixels. wisp renders through flux's 2D canvas and
`flux::text`'s glyph runs, with one page painter shared by the windowed and
headless paths.

## The per-frame loop

Both paths follow the same flux frame envelope:

```text
surface.begin_frame()          acquire a frame
engine.frame_reset()           reclaim the per-frame glyph arena
canvas.begin(frame, clear)     start recording, clear to the theme background
page::paint_note(...)          lay out and draw the note
canvas.end()                   finish recording
frame.submit(); frame.present()
```

The windowed path acquires the frame from a swapchain surface and presents to
the window; the headless path uses an offscreen surface and, after present,
reads the pixels back. See [ADR-0001](../adr/0001-flux-graphics-stack.md).

## The page painter

`paint_note` is line-based: it walks the note body line by line, tracking each
line's byte offset, and styles each line by its Markdown role (heading,
paragraph, bullet, fenced code, or standalone image). Working at the line
level keeps two things exact and cheap:

- **Caret placement.** The caret is a byte offset. The painter finds the line
  it falls on and measures the prefix of that line to position the insertion
  bar.
- **Two-granularity source reveal.** Block markers (`#`, `-`, `>`, `[ ]`) flip
  per line: the caret's line draws them raw so they stay editable, other
  lines draw a glyph or bar. Inline markup (`**bold**`, `` `code` ``,
  `[[wikilink]]`) reveals per element via a single shared renderer,
  `render_inline_with_reveal`: only the element the caret is within one
  source byte of draws its markers. Source mode (`Ctrl+/`) forces both
  layers visible everywhere. See [ADR-0003](../adr/0003-active-line-reveals-markup.md).

Inline styling on non-revealed runs comes from `wisp_core::inline_spans`,
which splits a line into bold, code, and plain runs; the shared renderer
walks those runs left to right, advancing by each run's measured width and
flipping the markers in or out per the adjacency rule above.

Images use the structured parse: a standalone `![alt](src)` line draws the
decoded texture from the [`ImageCache`](../reference/api.md) scaled to the
content width — unless it is the caret line, where the raw Markdown shows
instead.

## Text

Text goes through `wisp_render::TextEngine`, which pairs a `flux::text`
shaping context with a per-frame arena for the glyph quads. `measure` reports
a run's extent for layout; `draw` shapes and paints it as one batched glyph
run. `flux::text` owns shaping, kerning, BiDi, and the glyph atlas. See
[The flux Stack](flux-stack.md).

Soft-wrapping is not done yet: `flux::text`'s current layer shapes single
runs, so the painter draws source lines as written. Wrapping arrives when
`flux::text` grows a wrapping layer.

## Chrome

The window composites two renderers onto one flux canvas each frame: wisp's
own page painter for the document, and **loom** (an immediate-mode UI engine,
used in embedded mode) for the chrome — the collapsible sidebar (activity
strip + note-list panel) and the settings page. The sidebar has a fixed
width, so the app knows where the editor region begins without querying
loom's layout: it paints the note into the space to the right, and loom draws
the sidebar (and, in settings view, the settings widgets) over the rest. loom
draws through the same `flux::Canvas`, so there is still one frame envelope
and one present.

## Anti-aliasing

Vector fills in flux's canvas are anti-aliased two ways. The canvas renders to a
4x **MSAA** target and resolves to the surface, which smooths arbitrary path
edges. Rounded rectangles and circles — the bulk of the UI chrome (buttons,
checkboxes, radios) — additionally use a **signed-distance-field** fill: the
fragment shader computes coverage from the screen-space distance to the shape,
giving *resolution-independent* edges that stay crisp at 100% scale, where MSAA
alone (a fixed sample budget per pixel) still looks coarse. Text is unaffected:
glyphs carry their own coverage AA from the atlas.

## HiDPI

The painter works entirely in **logical pixels** — DPI-independent units. The
canvas owns the **content scale** (the surface's device-pixel ratio): the
window sets it once with `canvas.set_scale(scale)` and on each
scale-factor change, and flux maps logical coordinates onto the physical
surface from there. `flux::text` reads that same scale from the canvas to
rasterise glyphs at the device resolution, so text stays crisp at any scale
without the painter knowing the ratio. The headless path leaves the scale at
`1.0`, where logical and physical pixels coincide.

## Scrolling

`paint_note` takes a vertical scroll offset and returns page metrics: the
total content height and the caret's position. The window uses these to clamp
scrolling to the content and to auto-scroll so the caret stays in view.

## Headless verification

The offscreen surface makes rendering deterministic and windowless: render a
known note, read the pixels back, and inspect or compare them. This is how
rendering changes are verified without a display server. See
[How to Render a Note to a PNG](../how-to/render-a-note-to-png.md).

## See Also

- [Architecture](architecture.md)
- [The WYSIWYG Editor](wysiwyg-editor.md)
- [The flux Stack](flux-stack.md)
- [API Reference](../reference/api.md)

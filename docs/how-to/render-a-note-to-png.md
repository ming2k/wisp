# How to Render a Note to a PNG

Render a note headlessly — no window, no display server — and write the result
to a PNG. Use this for visual checks and as the basis for pixel-level tests.

This assumes a working build; see [Setup](../dev/setup.md).

## Render the sample note

```bash
cargo run -p wisp-app -- --png scratch/note.png
```

This renders the built-in sample note to `scratch/note.png` at 800×600. Omit
the path to use the default, `scratch/wisp-note.png`.

## How it works

The `--png` path creates a headless flux device, an offscreen surface, and a
canvas, then calls the shared page painter and reads the pixels back:

```text
headless_device()  →  Surface::offscreen(w, h)  →  Canvas::new(surface)
begin_frame → canvas.begin(clear) → paint_note → canvas.end → submit → present
surface.read_pixels(&mut buf)  →  write PNG
```

Because the window and headless paths share `paint_note`, a correct PNG
implies a correct window frame.

## Render your own note

To render arbitrary Markdown, construct an `Editor` over a `Note` and call the
headless renderer. In `wisp-app`:

```rust
use wisp_core::{Editor, Note};

let editor = Editor::new(Note::from_markdown("# Title\n\nSome **body**."));
headless::render_to_png(&editor, &[], std::path::Path::new("scratch/mine.png"))?;
```

The second argument is a list of `(reference, bytes)` media pairs; pass an
empty slice when the note has no images. To include images, see
[How to Embed an Image in a Note](embed-an-image.md).

## See Also

- [CLI Reference](../reference/cli.md)
- [Rendering Pipeline](../explanation/rendering-pipeline.md)

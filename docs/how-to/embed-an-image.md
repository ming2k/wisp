# How to Embed an Image in a Note

Store an image in a note's store and render it inline. wisp stores media
content-addressed and references it with standard Markdown.

This assumes a working build; see [Setup](../dev/setup.md).

## Store the image and reference it

Add the bytes to the store and embed the returned reference in the note body:

```rust
use wisp_core::{Editor, Note, Store};

let store = Store::open("scratch/store")?;
let png: Vec<u8> = std::fs::read("photo.png")?;
let reference = store.add_media(&png, "png")?;   // "media/<hash>.png"

let body = format!("# Trip\n\n![a photo]({reference})\n");
let mut note = Note::from_markdown(body);
store.save(&mut note)?;
```

`add_media` names the blob by a hash of its bytes, so adding the same image
twice returns the same reference and stores one copy.

## Render it

The renderer resolves `media/...` references through the store. For a headless
render, pass the decoded bytes alongside the editor:

```rust
let media = vec![(reference.clone(), store.read_media(&reference)?)];
let editor = Editor::new(note);
headless::render_to_png(&editor, &media, std::path::Path::new("scratch/out.png"))?;
```

In the window, image references are loaded from the store automatically the
first time they appear, decoded, and uploaded once via the
[`ImageCache`](../reference/api.md).

## Try the built-in demo

To see the whole path end to end without writing code:

```bash
cargo run -p wisp-app -- --png-media scratch/media.png
```

This generates an image, stores it under `scratch/store/`, embeds it, and
renders the note to `scratch/media.png`.

## Notes

- Supported formats are PNG and JPEG (the decoders `wisp-render` enables).
- A standalone `![alt](src)` on its own line renders as the image; on the
  caret's line it shows the raw Markdown so it stays editable. See
  [ADR-0003](../adr/0003-active-line-reveals-markup.md).

## See Also

- [Storage Model](../explanation/storage-model.md)
- [API Reference](../reference/api.md)

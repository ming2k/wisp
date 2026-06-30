# Project Layout

Where wisp's code lives, what each part owns, and where new files go. For the
design narrative, see [Architecture](../explanation/architecture.md).

## Source tree

```text
wisp/
├── Cargo.toml              workspace + shared dependency versions
├── .cargo/config.toml      FLUX/LENS/IRIS_BUILD_DIR wiring (shared ../optics/build)
├── crates/
│   ├── wisp-md/            the Markdown stack: doc + edit + export (no GPU, no I/O)
│   │   └── src/{lib,doc,edit,export}.rs
│   ├── wisp-core/          note identity + note store + user data (no GPU)
│   │   └── src/{lib,id,note,settings,aliases,groups,store,fsutil}.rs
│   ├── wisp-render/        rendering layer over flux
│   │   └── src/{lib,color,theme,text,image}.rs
│   └── wisp-app/           the binary
│       ├── build.rs        bakes the flux + lens + iris rpath into the binary
│       └── src/{main,page,chrome,headless,window}.rs
└── docs/                   documentation (this tree)
```

## Crates and modules

| Module | Purpose |
|--------|---------|
| `wisp-md::doc` | Markdown parsing: `Block` tree, `inline_spans`, fence helpers, wikilink hit-test |
| `wisp-md::edit` | `Editor`: caret, selection, and undo over a Markdown source buffer |
| `wisp-md::export` | `to_html`: Markdown → self-contained HTML |
| `wisp-core::id` | `NoteId`: sortable, time-ordered note identifier |
| `wisp-core::note` | `Note`: identity, Markdown body, timestamps, derived title |
| `wisp-core::settings` | `Settings`: persisted preferences (theme, font size, sidebar) |
| `wisp-core::store` | `Store`: auto-managed persistence and content-addressed media |
| `wisp-render::color` | `Rgba` colour and conversion to flux's packed format |
| `wisp-render::theme` | `Theme`: the palette wisp paints with |
| `wisp-render::text` | `TextEngine`: `flux::text` shaping plus a per-frame arena |
| `wisp-render::image` | `ImageCache`: decode and upload embedded images once |
| `wisp-app::page` | The shared, caret-aware page painter |
| `wisp-app::chrome` | The lens chrome: collapsible sidebar and settings page |
| `wisp-app::headless` | Offscreen render to a PNG |
| `wisp-app::window` | Windowed app: iris device/swapchain, chrome, input, save shortcuts |

## Design references

| Module | Decision / explanation |
|--------|------------------------|
| `wisp-md` | [ADR-0008](../adr/0008-extract-markdown-stack.md) (why the Markdown stack is its own crate) |
| `wisp-app::page` | [ADR-0003](../adr/0003-active-line-reveals-markup.md), [Rendering Pipeline](../explanation/rendering-pipeline.md) |
| `wisp-core::store` | [ADR-0002](../adr/0002-plain-markdown-managed-store.md), [Storage Model](../explanation/storage-model.md) |
| `wisp-render` | [ADR-0001](../adr/0001-flux-graphics-stack.md), [The flux Stack](../explanation/flux-stack.md) |

## Where new files go

- **Pure Markdown logic** (block/inline parsing, the editor model, format
  export) goes in `wisp-md`. It must not depend on `wisp-core`,
  `wisp-render`, or flux — it owns no identity and does no I/O.
- **Identity, persistence, and user data** (note store, aliases, groups,
  settings) go in `wisp-core`. It must not depend on `wisp-md` (the engine
  is downstream of nothing) or `wisp-render` / flux.
- **Drawing** goes in `wisp-render`, which knows geometry and text but not the
  document model.
- **The application** (windowing, input, frame loop, page layout) goes in
  `wisp-app`.
- **flux / lens bindings** are not part of wisp; they live in those projects'
  own checkouts. See [How to Add a flux Binding](../how-to/add-a-flux-binding.md).
- **Tests** live beside the code they cover; see [Testing](testing.md).
- **Documentation** is routed by
  [Documentation Governance](documentation/index.md).

## See Also

- [Architecture](../explanation/architecture.md)
- [Setup](setup.md)

# Project Layout

Where wisp's code lives, what each part owns, and where new files go. For the
design narrative, see [Architecture](../explanation/architecture.md).

## Source tree

```text
wisp/
├── Cargo.toml              workspace + shared dependency versions
├── .cargo/config.toml      FLUX_BUILD_DIR / FLUX_TEXT_BUILD_DIR / FLUX_UI_BUILD_DIR wiring
├── crates/
│   ├── wisp-core/          document model + note store (no GPU)
│   │   └── src/{lib,id,note,doc,edit,settings,store}.rs
│   ├── wisp-render/        rendering layer over flux
│   │   └── src/{lib,color,theme,text,image}.rs
│   └── wisp-app/           the binary
│       ├── build.rs        bakes the flux rpath into the binary
│       └── src/{main,page,chrome,headless,window}.rs
└── docs/                   documentation (this tree)
```

## Crates and modules

| Module | Purpose |
|--------|---------|
| `wisp-core::id` | `NoteId`: sortable, time-ordered note identifier |
| `wisp-core::note` | `Note`: identity, Markdown body, timestamps, derived title |
| `wisp-core::doc` | Markdown parsing: `Block` tree and `inline_spans` |
| `wisp-core::edit` | `Editor`: caret and text operations over a note |
| `wisp-core::settings` | `Settings`: persisted preferences (theme, font size, sidebar) |
| `wisp-core::store` | `Store`: auto-managed persistence and content-addressed media |
| `wisp-render::color` | `Rgba` colour and conversion to flux's packed format |
| `wisp-render::theme` | `Theme`: the palette wisp paints with |
| `wisp-render::text` | `TextEngine`: flux-text shaping plus a per-frame arena |
| `wisp-render::image` | `ImageCache`: decode and upload embedded images once |
| `wisp-app::page` | The shared, caret-aware page painter |
| `wisp-app::chrome` | The flux-ui chrome: collapsible sidebar and settings page |
| `wisp-app::headless` | Offscreen render to a PNG |
| `wisp-app::window` | Windowed app: winit, flux swapchain, chrome, input, save shortcuts |

## Design references

| Module | Decision / explanation |
|--------|------------------------|
| `wisp-core::store` | [ADR-0002](../adr/0002-plain-markdown-managed-store.md), [Storage Model](../explanation/storage-model.md) |
| `wisp-app::page` | [ADR-0003](../adr/0003-active-line-reveals-markup.md), [Rendering Pipeline](../explanation/rendering-pipeline.md) |
| `wisp-render` | [ADR-0001](../adr/0001-flux-graphics-stack.md), [The flux Stack](../explanation/flux-stack.md) |
| flux-text binding | [ADR-0004](../adr/0004-own-flux-text-bindings.md) |

## Where new files go

- **Pure logic** (model, parsing, storage, editing) goes in `wisp-core`. It
  must not depend on `wisp-render` or flux.
- **Drawing** goes in `wisp-render`, which knows geometry and text but not the
  document model.
- **The application** (windowing, input, frame loop, page layout) goes in
  `wisp-app`.
- **flux bindings** are not part of wisp; they live in the flux checkout. See
  [How to Add a flux Binding](../how-to/add-a-flux-binding.md).
- **Tests** live beside the code they cover; see [Testing](testing.md).
- **Documentation** is routed by
  [Documentation Governance](documentation/index.md).

## See Also

- [Architecture](../explanation/architecture.md)
- [Setup](setup.md)

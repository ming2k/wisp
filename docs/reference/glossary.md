# Glossary

Canonical terms used across wisp's documentation and code. Use these spellings
and meanings; avoid the listed synonyms.

| Term | Definition | Related |
|------|------------|---------|
| **Note** | wisp's unit of content: a `NoteId`, a Markdown body, and timestamps. | [API Reference](api.md) |
| **NoteId** | A sortable, time-ordered 128-bit identifier the store uses as a stable key; the user never sees it. Avoid "filename". | [ADR-0002](../adr/0002-plain-markdown-managed-store.md) |
| **Store** | The component that owns note and media persistence so the user never files anything. | [Storage Model](../explanation/storage-model.md) |
| **Block** | One renderable unit of a parsed note: heading, paragraph, bullet, code, or image. | [API Reference](api.md) |
| **Span** | An inline run within a line, carrying bold/code styling. | [API Reference](api.md) |
| **Caret** | The insertion point: a byte offset into the note body kept on a UTF-8 boundary. Avoid "cursor" for the text insertion point. | [API Reference](api.md) |
| **Caret line** | The source line containing the caret; it renders as raw Markdown so markers are editable. | [ADR-0003](../adr/0003-active-line-reveals-markup.md) |
| **Page painter** | The shared routine that lays out and draws a note onto a canvas, used by both the window and headless paths. | [Rendering Pipeline](../explanation/rendering-pipeline.md) |
| **Offscreen surface** | A flux surface with no window, whose pixels are read back for headless rendering and tests. | [Rendering Pipeline](../explanation/rendering-pipeline.md) |
| **flux** | The Vulkan-first C23 graphics library wisp renders through: device, surface, 2D canvas, and text shaping in one library. | [The optics stack](../explanation/flux-stack.md) |
| **flux::text** | flux's text shaping, layout, and glyph-run rendering module (FreeType + HarfBuzz + Fontconfig + FriBidi). | [The optics stack](../explanation/flux-stack.md) |
| **lens** | The immediate-mode UI engine of the optics stack; wisp uses it in embedded mode for the sidebar and settings chrome. | [The optics stack](../explanation/flux-stack.md) |
| **iris** | The L3 application toolkit of the stack: windows, event loop, and a11y; owns the window that wisp renders into. | [The optics stack](../explanation/flux-stack.md) |
| **SDF fill** | A rounded-rect/circle fill whose edges are anti-aliased analytically from a signed-distance field, crisp at any DPI. | [Rendering Pipeline](../explanation/rendering-pipeline.md) |
| **Content-addressed** | Stored under a name derived from a hash of the bytes, so identical media dedupe. | [Storage Model](../explanation/storage-model.md) |
| **WYSIWYG** | What-you-see-is-what-you-get: source and rendered form share one surface, Typora-style. | [Architecture](../explanation/architecture.md) |

# Explanation

Understanding-oriented documentation: how wisp is put together and why. For
decision history, follow the links into the
[Architecture Decision Records](../adr/index.md).

| Page | Topic |
|------|-------|
| [Architecture](architecture.md) | The whole system: principles, crates, and dependencies |
| [The WYSIWYG Editor](wysiwyg-editor.md) | Why wisp has its own render path instead of flux-md, and how the editing layout works |
| [Rendering Pipeline](rendering-pipeline.md) | How a note becomes pixels each frame |
| [Storage Model](storage-model.md) | How notes and media are managed on disk, and the lifecycle of the current note |
| [The flux Stack](flux-stack.md) | What wisp uses from flux and how it is bound to Rust |
| [User Interface](ui/index.md) | How the window chrome is put together: layout, components, interaction, and theming |

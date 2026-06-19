# User Interface

How wisp's window is put together and why. The whole surface is the **chrome**
— everything except the document the editor paints — built with
[flux-ui](../../reference/glossary.md) in immediate mode over the same flux
canvas the page painter draws into. The split between chrome and the editor is
the central design choice; the sibling pages expand each part of it.

| Page | Topic |
|------|-------|
| [Layout](layout.md) | The window's fixed-width regions and how the editor origin is derived |
| [Components](components.md) | Each chrome region: purpose, state, and behavior |
| [Interaction](interaction.md) | Action flow, overlay lifecycle, and keyboard routing between host and chrome |
| [Theming](theming.md) | Light/dark tokens, corner radius, and border width |

For exact widget signatures and layout constants, see the
[UI Widget Reference](../../reference/ui-widgets.md). The broader rendering
model — including how the chrome and the page painter share one frame — is in
[Rendering Pipeline](../rendering-pipeline.md).

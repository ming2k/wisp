# Layout

The window is a fixed-width sidebar on the left and a flexible main region on
the right. The split is by **constants, not by querying loom's layout**, so
the app knows the editor's origin before the chrome builds. This keeps the
editor's pixel-precise caret mapping independent of immediate-mode layout
resolution.

## Regions

Each frame, `chrome::build` opens one root row and lays out three siblings left
to right:

```text
┌──────────┬────────────────────┬──────────────────────────────────┐
│          │                    │  palette? find? settings/editor  │
│  strip   │       panel        │                                  │
│ 48 px    │      210 px        │           flex(1.0)              │
│          │                    │                                  │
│ (always, │ (only if expanded, │                                  │
│ full h)  │  full height)      ├──────────────────────────────────┤
│          │                    │       status bar (30 px)         │
└──────────┴────────────────────┴──────────────────────────────────┘
                ↑ sidebar (strip + panel) runs the full window
                  height; the status bar lives only at the bottom
                  of the main column, to the right of the sidebar.
```

| Region | Width / height | Always visible | Built by |
|--------|----------------|----------------|----------|
| Activity strip | `STRIP_W` = 48 logical px | Yes | `chrome::build` |
| Note-list panel | `PANEL_W` = 232 logical px | Only when `expanded` | `chrome::build` |
| Main region | `flex(1.0)` (remainder) | Yes | `chrome::build`, then the page painter or settings |
| Status bar | `STATUS_BAR_H` = 30 logical px | Yes (inside main, pinned bottom) | `build_status_bar` |

`sidebar_width(expanded)` resolves to `STRIP_W` plus `PANEL_W` when expanded,
or `STRIP_W` alone. The host uses it as the editor's logical x origin every
frame.

## Why fixed widths

loom is immediate-mode: layout is resolved *during* the build closure, and
querying it from outside the frame would require a retained query API wisp does
not want to depend on. By pinning the sidebar to fixed constants, wisp derives
the editor region **before** the chrome builds, so the page painter and the
chrome never race for geometry. The tradeoff — the sidebar does not responsively
resize to its content — is acceptable for a fixed three-region shell.

## The main region and the status bar

The main region is a column. From top to bottom it conditionally stacks the
[palette](components.md#note-palette), the [find bar](components.md#find-bar),
then either the [settings page](components.md#settings-page) or a `flex(1.0)`
spacer that the page painter fills with the document. The
[status bar](components.md#status-bar) is the last child, so the column
naturally reserves `STATUS_BAR_H` for it; the page painter's viewport is
shortened by the same amount so the bar never overlaps the page.

In `View::Settings` the settings widgets paint over the same area; the editor
is simply not drawn that frame.

The editor page still honors `Settings::page_width` as a maximum column width,
but wide windows cap the left offset so the document stays near the sidebar
instead of drifting to the center of the remaining space.

## HiDPI and units

The painter and the chrome both work in **logical pixels** — DPI-independent
units. The window-system scale factor is reported to loom once via
`Ui::set_scale`, which scales the canvas transform so one logical pixel maps to
`scale` device pixels. Text rasterises crisply at any scale because glyph
coverage is carried per-pixel from the atlas. Geometry never has to convert
units at draw time.

See [Rendering Pipeline](../rendering-pipeline.md) for the MSAA and
signed-distance-field anti-aliasing that keep chrome edges crisp, and
[Theming](theming.md) for the colour and shape tokens applied to every region.

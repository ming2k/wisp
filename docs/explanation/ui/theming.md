# Theming

flux-ui renders from a **token set** — a `Theme` value that carries colours,
sizes, and radii. wisp does not pick colours per widget; it selects one of two
built-in sets and tunes two shape tokens, then every widget inherits the
result.

## The two themes

wisp tracks the user choice as `Settings::dark` (a boolean). Each frame,
`chrome_theme(dark)` resolves it to a flux-ui `Theme`:

```text
Theme::light()  when dark == false   (also the Default)
Theme::dark()   when dark == true
```

The chosen theme is passed to `Ui::set_theme` before the build closure runs, so
a toggle in the [settings page](components.md#settings-page) takes effect on the
next frame with no widget-level work.

## Shape overrides

The built-in sets ship with their own corner radii and border widths. wisp
overrides both so the UI's roundness can be tuned in one place rather than per
widget:

| Token | Value | Method |
|-------|-------|--------|
| Corner radius | 4.0 logical px | `Theme::with_corner_radius` |
| Border width | 1.0 logical px | `Theme::with_border_width` |

These apply to every rounded/bordered control — buttons, checkboxes, radios,
the overlay panels — because flux-ui reads them from the active theme at draw
time.

## Colour tokens

`Theme` exposes the colour tokens the chrome and the page painter read. wisp
uses them directly instead of hardcoding RGB values, so light/dark stays
consistent.

| Token | Meaning | Read by |
|-------|---------|---------|
| `bg()` | Window/body background | Status bar fill (`bg().with_alpha(20)`), overlay `bg` |
| `fg()` | Foreground (text) | Labels, titles |
| `accent()` | Interactive highlight | Find-match highlights, active icon-button bar |
| `border()` | Divider/border | Status bar top rule, overlay borders |
| `hover()` / `active()` | Hover / pressed surfaces | Built-in widget styling |
| `disabled()` / `error()` | Disabled / invalid states | Built-in widget styling |

`Color::with_alpha` returns a premultiplied colour, which is why the status bar
can tint the body background with `bg().with_alpha(20)` for a subtle surface
without recomputing the base colour.

## Find-match highlights

The one place wisp derives colours from a token rather than reading it directly
is the [find bar](components.md#find-bar). `FindState::highlights_for` takes the
render `Theme` and produces two alpha levels of `accent()`:

| Match | Colour |
|-------|--------|
| Unfocused | `accent().with_alpha(60)` |
| Focused (where `Enter` lands) | `accent().with_alpha(160)` |

Both flow to the page painter as `Highlight` ranges, so the editor — not the
chrome — paints them over the document. The render theme is separate from the
flux-ui theme; see the [API reference](../../reference/api.md) for `wisp_render::Theme`.

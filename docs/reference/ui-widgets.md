# UI Widget Reference

Exact lookup for the chrome layout constants and the flux-ui widget surface
wisp builds the chrome from. All geometry is in logical pixels. For the
conceptual treatment, see [User Interface](../explanation/ui/index.md).

## Layout constants

Defined in `wisp_app::chrome`.

| Constant | Value | Meaning |
|----------|-------|---------|
| `STRIP_W` | 48.0 | Width of the always-visible activity strip |
| `PANEL_W` | 210.0 | Width of the note-list panel when expanded |
| `STATUS_BAR_H` | 30.0 | Height of the bottom status bar |
| `CTX_MENU_ID` | `"note-context-menu"` | Overlay id for the note context menu |
| `TOASTS_ID` | `"wisp-toasts"` | Overlay id for the toast stack |

`sidebar_width(expanded)` returns `STRIP_W + PANEL_W` when expanded, else
`STRIP_W`. This is the editor's logical x origin.

## Chrome state types

Defined in `wisp_app::chrome`. The host fills a `ChromeState<'_>` each frame
and `chrome::build` consumes it.

| Type | Purpose |
|------|---------|
| `View` | `Editor` or `Settings` — which screen the main region shows |
| `SaveState` | `Saved`, `Modified`, `InMemory` — status-bar save label |
| `Action` | Post-frame request pushed by a widget (open note, close Working row, trash note, find, ...) |
| `NoteRow` | One sidebar row: `id`, `title`, optional `alias`, `dirty` flag |
| `PaletteState` | `Ctrl+P` note-switcher: `open`, `query`, `results`, `selected` |
| `SidebarSearch` | Inline sidebar filter: `open`, `query` |
| `ContextMenuState` | Right-click menu and inline alias edit: `target`, `anchor`, `editing`, `buf`, `preedit` |
| `FindState` | Find/replace: `query`, `replace`, `matches`, `current`, `show_replace` |

## flux-ui widgets

All methods on `flux_ui::Frame`, valid only inside the `Ui::frame` build
closure. Return values are `true` on the frame the interaction fires.

### Containers

| Method | Description |
|--------|-------------|
| `row(body)` / `column(body)` | Horizontal / vertical container; no gap or padding |
| `row_ex(opts, body)` / `column_ex(opts, body)` | Descriptor form with gap, padding, alignment, background |
| `collapsing(label, body)` | Collapsible header; body runs only while expanded |
| `scroll(id, body)` | Scroll area keyed by `id`; combine with `size_next` to cap height |
| `tabs(id, &mut active, strip)` | Tab strip; declare tabs with `tab` |
| `overlay(id, anchor, opts, body)` | Floating layer anchored to a `Rect`; body runs only while open |

### Layout modifiers

Apply to the *next* node unless noted.

| Method | Description |
|--------|-------------|
| `size_next(w, h)` | Fix the next node's size (0 keeps intrinsic on that axis) |
| `flex(grow)` | Give the next node a main-axis grow factor |
| `spacer(size)` | Fixed empty gap along the main axis |
| `separator()` | Horizontal rule |

### Widgets

| Method | Returns | Description |
|--------|---------|-------------|
| `button(label)` | clicked | Standard button |
| `icon_button(id)` | clicked | Flat icon-only button (transparent at rest) |
| `icon_button_active(id, active)` | clicked | Same, with a steady highlight when `active` |
| `selectable(label, selected)` | clicked | Borderless full-width nav row |
| `label(text)` / `label_sized(text, size)` | — | Text label, optionally at a point size |
| `title(text)` | — | Larger, emphasized label |
| `checkbox(label, &mut bool)` | toggled | Bound checkbox |
| `slider(label, &mut f32, min, max)` | changed | Bound slider, clamped to `[min, max]` |
| `radio(label, &mut i32, option)` | picked | Radio that sets `*value = option` |
| `progress(label, value)` | — | Progress bar in `[0, 1]` |
| `textfield(label, &mut TextBuf)` | changed | Single-line field editing a NUL-terminated buffer |
| `tab(label)` | active | Declare one tab inside a `tabs` strip |
| `dropdown(label, &mut i32, &[&str])` | changed | Index dropdown |
| `icon(id, size)` | — | Draw an icon glyph |

### Queries and overlay control

| Method | Description |
|--------|-------------|
| `response()` | Interaction result of the most recently built widget (rect, hover, clicks) |
| `overlay_open(id)` / `overlay_close(id)` | Drive overlay lifecycle from inside a frame |
| `overlay_is_open(id)` | Gate a body on retained overlay state |

`Ui` mirrors the three overlay calls so a host can open or dismiss an overlay
between frames (for example from a keyboard handler).

## Theme tokens

`flux_ui::Theme`, constructed with `Theme::light()` / `Theme::dark()` and tuned
with `with_*` builders. wisp applies `with_corner_radius(4.0)` and
`with_border_width(1.0)` in `chrome_theme`.

| Accessor | Token |
|----------|-------|
| `bg()` / `fg()` | Body background / foreground text |
| `accent()` | Interactive highlight |
| `border()` | Divider / border |
| `hover()` / `active()` | Hover / pressed surfaces |
| `disabled()` / `error()` | Disabled / invalid states |
| `is_dark()` | Best-effort dark-mode detection from luminance |

`Color::with_alpha(a)` returns a premultiplied colour for translucent fills.

## Icons

`flux_ui::Icon` (`#[non_exhaustive]`), used by `icon`, `icon_button`, and
`icon_button_active`. wisp uses these in the activity strip:

| Variant | Used for |
|---------|----------|
| `FileText` | Notes / editor view toggle |
| `Search` | Sidebar quick-filter toggle |
| `Settings` | Settings page |
| `X` | Close affordances (filter `✕`) |

The full set also includes `Sidebar`, `Menu`, `FilePlus`, `Edit`, `Plus`,
`Trash`, `ChevronLeft`, `ChevronRight`. Reach for `sys::fx_icon_id` directly
for ids not wrapped here.

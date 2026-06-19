# CLI Reference

The `wisp` binary (crate `wisp-app`). Run with Cargo during development:

```bash
cargo run -p wisp-app -- <args>
```

## Synopsis

```text
wisp                  Open the editor window
wisp --png [PATH]     Render a sample note to a PNG (no window)
wisp --png-media [P]  Render a note with an embedded image to a PNG (no window)
```

## Commands

| Invocation | Behavior |
|------------|----------|
| `wisp` | Opens the editor window, loading the most recent note from the store or a blank one. Keystrokes edit the note; `Ctrl+S` saves it. |
| `wisp --png [PATH]` | Renders a built-in sample note headlessly to `PATH` and exits. Default `PATH`: `scratch/wisp-note.png`. |
| `wisp --png-media [PATH]` | Generates an image, stores it content-addressed, embeds it in a note, and renders headlessly to `PATH`. Default `PATH`: `scratch/wisp-media.png`. |

Any other argument prints a usage message and exits with status 2.

## Window controls

| Input | Action |
|-------|--------|
| Printable keys | Insert text at the caret |
| `Enter` | Insert a newline |
| `Backspace` / `Delete` | Delete before / at the caret |
| `Tab` | Insert four spaces |
| Arrow keys | Move the caret by character or line |
| `Home` / `End` | Move to line start / end |
| `Ctrl+S` | Save the current note |
| `Ctrl+N` | Start a new note |
| Mouse wheel | Scroll the editor, or the note list when the pointer is over it |
| `Esc` | Leave the settings page back to the editor |
| Notes icon (strip) | Open the sidebar on the notes-list view (Working / History); click again to collapse |
| Search icon (strip) | Open the sidebar on the quick-filter view; type to narrow notes by title, `Esc` or `✕` to close. Clicking Notes or Search switches views in place; clicking the active one collapses the sidebar |
| Working / History row | Expand or collapse that note group |
| Note in the list | Open that note from dirty Working drafts or saved History |
| Gear icon (strip) | Open the settings page (theme, font size, sidebar default) |

## Environment

| Variable | Effect |
|----------|--------|
| `FLUX_BUILD_DIR` | flux-core meson build dir whose uninstalled pkg-config the bindings probe. Set in `.cargo/config.toml`. |
| `FLUX_TEXT_BUILD_DIR` | flux-text meson build dir, likewise. |
| `FLUX_UI_BUILD_DIR` | flux-ui meson build dir, likewise. |
| `XDG_DATA_HOME` | Overrides the store location (`$XDG_DATA_HOME/wisp`). Falls back to `~/.local/share/wisp`. |

## See Also

- [Setup](../dev/setup.md)
- [How to Render a Note to a PNG](../how-to/render-a-note-to-png.md)

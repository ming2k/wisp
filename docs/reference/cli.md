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
| `Ctrl+Enter` | Inside a fenced code block, exit it: append a closing fence (or jump past an existing one) and land the caret on a fresh line below. Outside a code block, behaves like `Enter` |
| `Backspace` / `Delete` | Delete before / at the caret |
| `Tab` | Insert four spaces |
| Arrow keys | Move the caret by character or line |
| `Home` / `End` | Move to line start / end |
| `Ctrl+S` | Save the current note |
| `Ctrl+N` | Start a new note |
| `Ctrl+/` | Toggle between preview (WYSIWYG) and Markdown source mode for the current note |
| Mouse wheel | Scroll the editor, or the note list when the pointer is over it |
| `Esc` | Leave the settings page back to the editor |
| Notes icon (strip) | Open the sidebar on the notes-list view (all notes, most-recently-modified first); click again to collapse |
| Search icon (strip) | Open the sidebar on the quick-filter view; type to narrow notes by title, alias, or body, `Esc` or `✕` to close. Clicking Notes or Search switches views in place; clicking the active one collapses the sidebar |
| NOTES / TRASH header | Expand or collapse that group |
| Note in the list | Open that note (or restore its stashed in-flight edits) |
| Gear icon (strip) | Open the settings page (theme, font size, sidebar default) |

## Environment

| Variable | Effect |
|----------|--------|
| `FLUX_BUILD_DIR` | flux meson build dir, used by flux-sys's dev-mode pkg-config probe. Set by `.cargo/config.toml`; override only if your build tree is elsewhere. |
| `LENS_BUILD_DIR` | lens meson build dir, used by lens-sys's dev-mode pkg-config probe. Set by `.cargo/config.toml` (same shared dir as flux). |
| `IRIS_BUILD_DIR` | iris meson build dir, used by iris-sys's dev-mode pkg-config probe. Set by `.cargo/config.toml` (same shared dir as flux). |
| `XDG_DATA_HOME` | Overrides the store location (`$XDG_DATA_HOME/wisp`). Falls back to `~/.local/share/wisp`. |

## See Also

- [Setup](../dev/setup.md)
- [How to Render a Note to a PNG](../how-to/render-a-note-to-png.md)

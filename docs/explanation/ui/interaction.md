# Interaction

The chrome is built every frame from a `ChromeState` snapshot the host prepares,
and it returns semantic requests through an `actions` queue. Nothing in the
build closure touches the store or the editor directly. This page describes the
three things that cross the chrome/host boundary: the **action** queue, the
**overlay** lifecycle, and **keyboard** routing.

## The action queue

`ChromeState` carries an `actions: &mut Vec<Action>`. Widgets push onto it when
the user does something with a side effect the chrome itself cannot perform
(because it lacks the store or editor). After the frame, the host drains the
queue and applies each effect.

| `Action` variant | Pushed by | Effect the host applies |
|------------------|-----------|-------------------------|
| `OpenNote(NoteId)` | Note row click, palette row click | Load and show that note. If the id is in trash, open it as a read-only preview (`viewing_trash = true`). |
| `ToggleSidebar` | Strip file-text icon | Flip `expanded` |
| `TrashNote(NoteId)` | Context menu `Trash` (active note) | Move the note to store trash |
| `RestoreNote(NoteId)` | Context menu `Restore` (trashed note) | Move the note back from trash to the active list |
| `DeletePermanently(NoteId)` | Context menu `Delete permanently` (trashed note) | Remove the note from the store; irreversible |
| `FindNext` / `FindPrevious` | Find bar Prev / Next | Cycle the focused match |
| `ReplaceOne` / `ReplaceAll` | Find bar Replace / All | Substitute matches in the body |

Pure display state — `view`, `expanded`, `sidebar_search.open`,
`context_menu.editing`, `find.show_replace` — is mutated in place through the
`&mut` fields on `ChromeState`, because it has no consequence outside the chrome
and does not need to round-trip through the host.

## Overlay lifecycle

Overlays are the one piece of chrome state that survives across frames *outside*
the build closure. lens retains per-id open/close state on the `Ui` context;
chrome drives it with three calls, mirrored on both `Frame` and `Ui` so a host
can open or dismiss an overlay from a keyboard handler that runs between frames.

| Call | When |
|------|------|
| `overlay_open(id)` | A widget wants to show the overlay this frame |
| `overlay_close(id)` | The overlay should dismiss (Alias, Trash, click-outside) |
| `overlay_is_open(id)` | Gate the body; resync chrome state if lens auto-dismissed |

wisp uses one overlay:

- **`CTX_MENU_ID`** (`"note-context-menu"`) — the [context menu](components.md#context-menu).
  Opened on a row's right click, anchored at the row's rect. `build_context_menu`
  runs every frame and reconciles chrome state with lens's retained flag, so
  an auto-dismiss (click-outside) tears down `ContextMenuState` cleanly.

Because overlays live on the retained context, a `close` issued from a host
keyboard handler is visible to the next frame's build — the chrome does not need
to remember to dismiss anything itself.

## Keyboard routing

wisp routes keyboard input itself rather than going through lens's text
field, because the editor, the palette, the find bar, the sidebar filter, and
the inline alias editor all want raw keystrokes against their own
buffers. The host (`window::App`) decides which consumer owns a keystroke based
on what is open, in this priority:

1. **Inline alias editor** (`context_menu.editing`) — printable characters
   extend `buf`, `Backspace` pops, `Enter` commits the alias, `Escape`
   cancels.
2. **Find bar** (`find.open`) — printable characters edit `query` (or `replace`
   when focused); `Enter` = next, `Shift+Enter` = previous,
   `Ctrl+Enter` = replace, `Ctrl+H` = toggle replace, `Escape` = close.
3. **Palette** (`palette.open`) — printable characters extend `query`, arrows
   move `selected`, `Enter` opens, `Escape` closes.
4. **Sidebar filter** (`sidebar_search.open`) — printable characters extend
   `query`, `Backspace` edits, `Escape` or the `✕` closes.
5. **Editor** — otherwise keystrokes go to the document.

Global shortcuts (`Ctrl+S`, `Ctrl+N`, `Ctrl+F`, `Ctrl+P`, `Ctrl+H`, and the
view-toggle `Ctrl+/`) are handled before this chain so they work regardless of
focus. The mapping of keys to editor commands is in the [CLI reference](../../reference/cli.md).

### Find bar

`FindState` keeps `matches` as byte ranges against the *current* editor body.
The host calls `recompute` whenever the query or the body changes; the focused
index (`current`) is clamped into range across edits so the user does not lose
their rough position. `next` / `previous` wrap with `rem_euclid`. Match
highlights flow to the page painter via `highlights_for`, which paints the
focused match in a stronger accent than the rest.

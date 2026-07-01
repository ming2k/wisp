# How to Rename or Trash a Note

wisp derives each note's title from the first non-empty line of its body, so
normally you "rename" a note by editing its first line. When you want a
display title that doesn't match the body — for example, to call a long note
"Project X" without disturbing its content — use an **alias**. This guide
also covers moving a note to Trash.

Both actions live behind a right-click context menu on the sidebar.

## Rename a note (set an alias)

1. With the sidebar expanded, find the note in the **NOTES** list.
2. **Right-click** the note row.
3. Pick **Alias** from the context menu.
4. Type the new display title directly in the sidebar row. The field starts
   from the existing alias, or the derived title if none is set.
5. Press **Enter** to commit, or **Esc** to cancel.

The new title replaces the derived title everywhere wisp shows it: the
sidebar, the `Ctrl+P` palette, and search results. The note's body is never
modified — aliases live in the store database, separate from the Markdown
body.

To **clear** an alias and fall back to the derived title: open the alias
editor as above, delete all the text, and save.

## Trash a note

1. Right-click the note row in the sidebar.
2. Pick **Trash**.

The note moves out of the active list and appears under the sidebar's
**TRASH** group. Its alias stays associated with the same id, so the trash row
keeps the same display title. If you trash the note currently open in the
editor, wisp switches to the most-recent remaining note or a fresh blank one.

## Preview, restore, or permanently delete a trashed note

Trashed notes aren't gone yet — you can review them before deciding.

- **Preview.** Left-click a row under **TRASH** to open the note in the
  editor as a read-only preview. The status bar shows
  "Trash preview · read-only"; keystrokes and edits are ignored until you
  open an active note.
- **Restore.** Right-click the trashed row and pick **Restore**. The note
  returns to the **NOTES** list. If you were previewing it, wisp reopens it as
  a normal editable note.
- **Delete permanently.** Right-click the trashed row and pick
  **Delete permanently**. This removes the note from the store and cannot be
  undone.

## See Also

- [Storage Model](../explanation/storage-model.md)
- [ADR-0010: SQLite is the store persistence center](../adr/0010-sqlite-store.md)
- [API Reference](../reference/api.md)

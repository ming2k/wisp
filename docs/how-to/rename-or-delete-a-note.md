# How to Rename or Delete a Note

wisp derives each note's title from the first non-empty line of its body, so
normally you "rename" a note by editing its first line. When you want a
display title that doesn't match the body — for example, to call a long note
"Project X" without disturbing its content — use an **alias**. This guide
also covers permanently deleting a note.

Both actions live behind a right-click context menu on the sidebar.

## Rename a note (set an alias)

1. With the sidebar expanded, find the note under **Working** (unsaved
   drafts) or **History** (saved notes).
2. **Right-click** the note row.
3. Pick **Alias…** from the context menu.
4. Type the new display title. The field starts from the existing alias (or
   the derived title if none is set).
5. Press **Enter** (or click **Save**) to commit, or **Esc** (or **Cancel**)
   to abort.

The new title replaces the derived title everywhere wisp shows it: the
sidebar, the `Ctrl+P` palette, and search results. The note's body is never
modified — aliases live in a sidecar `aliases` file at the store root, so the
`.md` file stays plain Markdown. See
[ADR-0005](../adr/0005-aliases-sidecar.md) for why.

To **clear** an alias and fall back to the derived title: open the alias
editor as above, delete all the text, and save.

## Delete a note

1. Right-click the note row in the sidebar.
2. Pick **Delete**.

The note is permanently removed from the store. There is no undo beyond
restoring the `.md` file from a backup — the body's mtime and id stay
recoverable from backups, but the deletion itself is destructive. If you
delete the note currently open in the editor, wisp switches to the
most-recent remaining note (or a fresh blank one).

## See Also

- [Storage Model](../explanation/storage-model.md)
- [ADR-0005: Aliases are a sidecar file at the store root](../adr/0005-aliases-sidecar.md)
- [API Reference](../reference/api.md)

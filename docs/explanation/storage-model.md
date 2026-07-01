# Storage and Persistence Model

How wisp manages notes and media on disk, and what happens to the current note
from first edit through save, trash, and crash recovery.

The current persistence decision is
[ADR-0010](../adr/0010-sqlite-store.md). Earlier file-based decisions are
recorded in [ADR-0002](../adr/0002-plain-markdown-managed-store.md) and
[ADR-0005](../adr/0005-aliases-sidecar.md).

## On-disk layout

A store has two roots: a **data root** for notes and media, and a **config
root** for user preferences. Both use platform-specific desktop conventions
so wisp behaves like a first-class citizen on Linux, macOS, and Windows.

| Platform | Data root | Config root |
|----------|-----------|-------------|
| Linux | `$XDG_DATA_HOME/wisp` or `~/.local/share/wisp` | `$XDG_CONFIG_HOME/wisp` or `~/.config/wisp` |
| macOS | `~/Library/Application Support/wisp` | `~/Library/Preferences/wisp` |
| Windows | `%LOCALAPPDATA%/wisp` | `%APPDATA%/wisp` |

The data root contains:

```text
<data-root>/
├── wisp.db           notes, trash state, aliases, groups, drafts, metadata
├── .lock             advisory single-writer lock for the note store
└── media/            content-addressed media blobs
    └── <hash>.<ext>
```

The config root contains:

```text
<config-root>/
├── settings          key=value user preferences
└── session           current=<note-id>, the last active note
```

The note body is Markdown text — the same text the editor edits — stored in
SQLite. The database is the authority for note records, trash state, aliases,
groups, and crash-recovery drafts. `settings` and `session` remain small
plain-text files in the config root. Media remain files because they are large,
content-addressed blobs that renderers load directly.

On first launch wisp creates both directories automatically. Settings used to
live in the data root in early versions; if only a data-root `settings` file
exists, wisp still loads it, and the next explicit save writes the settings to
the config root.

Stores from the sidecar era migrate lazily once the app owns the store lock:
legacy `aliases`, `groups`, and `drafts/*.md` files are imported into
`wisp.db`, a migration marker is recorded, and the imported files are removed
best-effort.

## Identity and ordering

Each note has a `NoteId`: a 128-bit, time-ordered identifier (ULID layout)
rendered as 26 Crockford base-32 characters, stored as `notes.id`. Two
properties fall out of this:

- **Creation time is free.** The id embeds its creation timestamp, so
  `created_ms` needs no separate record.
- **Listing order is free.** Lexicographic id order matches creation order.

The last-modified time is stored as `notes.modified_ms`, so listings can sort
without scanning files. The user-visible **title** is derived from the first
non-empty line (heading markers stripped); the user never names or places a
note.

## Note lifecycle

### Opening and recovery

When wisp starts it opens the default store and loads the most recent note.
If a crash-recovery draft exists for that note, the draft is loaded instead
and the editor is marked dirty (the window title and status bar show the
leading `•`) so you know there are unsaved edits to review before saving.
The same recovery logic runs when you switch to another note that has a draft.

### Editing and dirty state

While you type, paste, or undo, wisp keeps the changed body in memory and
marks the note **dirty**. The window title shows a leading `•`; the sidebar
row for the note shows a `*`.

A brand-new note (Ctrl+N, or right-click → New Note) starts as a blank
in-memory buffer with no persisted row in the list. The Recents group shows
a selected `New note` placeholder while that blank buffer is current. **The
first edit persists it immediately**, so the placeholder is replaced by a real
sidebar row right away. After that eager save, the normal dirty flow applies.

The saved `notes.body` value is not changed during ordinary editing. The only
disk activity is the crash-recovery autosave described below.

### Crash-recovery autosave

After `2.5` seconds of inactivity, wisp writes a **draft** copy of the dirty
note to the `drafts` table in `wisp.db`. It also writes that draft before a
dirty body leaves the active editor, such as when the user switches notes,
starts a new note, previews trash, or closes the window normally. Drafts are
verbatim shadows of the in-flight body, separate from the saved `notes.body`.
They are not shown in the sidebar or note list; their only purpose is to
bound data loss in a crash.

- A new keystroke resets the `2.5` second timer.
- Once drafts are written for the current revision, no more drafts are written
  until the body changes again.
- An empty draft removes the draft row, matching the rule that empty notes
  leave no trace.
- If a draft write fails, the status bar shows the autosave error and wisp
  retries instead of treating the autosave as complete.

### Explicit save

Pressing `Ctrl+S` (or selecting **Save**) commits the in-memory body to disk:

1. The body is upserted into the `notes` table.
2. `modified_ms` is updated from the current clock.
3. The note's draft is discarded, because the saved body and editor now agree.
4. The dirty flag clears, the sidebar row loses its `*`, and the sidebar
   refreshes.

Saving an empty note deletes its `notes` row instead. This prevents abandoned
"new notes" from piling up.

### Switching notes

When you open a different note, wisp stashes the current note's in-flight body
in memory and writes the same body to the crash-recovery draft table. Switching
back restores the stashed body immediately; after a restart, the draft is
loaded and the note is marked dirty. You can keep several notes open with
uncommitted changes and bounce between them without losing your place. On a
clean exit, wisp flushes dirty current and stashed bodies as drafts; only
explicit saves update `notes.body`.

### Trash and delete

Trashing a note from the sidebar context menu:

1. Saves any in-flight edits first, so nothing is lost.
2. Sets `notes.trashed = 1`, keeping the same stable id.
3. Discards any draft for that note.
4. Switches the editor to the next most-recent note, or a fresh blank note if
   none remain.

Because trashed notes keep their id, aliases continue to match them through
the same database row. Active note listing and search filter on
`notes.trashed = 0`; the sidebar's **TRASH** group filters on
`notes.trashed = 1`.

## Aliases

A note can optionally carry an **alias** — a user-set display title that
overrides the derived first-line title in lists, the `Ctrl+P` palette, and
search. Aliases live in the `aliases` table, so the Markdown body stays
unchanged. Removing the alias falls back to the derived title with no data
loss. Aliases also participate in search, so a renamed note is findable by
either its visible name or its content.

## Groups

User-defined groups are presentation metadata over notes. Group names live in
the `groups` table, and membership lives in `group_notes`. Joining or leaving
a group never moves a note, and a note can belong to any number of groups.

## Media

Embedded media are **content-addressed**: stored under a name derived from a
hash of their bytes (FNV-1a today), so identical images dedupe to one blob. A
note references a blob with standard Markdown, `![alt](media/<hash>.<ext>)`,
and the renderer resolves it through the store. Because references are
note-relative and blobs live beside the notes, a note stays self-contained.

## Search

`search` is case-insensitive over titles and bodies, returning matches most
recently modified first. An empty query lists everything. It reads note bodies
from SQLite today; a cached index is a possible future optimization, not a
correctness requirement.

## See Also

- [ADR-0010: SQLite is the store persistence center](../adr/0010-sqlite-store.md)
- [ADR-0006: Store follows platform desktop directory conventions](../adr/0006-platform-desktop-directories.md)
- [API Reference](../reference/api.md)
- [How to Embed an Image in a Note](../how-to/embed-an-image.md)

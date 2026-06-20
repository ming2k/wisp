# Storage and Persistence Model

How wisp manages notes and media on disk, and what happens to the current note
from first edit through save, trash, and crash recovery.

The decision behind this model is [ADR-0002](../adr/0002-plain-markdown-managed-store.md);
[ADR-0005](../adr/0005-aliases-sidecar.md) covers the alias sidecar.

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
├── aliases           <id>=<alias> per line; user-set display titles
├── notes/   <id>.md  one file per note
├── trash/   <id>.md  notes moved out of the active list
├── drafts/  <id>.md  crash-recovery shadows of in-flight edits
└── media/   <hash>.<ext>     content-addressed media blobs
```

The config root contains:

```text
<config-root>/
└── settings          key=value user preferences
```

Notes are plain Markdown — the same text the editor edits — so they stay
portable, greppable, and recoverable even though wisp hides the filesystem
from the user. `settings` and `aliases` follow the same plain-text,
atomic-write philosophy so they're just as recoverable.

On first launch wisp creates both directories automatically. Settings used to
live in the data root in early versions; if only a data-root `settings` file
exists, wisp still loads it, and the next explicit save writes the settings to
the config root.

## Identity and ordering

Each note has a `NoteId`: a 128-bit, time-ordered identifier (ULID layout)
rendered as 26 Crockford base-32 characters, used as the filename stem. Two
properties fall out of this:

- **Creation time is free.** The id embeds its creation timestamp, so
  `created_ms` needs no separate record.
- **Listing order is free.** Lexicographic id order matches creation order.

The last-modified time comes from the file's `mtime`, so a listing stays correct
without a sidecar index. The user-visible **title** is derived from the first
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
in-memory buffer with no row in the list. **The first edit persists it
immediately**, so the note shows up in the sidebar right away — there is no
window where a "created" note is missing from the list. After that eager
save, the normal dirty flow applies.

Nothing else is written to the saved `.md` file during editing. The only disk
activity is the crash-recovery autosave described below.

### Crash-recovery autosave

After `2.5` seconds of inactivity, wisp writes a **draft** copy of every dirty
note to `drafts/<id>.md` in the store. Drafts are verbatim shadows of the
in-flight body, separate from the saved note. They are not shown in the
sidebar or note list; their only purpose is to bound data loss in a crash.

- A new keystroke resets the `2.5` second timer.
- Once drafts are written for the current revision, no more drafts are written
  until the body changes again.
- An empty draft removes the draft file, matching the rule that empty notes
  leave no trace.

### Explicit save

Pressing `Ctrl+S` (or selecting **Save**) commits the in-memory body to disk:

1. The body is written to a temporary sibling file.
2. The temporary file is renamed over `notes/<id>.md`, so a crash mid-write
   cannot truncate the existing note.
3. The note's draft is discarded, because the saved body and editor now agree.
4. The dirty flag clears, the sidebar row loses its `*`, and the sidebar
   refreshes.

Saving an empty note deletes its `notes/<id>.md` file instead. This prevents
abandoned "new notes" from piling up.

### Switching notes

When you open a different note, wisp stashes the current note's in-flight body
in memory. Switching back restores the unsaved edits — you can keep several
notes open with uncommitted changes and bounce between them without losing
your place. The stash is per-process; on a clean exit, only the notes you
explicitly saved are persisted (the crash-recovery autosave below covers the
rest).

### Trash and delete

Trashing a note from the sidebar context menu:

1. Saves any in-flight edits first, so nothing is lost.
2. Moves `notes/<id>.md` to `trash/<id>.md`, keeping the same stable id.
3. Discards any draft for that note.
4. Switches the editor to the next most-recent note, or a fresh blank note if
   none remain.

Because trashed notes keep their id, aliases continue to match them through
the same `aliases` sidecar entry. Active note listing and search read from
`notes/`; the sidebar's **TRASH** group reads from `trash/`. This keeps the
storage model file-based and does not require a database.

## Aliases

A note can optionally carry an **alias** — a user-set display title that
overrides the derived first-line title in lists, the `Ctrl+P` palette, and
search. Aliases live in the `aliases` sidecar file as `<id>=<alias>` per line
(one entry per aliased note), so the `.md` body stays pure Markdown. Removing
the alias (or deleting the `aliases` file) falls back to the derived title
with no data loss. Aliases also participate in search, so a renamed note is
findable by either its visible name or its content. See
[ADR-0005](../adr/0005-aliases-sidecar.md) for the design tradeoffs.

## Media

Embedded media are **content-addressed**: stored under a name derived from a
hash of their bytes (FNV-1a today), so identical images dedupe to one blob. A
note references a blob with standard Markdown, `![alt](media/<hash>.<ext>)`,
and the renderer resolves it through the store. Because references are
note-relative and blobs live beside the notes, a note stays self-contained.

## Search

`search` is case-insensitive over titles and bodies, returning matches most
recently modified first. An empty query lists everything. It reads note files
directly today; a cached index is a possible future optimization, not a
correctness requirement.

## See Also

- [ADR-0002: Notes are plain Markdown in an auto-managed store](../adr/0002-plain-markdown-managed-store.md)
- [ADR-0005: Aliases are a sidecar file at the store root](../adr/0005-aliases-sidecar.md)
- [ADR-0006: Store follows platform desktop directory conventions](../adr/0006-platform-desktop-directories.md)
- [API Reference](../reference/api.md)
- [How to Embed an Image in a Note](../how-to/embed-an-image.md)

# Storage Model

How wisp manages notes and media on disk so the user never files anything.
The decision behind this model is [ADR-0002](../adr/0002-plain-markdown-managed-store.md);
this page explains how it works.

## On-disk layout

A store is a directory with two subdirectories:

```text
<root>/
├── notes/   <id>.md          one file per note
└── media/   <hash>.<ext>     content-addressed media blobs
```

The default root is `$XDG_DATA_HOME/wisp`, falling back to
`~/.local/share/wisp`. Notes are plain Markdown — the same text the editor
edits — so they stay portable, greppable, and recoverable even though wisp
hides the filesystem from the user.

## Identity and ordering

Each note has a `NoteId`: a 128-bit, time-ordered identifier (ULID layout)
rendered as 26 Crockford base-32 characters, used as the filename stem. Two
properties fall out of this:

- **Creation time is free.** The id embeds its creation timestamp, so
  `created_ms` needs no separate record.
- **Listing order is free.** Lexicographic id order matches creation order.

The last-modified time comes from the file's mtime, so a listing stays correct
without a sidecar index. The user-visible **title** is derived from the first
non-empty line (heading markers stripped); the user never names or places a
note.

## Saving

Saves are atomic: the body is written to a temporary sibling and renamed over
the target, so a crash mid-write never truncates an existing note. Saving an
empty note removes its file instead — an abandoned "new note" leaves no trace.
The windowed editor keeps edits in its working set until the user presses
`Ctrl+S`; saved-history ordering changes only after that explicit save.

## Search

`search` is case-insensitive over titles and bodies, returning matches most
recently modified first. An empty query lists everything. It reads note files
directly today; a cached index is a possible future optimization, not a
correctness requirement.

## Media

Embedded media are **content-addressed**: stored under a name derived from a
hash of their bytes (FNV-1a today), so identical images dedupe to one blob. A
note references a blob with standard Markdown, `![alt](media/<hash>.<ext>)`,
and the renderer resolves it through the store. Because references are
note-relative and blobs live beside the notes, a note stays self-contained.

## See Also

- [ADR-0002: Notes are plain Markdown in an auto-managed store](../adr/0002-plain-markdown-managed-store.md)
- [API Reference](../reference/api.md)
- [How to Embed an Image in a Note](../how-to/embed-an-image.md)

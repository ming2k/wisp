# Storage Model

How wisp manages notes and media on disk so the user never files anything.
The decision behind this model is [ADR-0002](../adr/0002-plain-markdown-managed-store.md);
this page explains how it works.

## On-disk layout

A store is a directory with a handful of plain-text files at the root and
two subdirectories:

```text
<root>/
├── settings          key=value user preferences
├── aliases           <id>=<alias> per line; user-set display titles
├── notes/   <id>.md  one file per note
├── drafts/  <id>.md  crash-recovery shadows of in-flight edits
└── media/   <hash>.<ext>     content-addressed media blobs
```

The default root is `$XDG_DATA_HOME/wisp`, falling back to
`~/.local/share/wisp`. Notes are plain Markdown — the same text the editor
edits — so they stay portable, greppable, and recoverable even though wisp
hides the filesystem from the user. `settings` and `aliases` follow the same
plain-text, atomic-write philosophy so they're just as recoverable.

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

### Aliases

A note can optionally carry an **alias** — a user-set display title that
overrides the derived first-line title in lists, the `Ctrl+P` palette, and
search. Aliases live in the `aliases` sidecar file as `<id>=<alias>` per line
(one entry per aliased note), so the `.md` body stays pure Markdown. Removing
the alias (or deleting the `aliases` file) falls back to the derived title
with no data loss. Aliases also participate in search, so a renamed note is
findable by either its visible name or its content. See
[ADR-0005](../adr/0005-aliases-sidecar.md) for the design tradeoffs.

### Crash-recovery drafts

While a note has unsaved edits, wisp periodically (every couple of seconds)
writes a **draft** to `drafts/<id>.md` — a verbatim copy of the editor's
in-flight body, separate from the saved note. If wisp or the system crashes,
the next launch prefers the draft over the saved body, marks the editor
dirty, and shows a recovery banner so the user can review (Ctrl+S to keep,
Ctrl+Z to discard). Saving the note normally deletes its draft, since the
saved body and editor then agree. Drafts are an internal reliability feature
— they're never shown in the sidebar — and deleting the `drafts/` directory
is always safe (it just loses a few seconds of unwritten typing).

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
- [ADR-0005: Aliases are a sidecar file at the store root](../adr/0005-aliases-sidecar.md)
- [API Reference](../reference/api.md)
- [How to Embed an Image in a Note](../how-to/embed-an-image.md)

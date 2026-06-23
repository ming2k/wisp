# ADR-0002: Notes are plain Markdown in an auto-managed store

- Status: Accepted (amended by 0009)
- Date: 2026-06-16

## Context

wisp's promise is that the user never files anything: no save dialogs, no
folder hierarchy to maintain. The product still needs durable, portable,
recoverable storage, and fast listing and search.

## Decision

The store owns persistence. Each note is one `<id>.md` file under the
platform data dir, where the id is a sortable, time-ordered `NoteId`. The
on-disk format is plain Markdown — the same text the editor edits. Embedded
media are content-addressed blobs under `media/`. The store derives titles
and timestamps rather than asking the user to name or place anything.

## Alternatives

- A single database (SQLite). Strong query support, but opaque on disk, less
  portable, and not greppable or hand-recoverable.
- A user-managed folder tree of Markdown files. Portable, but pushes filing
  onto the user — the exact burden wisp removes.

## Consequences

- Notes stay portable and greppable even though wisp hides the filesystem.
- Listing and search read note files directly today; a cached index is a
  future optimization, not a correctness requirement.
- Saving an empty note removes its file, so abandoned "new notes" leave no
  trace.
- Identity, ordering, and the on-disk layout are documented in
  [Storage Model](../explanation/storage-model.md).

## See Also

- [Storage Model](../explanation/storage-model.md)
- [API Reference](../reference/api.md)

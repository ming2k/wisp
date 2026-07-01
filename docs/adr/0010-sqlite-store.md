# ADR-0010: SQLite is the store persistence center

- Status: Accepted
- Date: 2026-07-01

## Context

wisp originally stored notes as individual Markdown files and kept user
metadata in sidecar files such as `aliases`, `groups`, and `drafts/<id>.md`.
That layout was easy to inspect, but it scattered one logical store across
several independent persistence mechanisms. Once notes moved into `wisp.db`,
keeping aliases, groups, and crash-recovery drafts as files made startup,
backup, migration, and consistency harder than necessary.

The editor still treats Markdown text as the note body. The question is where
that body and its related metadata should live durably.

## Decision

wisp stores note records, trash state, aliases, groups, crash-recovery drafts,
and store migration metadata in `wisp.db` under the data root. The note body is
stored as Markdown text in the `notes.body` column. Content-addressed media
remain ordinary files under `media/`, and user preferences plus session state
remain in the config root as small `key=value` files.

On first write-locked open after this change, `Store` imports legacy
`aliases`, `groups`, and `drafts/*.md` files into SQLite, records a migration
marker in the database, and best-effort removes the imported legacy files. The
marker prevents stale sidecars from overwriting later database edits.

## Alternatives

- **Keep all sidecars.** This preserves hand-editability, but leaves the store
  split across files and SQLite with no transactional boundary between related
  state.
- **Move media into SQLite too.** This would make the store a single file, but
  large blobs are better left as content-addressed files that renderers can
  load directly and backup tools can dedupe.
- **Return to one Markdown file per note.** This restores greppability, but it
  gives up the simpler trash, draft, alias, and group consistency that the
  database now provides.

## Consequences

- The persistent store has one authority for note metadata and lifecycle
  state: `wisp.db`.
- Crash-recovery drafts no longer require a `drafts/` directory.
- Aliases and groups no longer create `aliases` or `groups` sidecar files.
- Markdown remains the editor and export format, but the on-disk note
  container is SQLite, not one `.md` file per note.
- Older sidecar data migrates forward automatically. There is no reverse
  migration to recreate the sidecar layout.

## See Also

- [Storage Model](../explanation/storage-model.md)
- [API Reference](../reference/api.md)
- [ADR-0002: Notes are plain Markdown in an auto-managed store](0002-plain-markdown-managed-store.md)
- [ADR-0005: Aliases are a sidecar file at the store root](0005-aliases-sidecar.md)

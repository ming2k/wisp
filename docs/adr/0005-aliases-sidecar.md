# ADR-0005: Aliases are a sidecar file at the store root

- Status: Superseded by ADR-0010
- Date: 2026-06-19

## Context

wisp's display title for a note is derived from the first non-empty line of
its body, with leading `#` markers stripped (see `Note::title`). This is one
of the load-bearing decisions from [ADR-0002](0002-plain-markdown-managed-store.md):
the user never names or files anything; notes are plain Markdown, and titles
are free.

Users asked for the ability to rename a note in the sidebar — typically via a
right-click context menu — without disturbing its body. The body must remain
plain Markdown (the source of truth, portable, greppable, recoverable), so the
alias has to live somewhere else.

## Decision

A note's alias is an optional, user-set display title that takes precedence
over the derived title in the sidebar, the `Ctrl+P` palette, search results,
and any other UI surface. Aliases persist as a single `aliases` file at the
store root (next to `settings`), one entry per line as `<id>=<alias>`.
Loading is forgiving: a missing file is empty, malformed lines are skipped,
and empty/whitespace aliases clear the entry. Saving is atomic (write-temp +
rename), matching the existing settings pattern. Embedded newlines in an
alias are stripped at save time so one entry can never spawn a phantom second
line on reload.

The `Store` API gained `load_aliases`, `save_aliases`, `set_alias`, and
`clear_alias`. `list` and `search` take an `&Aliases` and populate the
`NoteMeta.alias` field; `search` matches against the alias in addition to the
derived title and body.

## Alternatives

- **YAML frontmatter in each `.md` file.** Self-contained per file, but it
  violates the invariant that "the body is the source of truth and the file
  is the same text the editor edits" (ADR-0002). It would also force the
  Markdown parser, the export path, and the round-trip tests to know about
  frontmatter.
- **Per-note `.meta` sidecars.** More files in the store directory for no
  benefit at the scale of a personal note collection; also makes "list all
  aliases" an O(N) directory scan instead of a single file read.
- **A SQLite / JSON database.** Strong query, opaque on disk. Rejected for
  the same reasons ADR-0002 rejected SQLite — the store stays text, greppable,
  and hand-editable.

## Consequences

- The plain-Markdown invariant is preserved: a `.md` file is exactly the
  note the editor edits, and removing the `aliases` file falls back to the
  derived title with no data loss.
- A listing needs the aliases map in addition to the per-file metadata. The
  map is loaded once into the app and threaded through `list`/`search`, so
  the cost is one extra file read at startup.
- Aliases are decoupled from notes, so copying a `.md` file out of the store
  loses its alias. This is acceptable: the body is the source of truth, and
  the alias is a UI affordance.
- Search matches against alias, derived title, and body, so a renamed note
  is discoverable both by its visible name and its content.

## See Also

- [ADR-0002: Notes are plain Markdown in an auto-managed store](0002-plain-markdown-managed-store.md)
- [Storage Model](../explanation/storage-model.md)
- [API Reference](../reference/api.md)

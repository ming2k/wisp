# ADR-0008: Extract the Markdown stack into a `wisp-md` crate

- Status: Accepted
- Date: 2026-06-23

## Context

Through 0.1, `wisp-core` carried two unrelated concerns under one roof:

1. The **Markdown stack** — block parsing (`doc`), the caret-and-undo editor
   model over a Markdown source buffer (`edit`), and Markdown → HTML
   export (`export`). Pure logic, no identity, no persistence.
2. The **managed note store** — note identity (`NoteId`, `Note`),
   on-disk persistence (`store`), and user data (`aliases`, `groups`,
   `settings`).

The two were also tangled at one API seam: `Editor` held a `Note` field
(id + body + timestamps) and mutated `note.modified_ms` on every edit. That
meant identity/persistence leaked into the editing model, and every save
site had to rebuild a snapshot via `editor.note().clone()` then overwrite
its body from `editor.body()` — a sign the inner `Note` was already dead
weight. The store's `save` overwrites `modified_ms` from the file's mtime
anyway, so the editor's in-memory `touch()` of it was never read.

The conflation made both sides harder to reason about: any change to
persistence pulled in the editor, and any change to parsing pulled in the
store. It also hid the fact that the editor is just **one possible editing
surface over the parsed view** — a future split-pane preview, an outline
view, or a search indexer could consume `doc` / `export` without the
Typora-style caret model.

## Decision

wisp gains a fourth workspace crate, **`wisp-md`**, holding the Markdown
stack:

```
wisp-md   (crates/wisp-md)   doc.rs + edit.rs + export.rs (no GPU, no I/O)
wisp-core (crates/wisp-core) NoteId + Note + store + aliases + groups + settings
wisp-render                   drawing over flux
wisp-app                      the binary; depends on all three above
```

The dependency direction stays strict and points the obvious way:
`wisp-app` → `wisp-core`, `wisp-md`, `wisp-render`. Neither `wisp-md` nor
`wisp-core` depends on the other.

### Editor API change

`Editor` no longer carries a `Note`. The new shape is:

| Before | After |
|--------|-------|
| `Editor::new(Note)` | `Editor::new(impl Into<String>)` — body only |
| `Editor::empty()` | `Editor::default()` (via the `Default` impl) |
| `editor.note()` / `note_mut()` | removed — caller tracks the `Note` |
| `editor.body()` | unchanged |
| `editor.body_mut()` | added (rare, bypasses undo) |

The `touch()` method (which bumped an in-memory `modified_ms` nobody read)
is removed along with its private `now_ms()` helper. `Store::save` remains
the source of truth for `modified_ms`.

Callers that previously wrote `Editor::new(note)` now keep the `Note`
themselves and hand the editor a body buffer. In `wisp-app` this means the
`App` struct gained a `note: Note` field alongside `editor: Editor`, paired
through a small `set_editor_note(note)` helper that sets both atomically.

### Naming

The crate is named after the **format/domain** it processes (`wisp-md`),
not after the editor or any "engine" concept. The editor is one consumer
of the parsed view; the same `doc` and `export` modules feed the page
painter, the search indexer, and the HTML export path. Naming the crate
`wisp-md` keeps that neutrality visible; `wisp-editor` or `wisp-engine`
would have over-privileged one replaceable UI/UX component.

## Alternatives

- **Keep `wisp-core` as is.** Rejected: the Editor↔Note tangle was a real
  coupling smell (every save site rebuilt the note from `editor.body()`),
  and the crate conflated two unrelated concerns.
- **Name the crate `wisp-engine`.** Rejected: too generic — "engine"
  doesn't say what it engines, and it implies the crate is *the* engine of
  the app rather than one replaceable Markdown stack.
- **Name the crate `wisp-editor`.** Rejected: the editor (`edit.rs`) is
  the bulk of the code, but `doc` and `export` are also first-class
  citizens and are used by non-editor paths (the page painter, the
  exporter). Naming after the editor would have hidden those uses.
- **Split further: `wisp-md` (doc + export) and `wisp-editor` (edit).**
  Considered and rejected: `edit.rs` already calls into
  `doc::code_block_at` for the `Ctrl+Enter` code-block exit affordance, so
  the editor depends on the parser. Splitting would mean a 5th crate to
  encode a one-call dependency. The current editor is also specific enough
  to wisp's Typora-style surface that it isn't worth a separately versioned
  crate yet.
- **Make `wisp-core` depend on `wisp-md` and keep `Note`/`NoteId` in the
  engine crate.** Rejected: `Note` (id + body + timestamps) is a
  persistence concept — the engine is identity-free by design and the
  store owns identity.

## Consequences

- Four-crate workspace. `docs/explanation/architecture.md` and
  `docs/dev/project-layout.md` updated; this ADR records the layering.
- `wisp-app` carries a small amount of new glue: the `App.note` field and
  the `set_editor_note` helper. About 30 call sites that read
  `editor.note().id` now read `self.note.id` directly.
- The `core` CI track grows parallel `cargo clippy -p wisp-md`,
  `cargo test -p wisp-md`, and `cargo doc -p wisp-md` steps (still no GPU,
  still sub-minute).
- `Editor::new` is a breaking API change. Pre-1.0, so within policy.
- A future swap of the Markdown stack (e.g. pulldown-cmark for parsing, or
  a different editor model) can replace `wisp-md` without touching
  `wisp-core`'s persistence or identity shape.

## See Also

- [Architecture](../explanation/architecture.md)
- [Project Layout](../dev/project-layout.md)
- [ADR-0003: The caret's line reveals raw Markdown](0003-active-line-reveals-markup.md)
- [The WYSIWYG Editor](../explanation/wysiwyg-editor.md)

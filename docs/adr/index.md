# Architecture Decision Records

Durable technical decisions for wisp, newest-numbered last. ADRs are
immutable once accepted; to change a decision, write a new ADR that
supersedes the old one. New ADRs start from [the template](template.md).

| ADR | Title | Status |
|-----|-------|--------|
| [0001](0001-flux-graphics-stack.md) | Render through the flux graphics stack | Accepted (amended by 0007) |
| [0002](0002-plain-markdown-managed-store.md) | Notes are plain Markdown in an auto-managed store | Superseded by 0010 |
| [0003](0003-active-line-reveals-markup.md) | The caret's line reveals raw Markdown | Accepted |
| [0004](0004-own-flux-text-bindings.md) | wisp owns the flux-text Rust bindings | Superseded by 0007 |
| [0005](0005-aliases-sidecar.md) | Aliases are a sidecar file at the store root | Superseded by 0010 |
| [0006](0006-platform-desktop-directories.md) | Store follows platform desktop directory conventions | Accepted |
| [0007](0007-split-flux-stack.md) | Adopt the split flux stack (flux + loom, weave deferred) | Accepted |
| [0008](0008-extract-markdown-stack.md) | Extract the Markdown stack into a `wisp-md` crate | Accepted |
| [0009](0009-typed-object-graph-ir.md) | A typed object graph as wisp's document IR | Accepted |
| [0010](0010-sqlite-store.md) | SQLite is the store persistence center | Accepted |

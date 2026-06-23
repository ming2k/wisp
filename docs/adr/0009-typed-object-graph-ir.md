# ADR-0009: A typed object graph as wisp's document IR

- Status: Accepted
- Date: 2026-06-23

## Context

Through 0.1, wisp's in-memory truth is the note's Markdown body string.
Three separate consumers each re-derive what they need from that string:

1. `wisp-md::doc::parse` builds a `Vec<Block>` used only by HTML export and
   search (`wisp-md/src/doc.rs`).
2. `wisp-app::page::paint_note` re-parses the body line-by-line with its
   own scanners (`scan_tables`, `scan_code_blocks`, `scan_paragraphs`,
   `classify`) and never consumes the `Block` tree — its doc comment says
   so outright: *"The structured block model in `wisp_md::doc` is used for
   export/search; this is the editing layout."*
3. `wisp-md::edit::Editor` (~1500 lines) drives a caret over the raw body
   bytes, re-running parse-shaped logic on every keystroke to handle
   soft-breaks, fence boundaries, and code-block exit affordances.

So the body string is the truth, but three models already float above it.
That has real costs:

- **Editing friction is structural, not implementational.** Unmatched
  markup, per-keystroke re-parse, and caret-to-source-byte coupling all
  follow from editing a serialization rather than the thing itself.
- **Stable block identity is impossible.** There is no place to hang a
  durable id that survives re-flowing a paragraph or splitting a list.
  Obsidian's brittle `^id` and Logseq's `((uuid))` show how awkward this
  is to bolt onto a text format.
- **Non-text content cannot fit.** The product direction includes content
  Markdown structurally cannot hold (scores, audio, formula renderers).
  Today's `Block` enum hard-codes five text-ish variants; every new type
  widens the enum and breaks every match.
- **Two parallel parse paths already exist** (the `Block` tree and the
  page painter's line scanners). They will keep drifting.

A survey of comparable products (Notion, AppFlowy, AFFiNE, Anytype,
Logseq, Obsidian; full notes in `scratch/doc-architecture-survey.md`)
shows the field has converged on a **typed object model** as the
in-memory truth, with serialization a downstream concern. ProseMirror's
*flat inline + marks-as-metadata* shape — which `wisp-md::Span` already
mirrors — is the de facto baseline for the inline layer; AppFlowy's
*flat `HashMap<id, Obj>` + adjacency map* is the de facto baseline for
the block layer.

This ADR proposes adopting that convergence. It is deliberately scoped to
**the in-memory IR and the editing model**. It does **not** change
ADR-0002's storage decision (on-disk remains plain Markdown files); it
amends ADR-0002's implicit "the editor edits the same text that's on
disk" claim, and narrows `wisp-md`'s role (per ADR-0008) from "the
Markdown stack" to "a Markdown (de)serializer for the IR".

## Decision

wisp adopts a **typed object graph** as its in-memory document IR, in a
new crate **`wisp-doc`**. The body string stops being the truth; it
becomes one of the IR's serializations.

```
                        ┌─────────────┐
   .md file  ◄──────►   │  wisp-md    │  Markdown ↔ Doc (de)serialization
   (on-disk truth)      │  (bridge)   │  per ADR-0002 storage stays .md
                        └──────┬──────┘
                               │  Doc
                  ┌────────────┼────────────┐
                  ▼            ▼            ▼
            ┌──────────┐ ┌──────────┐ ┌──────────────┐
            │  edit    │ │  view    │ │ (future)     │
            │ (Editor) │ │ (page,   │ │ canvas, db   │
            │          │ │  …)      │ │   views      │
            └──────────┘ └──────────┘ └──────────────┘
                  all in `wisp-doc`
```

### Crate shape

```
wisp-doc   (crates/wisp-doc)   Doc + Obj + Span + Editor + views (no GPU, no I/O)
wisp-md    (crates/wisp-md)    parse_md(src) -> Doc;  serialize_md(doc) -> src
wisp-core  (crates/wisp-core)  NoteId + Note + store + …  (unchanged)
wisp-render                      drawing over flux       (unchanged)
wisp-app                        the binary              (consumes Doc via views)
```

Dependency direction stays strict and acyclic:
`wisp-app → wisp-doc, wisp-md, wisp-core, wisp-render`; `wisp-md → wisp-doc`
(one-way: the bridge depends on the IR, never the reverse).

### IR shape (sketch — full type listing in `scratch/0009-types.md`)

The IR is **flat by id, not a nested pointer tree** (after AppFlowy's
validated model): cheap to (de)serialize, cheap to address any object,
no recursive walk for edits.

```rust
pub struct Doc  { root: ObjId, objects: HashMap<ObjId, Obj> }

pub struct Obj  { id: ObjId, kind: ObjKind, parent: ObjId,
                  children: Vec<ObjId>, data: ObjData, edges: Vec<Edge> }

pub enum ObjKind { Page, Heading, Paragraph, Bullet, Code, Image,
                   /* future: Score, Audio, Formula, … */ }

pub enum ObjData { Page { .. }, Heading { level, spans },
                   Text { spans }, Code { lang, body }, Image { alt, src },
                   Unknown { kind, raw } /* round-trip safety */ }

pub struct Span  { text: String, marks: MarkSet }   // unchanged shape
```

Three properties are load-bearing:

1. **Open `ObjKind` set.** Adding `Score` / `Audio` later adds a variant;
   it does not change `Obj`'s shape. A renderer that doesn't know a kind
   falls back to `Unknown` and preserves the bytes.
2. **`edges: Vec<Edge>` on every object.** Unused today; this is the hook
   a future canvas or database view hangs relationships on, without the
   page view needing to know it exists.
3. **Stable `ObjId`.** Survives serialization, re-flow, and (eventually)
   sync. Unlocks block references and embeds that Markdown cannot express
   cleanly.

### Editing model

`Editor` stops holding a body string. It holds a `Doc` + a selection in
**object-space** (`(obj_id, char_offset)`), and edits produce `Op`s
(after ProseMirror's transform model), not string mutations. The Doc is
immutable; `Doc::apply(&Edit)` returns a new `Doc` with structural
sharing. Undo/redo replays inverted edits. Markdown text is regenerated
by `serialize_md` on save, not by reading a buffer the editor owns.

### What this ADR does NOT decide

- **Storage format on disk.** Stays plain `.md` files per ADR-0002. The
  IR is in-memory; `.md` is its default serialization. If a future note
  holds objects Markdown can't express, a follow-up ADR will decide the
  sidecar or extension syntax — *not this one*.
- **Canvas / database views.** The IR is shaped to permit them (open
  kind set, edges, flat addressable objects) but no view code ships here.
- **Real-time collaboration.** No CRDT, no Yjs, no sync. The IR is
  designed so a CRDT layer *could* be added under it later without a
  rewrite, but that is explicitly out of scope.

## Alternatives

- **Status quo (body string as truth).** Rejected: the editing pain and
  the dual-parser drift are structural, and the door to non-text content
  is closed as long as a text format is the truth. The market survey
  found no product that supports heterogeneous content while keeping a
  text format as its in-memory truth.
- **Pure DB truth, Markdown as import/export only** (the report's "方案
  B"). Rejected *for now*: abandons ADR-0002's portability/greppability
  promise, which the README still sells as a feature. This is a real
  option if wisp later pivots to a Notion-style structured workspace; it
  does not need to be taken today to relieve the editing pain. The IR
  this ADR adopts is forward-compatible with that migration — only the
  storage backend changes.
- **Adopt an existing Rust IR crate** (yrs/Yjs document, Automerge).
  Rejected: those are CRDT runtimes, not document models; pulling one in
  binds the IR to its sync semantics and pays runtime cost for
  collaboration wisp does not have. ProseMirror's modeling lessons are
  adopted; its (JS) implementation is not.
- **Keep `wisp-md::Block`, extend it with new variants for non-text
  content.** Rejected: the `Block` enum has no id, no edges, no parent
  pointer, no open extensibility hook. Extending it in place would
  produce every problem of this ADR's decision with none of the
  forward-compatibility.

## Consequences

- **One new crate** (`wisp-doc`) and one **narrowed** crate (`wisp-md`
  becomes a Markdown ↔ Doc bridge). ADR-0008's split rationale still
  holds; `wisp-md`'s scope simply shrinks from "the Markdown stack" to
  "Markdown serialization for the IR".
- **ADR-0002 is amended, not superseded.** Its storage decision (one
  `<id>.md` file per note, plain Markdown on disk) is reaffirmed. Its
  implicit "editor edits the same text" assumption is what changes. On
  acceptance, ADR-0002's status line gains "(amended by 0009)".
- **The `page/mod.rs` dual-parse disappears.** Once the page view
  consumes `Doc`, the `scan_*` / `classify` machinery in
  `wisp-app/src/page` is deleted in favour of the IR's `page_view`.
- **Existing `.md` notes keep working unchanged.** Round-trip
  (`parse_md` → `serialize_md`) must be lossless for today's rendered
  subset; that property is the acceptance gate for the bridge.
- **`wisp-md::edit::Editor` is replaced, not refactored.** ~1500 lines
  of careful caret/undo/word-movement logic is rewritten on top of the
  IR. The tests (which are extensive and document the behaviour) are
  ported as the spec; the implementation is new.
- **Incremental milestones** (each independently shippable, none break
  existing notes):
  1. Land `wisp-doc` with types only; `wisp-md::parse_md` returns a
     `Doc`; `Block`/`Span` become projection views over it. Export and
     search switch to `Doc`.
  2. Replace `page/mod.rs`'s line scanners with `page_view(&Doc)`;
     delete the duplicate parse path.
  3. Rewrite `Editor` on top of `Doc` + `Op`; remove body-string-as-truth.
  4. Add stable `ObjId` persistence (Markdown `^id` extension, lazy-
     assigned on first parse, written back on save).
  5. (Only if/when needed) first non-text `ObjKind` — e.g. `Score`.
- **Forward compatibility is the point.** Every milestone after 1 is
  optional and independently valuable. Even if wisp never ships a canvas
  view or a `Score` kind, the IR eliminates the editing-model debt and
  the dual-parser drift — the decision pays for itself before any
  "future" feature lands.

## See Also

- [ADR-0002: Notes are plain Markdown in an auto-managed store](0002-plain-markdown-managed-store.md)
  — storage decision reaffirmed; editing-model assumption amended.
- [ADR-0008: Extract the Markdown stack into a `wisp-md` crate](0008-extract-markdown-stack.md)
  — `wisp-md`'s scope narrows here to Markdown (de)serialization.
- [ADR-0003: The caret's line reveals raw Markdown](0003-active-line-reveals-markup.md)
  — the source-reveal UX carries over; it becomes a view-layer concern
  over the IR rather than a parser-driven one.
- `scratch/doc-architecture-survey.md` — the market survey underpinning
  this decision (Notion / AppFlowy / AFFiNE / Anytype / Logseq /
  Obsidian / ProseMirror / Yjs / Automerge).
- `scratch/0009-types.md` — full Rust type signatures for `Doc`, `Obj`,
  views, editor ops, and the Markdown bridge.

# ADR-0009 companion: full Rust type signatures

> This is the concrete type listing referenced by ADR-0009. It is scratch
> material — the authoritative decision is the ADR; this file exists so
> the types can be reviewed before any code lands. Names and shapes are
> proposals, not commitments.

## Core IR

```rust
// crates/wisp-doc/src/lib.rs

use smallvec::SmallVec;
use std::collections::HashMap;

/// A document: the root object's id plus a flat map of every object by id.
///
/// Flat (not a nested pointer tree) after AppFlowy's validated model:
/// cheap to (de)serialize, cheap to address any object by id, edits do
/// not need recursive walks. The tree shape a page view wants is recovered
/// by walking `parent` / `children` from `root`.
#[derive(Debug, Clone)]
pub struct Doc {
    pub root: ObjId,
    pub objects: HashMap<ObjId, Obj>,
}

impl Doc {
    pub fn new() -> Self { /* one Page object, root = its id */ }
    pub fn get(&self, id: ObjId) -> &Obj { ... }
    pub fn get_mut(&mut self, id: ObjId) -> &mut Obj { ... }
    /// Children of `id` in order, borrowed.
    pub fn children(&self, id: ObjId) -> &[ObjId] { ... }
    /// Apply an edit; returns a new Doc (structural sharing).
    pub fn apply(&self, edit: &Edit) -> Doc { ... }
}

/// Stable, globally-unique object identity.
///
/// Survives serialization, re-flow, and (eventually) sync. Today a
/// 16-byte random id; text rendering is 26-char base32 (ulid-style, no
/// dashes) so it slots into Markdown `^id` extensions compactly.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ObjId([u8; 16]);

impl ObjId {
    pub fn new() -> Self { /* random */ }
    pub fn to_base32(&self) -> String { ... }
    pub fn from_base32(s: &str) -> Option<Self> { ... }
}

/// One typed object in the graph. The open set is `kind`; the structure
/// (`parent`, `children`, `edges`) is uniform across all kinds.
#[derive(Debug, Clone)]
pub struct Obj {
    pub id: ObjId,
    pub kind: ObjKind,
    /// Parent object. The root's parent is itself.
    pub parent: ObjId,
    /// Ordered children — the page view's tree shape.
    pub children: Vec<ObjId>,
    /// Type-specific payload.
    pub data: ObjData,
    /// Arbitrary typed relationships. Empty today; the hook a future
    /// canvas / database view reads.
    pub edges: Vec<Edge>,
}

/// The open set of object types. Adding `Score` / `Audio` later adds a
/// variant; `Obj`'s shape does not change. A renderer that doesn't know
/// a kind falls back to `ObjData::Unknown` and preserves the bytes.
#[derive(Eq, PartialEq, Debug, Clone, Copy)]
pub enum ObjKind {
    Page,
    Heading,
    Paragraph,
    Bullet,
    Code,
    Image,
    // Future, not in scope for ADR-0009:
    // Score, Audio, Formula, Embed, Table, ...
}

/// Type-specific payload. An enum (not trait objects) so the whole Doc
/// is `Serialize` / `Deserialize` and traversable without downcasts.
#[derive(Eq, PartialEq, Debug, Clone)]
pub enum ObjData {
    Page { title: Option<String> },
    Heading { level: u8, spans: Vec<Span> },
    Text { spans: Vec<Span> },              // Paragraph, Bullet, …
    Code { lang: Option<String>, body: String },
    Image { alt: String, src: String },
    /// Unrecognised kind from a newer writer. Round-trips losslessly so
    /// older clients don't drop data they can't render yet.
    Unknown { kind: String, raw: serde_json::Value },
}

// ---- Inline layer (unchanged shape from wisp-md::Span) -------------------

/// A run of inline text with its active marks. Mirrors the existing
/// `wisp_md::Span` flat-inline model (itself the ProseMirror shape).
/// Adjacent runs with equal `MarkSet` are merged on insert.
#[derive(Eq, PartialEq, Debug, Clone)]
pub struct Span {
    pub text: String,
    pub marks: MarkSet,
}

/// A set of marks active on a span. `SmallVec<[Mark; 2]>` because the
/// vast majority of spans carry zero or one mark.
#[derive(Eq, PartialEq, Debug, Clone, Default)]
pub struct MarkSet(pub SmallVec<[Mark; 2]>);

#[derive(Eq, PartialEq, Debug, Clone)]
pub enum Mark {
    Bold,
    Italic,
    Code,
    Link { target: String },
    Wikilink { target: String },
    // Future: Highlight, Strikethrough, FootnoteRef, …
}

// ---- Edges (graph hook, unused in milestone 1) --------------------------

#[derive(Eq, PartialEq, Debug, Clone)]
pub struct Edge {
    pub kind: EdgeKind,
    pub target: ObjId,
}

#[derive(Eq, PartialEq, Debug, Clone, Copy)]
pub enum EdgeKind {
    Embeds,    // target is rendered inline inside this object
    RefersTo,  // target is a logical reference (wikilink / link)
    // Future: Annotates, Replaces, …
}
```

## Views

```rust
// crates/wisp-doc/src/view.rs

/// A view projects a `Doc` into a shape a renderer wants. The page view
/// is the only one today; canvas and database views plug in here later
/// without `Doc` knowing they exist.

/// The Typora-style linear page. Replaces `wisp-app::page::paint_note`'s
/// line-by-line re-parse with a single walk of the IR.
pub fn page_view(doc: &Doc) -> PageView { ... }

#[derive(Debug, Clone)]
pub struct PageView {
    pub blocks: Vec<PageBlock>,
}

/// A laid-out block in linear flow. The renderer draws these top-to-bottom.
/// Each block carries its source `ObjId` so hit-testing and selection map
/// back to the IR (not to byte offsets in a string).
#[derive(Debug, Clone)]
pub enum PageBlock {
    Heading   { id: ObjId, level: u8, spans: Vec<Span> },
    Paragraph { id: ObjId, spans: Vec<Span> },
    Bullet    { id: ObjId, depth: u8, spans: Vec<Span> },
    Code      { id: ObjId, lang: Option<String>, body: String },
    Image     { id: ObjId, alt: String, src: String },
    /// An object whose kind this build doesn't render. Drawn as a
    /// placeholder box with the kind name; bytes preserved in the IR.
    Unknown   { id: ObjId, kind: String },
}
```

## Editor + ops

```rust
// crates/wisp-doc/src/edit.rs

/// A position in the document, in object-space (not byte-space).
#[derive(Eq, PartialEq, Debug, Clone, Copy)]
pub struct ObjPos {
    pub obj: ObjId,
    /// Char offset within the object's inline text (0 for non-text objects).
    pub offset: usize,
}

/// One atomic edit. `Doc::apply` consumes a `Vec<Op>`; each `Op` is
/// invertible (after ProseMirror's transform model) so undo is exact.
#[derive(Debug, Clone)]
pub enum Op {
    InsertText { at: ObjPos, text: String },
    DeleteText { range: ObjRange },
    ToggleMark { range: ObjRange, mark: Mark },
    InsertChild { parent: ObjId, at: usize, obj: Obj },
    RemoveChild { parent: ObjId, at: usize },
    ReplaceChild { parent: ObjId, at: usize, obj: Obj },
    SetAttr { obj: ObjId, attr: Attr, value: Value },
}

#[derive(Debug, Clone)]
pub struct ObjRange { pub from: ObjPos, pub to: ObjPos }

pub struct Edit { pub ops: Vec<Op> }

impl Edit {
    pub fn invert(&self, doc: &Doc) -> Edit { ... }
}

/// The editor state: a Doc plus a selection and history. Selection is
/// in object-space, so it survives paragraph re-flow (caret stays on the
/// object, not on a byte that may not exist anymore).
pub struct Editor {
    doc: Doc,
    caret: ObjPos,
    anchor: Option<ObjPos>,
    past: Vec<Edit>,
    future: Vec<Edit>,
}

impl Editor {
    pub fn new(doc: Doc) -> Self { ... }
    pub fn doc(&self) -> &Doc { ... }
    pub fn caret(&self) -> ObjPos { ... }
    pub fn selection(&self) -> Option<ObjRange> { ... }

    pub fn apply(&mut self, edit: Edit) { ... }   // pushes history
    pub fn undo(&mut self) -> bool { ... }
    pub fn redo(&mut self) -> bool { ... }

    // Convenience ops (build an Edit and call apply):
    pub fn insert_text(&mut self, s: &str) { ... }
    pub fn backspace(&mut self) { ... }
    pub fn toggle_mark(&mut self, mark: Mark) { ... }
    pub fn split_paragraph(&mut self) { ... }
    // … mirrors the surface API of the current wisp-md::Editor
}
```

## Markdown bridge

```rust
// crates/wisp-md/src/lib.rs  (after ADR-0009; replaces doc.rs/export.rs split)

use wisp_doc::{Doc, ObjKind};

/// Parse Markdown into a `Doc`. Today's rendered subset (headings,
/// paragraphs, bullets, code, images, inline bold/code/wikilink) is
/// lossless. Unknown Markdown constructs become `ObjData::Unknown`.
pub fn parse_md(src: &str) -> Doc { ... }

/// Serialize a `Doc` back to Markdown. Round-trip
/// (`serialize_md(parse_md(s)) == s` for the rendered subset) is the
/// acceptance gate for the bridge.
pub fn serialize_md(doc: &Doc) -> String { ... }

/// HTML export. Today's `to_html(body)` becomes `to_html(&Doc)`.
pub fn to_html(doc: &Doc) -> String { ... }
```

## Migration mechanics (per ADR-0009 milestones 1–4)

| Step | What changes | What stays |
|------|--------------|------------|
| M1   | `wisp-doc` crate lands; `Block`/`Span` become projections over `Doc` | `wisp-md::Editor`, `page/mod.rs`, on-disk `.md` |
| M2   | `page/mod.rs` consumes `page_view(&Doc)`; line scanners deleted | Editor still on body string; `.md` |
| M3   | `Editor` rewritten on `Doc` + `Op`; body string no longer the truth | `.md` still on disk; serialize-on-save |
| M4   | `ObjId` persisted via `^id` in Markdown; lazy-assigned, written back | Everything else |

Each step is shippable on its own and breaks no existing notes. M3 is
the "point of no return" for the editing model; M1–M2 are reversible.

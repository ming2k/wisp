//! wisp-doc — wisp's document IR: a typed object graph.
//!
//! The in-memory truth of a note is not a Markdown string (that is the
//! on-disk serialization, managed by `wisp-md`). It is a [`Doc`]: a flat
//! map of [`Obj`]s addressed by stable [`ObjId`], with one root whose
//! children form the page's linear flow.
//!
//! ## Shape
//!
//! Flat, not a nested pointer tree (after AppFlowy's validated model):
//! cheap to (de)serialize, cheap to address any object by id, edits do
//! not need recursive walks. The tree shape a page view wants is
//! recovered by walking `parent` / `children` from [`Doc::root`].
//!
//! ```text
//!   Doc
//!   ├─ root: ObjId ─────────────┐
//!   └─ objects: HashMap<ObjId, Obj>
//!                                  ▼
//!                  ┌──────────────────────────────────────────┐
//!                  │ Obj { id, kind, parent, children, data,  │
//!                  │       edges }                            │
//!                  └──────────────────────────────────────────┘
//! ```
//!
//! ## Three load-bearing properties
//!
//! 1. **Open `ObjKind` set.** Adding `Score` / `Audio` later adds a
//!    variant; `Obj`'s shape does not change.
//! 2. **`edges` on every object.** Unused today; the hook a future canvas
//!    or database view hangs relationships on, without the page view
//!    needing to know it exists.
//! 3. **Stable `ObjId`.** Survives re-flow, re-parse, and (eventually)
//!    sync. Unlocks block references Markdown cannot express cleanly.
//!
//! ## Milestone 1 scope
//!
//! This crate ships types, constructors, and read accessors only. There
//! is no editing model (that lands in milestone 3 as `Editor` + `Op`) and
//! no view projection (milestone 2). See ADR-0009 and
//! `scratch/0009-types.md` for the full design.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

pub mod edit;
pub mod view;

// ---- ObjId ---------------------------------------------------------------

/// Stable, process-unique identity for an [`Obj`].
///
/// Today this is a process-local atomic counter — unique within a single
/// run, not stable across runs or processes. That is sufficient for
/// milestone 1 (ids are regenerated on each parse; nothing persists them
/// yet). Milestone 4 will replace the generator with a ULID-style
/// time-ordered id that round-trips through Markdown `^id` extensions and
/// survives serialization.
///
/// `Copy` so it can be passed by value through the editing and view code
/// without lifetime bookkeeping.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ObjId(u64);

impl ObjId {
    /// Mint a fresh, process-unique id.
    pub fn new() -> Self {
        // `Relaxed` is fine: we only need uniqueness, not cross-thread
        // ordering of *which* id a thread gets.
        Self(NEXT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for ObjId {
    fn default() -> Self {
        Self::new()
    }
}

/// Counter backing [`ObjId::new`]. Starts at 1 so id 0 is never handed
/// out — `0` is the idiomatic "no object" sentinel in FFI and serialised
/// forms, and reserving it now costs nothing.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

// ---- Inline layer (flat text + marks-as-metadata) -----------------------

/// A run of inline text with its active marks.
///
/// Mirrors the ProseMirror shape: the inline layer is flat, and styling
/// (`**bold**`, `` `code` ``, `[[wikilink]]`) is attached as [`MarkSet`]
/// metadata on the run — not nested as separate tree nodes. Adjacent runs
/// with equal mark sets are merged on insert (by the editor, milestone 3).
#[derive(Eq, PartialEq, Debug, Clone)]
pub struct Span {
    pub text: String,
    pub marks: MarkSet,
}

impl Span {
    /// Plain-text span with no marks.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            marks: MarkSet::default(),
        }
    }
}

/// An ordered set of marks active on a [`Span`]. Order is the order marks
/// were added; deduplication is the editor's responsibility on insert
/// (milestone 3). For M1 this is a thin wrapper around `Vec<Mark>` so the
/// set can grow into something tighter (e.g. a small-bitset) without
/// touching call sites.
#[derive(Eq, PartialEq, Debug, Clone, Default)]
pub struct MarkSet(pub Vec<Mark>);

impl MarkSet {
    /// Empty mark set.
    pub fn empty() -> Self {
        Self(Vec::new())
    }

    /// Add a mark. Does not check for duplicates; the editor layer is
    /// responsible for not pushing the same mark twice.
    pub fn push(&mut self, mark: Mark) {
        self.0.push(mark);
    }

    /// Whether the set contains a `Bold` mark. Convenience accessor for
    /// the common single-mark case; richer queries land with the editor.
    pub fn is_bold(&self) -> bool {
        self.0.iter().any(|m| matches!(m, Mark::Bold))
    }

    /// Whether the set contains a `Code` mark.
    pub fn is_code(&self) -> bool {
        self.0.iter().any(|m| matches!(m, Mark::Code))
    }
}

/// A mark applied to inline content. The open set: new marks
/// (`Highlight`, `Strikethrough`, …) add variants without changing
/// `Span`'s shape.
#[derive(Eq, PartialEq, Debug, Clone)]
pub enum Mark {
    Bold,
    Italic,
    Code,
    Strikethrough,
    /// Hyperlink to an absolute or relative URL.
    Link {
        target: String,
    },
    /// Wikilink (`[[target]]`) to another note by name or alias.
    Wikilink {
        target: String,
    },
}

// ---- Edge (graph hook, unused in M1) -------------------------------------

/// A typed relationship between two objects. The `edges` field on every
/// [`Obj`] is empty in milestone 1; this type exists so a future canvas
/// or database view can record relationships (`Embeds`, `RefersTo`, …)
/// without changing `Obj`'s shape.
#[derive(Eq, PartialEq, Debug, Clone)]
pub struct Edge {
    pub kind: EdgeKind,
    pub target: ObjId,
}

#[derive(Eq, PartialEq, Debug, Clone, Copy)]
pub enum EdgeKind {
    /// `target` is rendered inline inside this object (a transclusion).
    Embeds,
    /// `target` is a logical reference (a wikilink or link target).
    RefersTo,
}

// ---- Table (alignment) ---------------------------------------------------

/// Horizontal alignment of a table column, inferred from the delimiter row
/// (`:---` left, `:---:` center, `---:` right, `---` default).
#[derive(Eq, PartialEq, Debug, Clone, Copy)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

// ---- Object layer --------------------------------------------------------

/// The open set of object types. Adding a new content kind (e.g. `Score`,
/// `Audio`) adds a variant here; [`Obj`]'s structural fields stay the
/// same. A renderer that doesn't know a kind falls back to a placeholder
/// rather than dropping the object.
#[derive(Eq, PartialEq, Debug, Clone, Copy)]
pub enum ObjKind {
    /// The document root. Exactly one per [`Doc`]. Its children form the
    /// page's linear flow.
    Page,
    Heading,
    Paragraph,
    Bullet,
    Code,
    Image,
    /// A blockquote line (`> text`). Text-bearing, like Paragraph, but
    /// rendered with a quote bar; modelled as one object per `>` source
    /// line to match the current per-line renderer.
    Blockquote,
    /// A GFM task-list item (`- [ ] text` / `- [x] text`). Text-bearing,
    /// like Bullet, plus a `checked` flag.
    TaskItem,
    /// A GFM pipe table (`| a | b |` / `|---|---|` / `| c | d |`). Not
    /// text-bearing at the block level — inline editing lives in cells, a
    /// richer model than the flat-text objects.
    Table,
    /// A thematic break (`---` / `***` / `___`). Contentless — a horizontal
    /// rule, no spans.
    ThematicBreak,
    // Future (out of scope for ADR-0009 M1): Score, Audio, Formula, …
}

impl ObjKind {
    /// Whether objects of this kind carry editable text (`Heading`,
    /// `Paragraph`, `Bullet`, `Blockquote`, `TaskItem`, `Code`). Editing
    /// positions ([`edit::ObjPos`]) live inside these objects; non-text
    /// kinds have no character offset.
    pub fn is_text_bearing(self) -> bool {
        matches!(
            self,
            ObjKind::Heading
                | ObjKind::Paragraph
                | ObjKind::Bullet
                | ObjKind::Code
                | ObjKind::Blockquote
                | ObjKind::TaskItem
        )
    }
}

/// Type-specific payload of an [`Obj`]. Variants align 1:1 with
/// [`ObjKind`] for the kinds shipped today; `Obj::kind` and `Obj::data`
/// must agree. An `Unknown` variant (preserving raw bytes for objects
/// written by a newer client) lands alongside the first non-text kind.
#[derive(Eq, PartialEq, Debug, Clone)]
pub enum ObjData {
    Page {
        title: Option<String>,
    },
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        spans: Vec<Span>,
    },
    Bullet {
        spans: Vec<Span>,
    },
    Code {
        lang: Option<String>,
        body: String,
    },
    Image {
        alt: String,
        src: String,
    },
    /// A blockquote line. `spans` is the content after the `>` marker.
    Blockquote {
        spans: Vec<Span>,
    },
    /// A GFM task-list item. `spans` is the item text; `checked` is the
    /// checkbox state (`[x]` vs `[ ]`).
    TaskItem {
        spans: Vec<Span>,
        checked: bool,
    },
    /// A GFM pipe table. `aligns` is the per-column alignment (length =
    /// column count, from the delimiter row); `header` and each row in
    /// `rows` carry one [`Vec<Span>`] cell per column.
    Table {
        aligns: Vec<Align>,
        header: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    /// A thematic break (`---`). No content.
    ThematicBreak,
}

impl ObjData {
    /// The [`ObjKind`] this payload corresponds to. `Obj::kind` is
    /// authoritative at runtime; this accessor lets a caller recover the
    /// kind from a payload without holding the surrounding `Obj`.
    pub fn kind(&self) -> ObjKind {
        match self {
            ObjData::Page { .. } => ObjKind::Page,
            ObjData::Heading { .. } => ObjKind::Heading,
            ObjData::Paragraph { .. } => ObjKind::Paragraph,
            ObjData::Bullet { .. } => ObjKind::Bullet,
            ObjData::Code { .. } => ObjKind::Code,
            ObjData::Image { .. } => ObjKind::Image,
            ObjData::Blockquote { .. } => ObjKind::Blockquote,
            ObjData::TaskItem { .. } => ObjKind::TaskItem,
            ObjData::Table { .. } => ObjKind::Table,
            ObjData::ThematicBreak => ObjKind::ThematicBreak,
        }
    }
}

/// One typed object in the graph. The structural fields (`parent`,
/// `children`, `edges`) are uniform across all kinds; `data` carries the
/// kind-specific payload.
#[derive(Eq, PartialEq, Debug, Clone)]
pub struct Obj {
    pub id: ObjId,
    pub kind: ObjKind,
    /// Parent object. The root's parent is itself.
    pub parent: ObjId,
    /// Ordered children — the page view's tree shape.
    pub children: Vec<ObjId>,
    pub data: ObjData,
    /// Typed relationships to other objects. Empty in milestone 1.
    pub edges: Vec<Edge>,
    /// Byte range `[start, end)` in the source text this object was parsed
    /// from. `None` for objects created by the editor or constructed in
    /// isolation. Set by `wisp_md::parse_md` so the renderer can map
    /// between byte-offset caret positions and the IR's object-space
    /// positions during the M2 migration.
    pub source_range: Option<(usize, usize)>,
}

impl Obj {
    /// Construct a `Page` root object. Its parent is itself; `Doc::new`
    /// is the public way to mint a fresh root.
    pub fn page() -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Page,
            parent: ObjId::DUMMY, // patched to self.id by Doc::new
            children: Vec::new(),
            data: ObjData::Page { title: None },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// Heading at `level` (1–6) carrying `spans`.
    pub fn heading(level: u8, spans: Vec<Span>) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Heading,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Heading { level, spans },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// Paragraph carrying `spans`.
    pub fn paragraph(spans: Vec<Span>) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Paragraph,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Paragraph { spans },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// Bullet-list item carrying `spans`.
    pub fn bullet(spans: Vec<Span>) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Bullet,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Bullet { spans },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// Fenced code block. `lang` is the info string after the opening
    /// fence (e.g. `"rust"`); `body` is the verbatim content, lines
    /// joined by `\n`.
    pub fn code(lang: Option<String>, body: String) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Code,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Code { lang, body },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// Standalone image: `alt` text and a `src` URL/blob reference.
    pub fn image(alt: String, src: String) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Image,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Image { alt, src },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// A blockquote line carrying `spans` (the content after the `>`).
    pub fn blockquote(spans: Vec<Span>) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Blockquote,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Blockquote { spans },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// A thematic break (`---`). No content.
    pub fn thematic_break() -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::ThematicBreak,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::ThematicBreak,
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// A GFM task-list item carrying `spans` and a `checked` flag.
    pub fn task_item(spans: Vec<Span>, checked: bool) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::TaskItem,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::TaskItem { spans, checked },
            edges: Vec::new(),
            source_range: None,
        }
    }

    /// A GFM pipe table. `aligns` gives per-column alignment; `header` and
    /// each row in `rows` carry one cell per column.
    pub fn table(aligns: Vec<Align>, header: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>>) -> Self {
        Self {
            id: ObjId::new(),
            kind: ObjKind::Table,
            parent: ObjId::DUMMY,
            children: Vec::new(),
            data: ObjData::Table {
                aligns,
                header,
                rows,
            },
            edges: Vec::new(),
            source_range: None,
        }
    }
}

impl ObjId {
    /// Placeholder id used during construction before an `Obj`'s own id
    /// (or its parent linkage) is known. Public only within the crate;
    /// [`Doc::push_child`] overwrites `parent` to the real value.
    const DUMMY: ObjId = ObjId(0);
}

// ---- Text access (used by the editor and by future views) ---------------

impl Obj {
    /// The concatenated text of this object's editable content. Empty for
    /// non-text objects (`Page`, `Image`, tables, rules).
    pub fn text(&self) -> String {
        let spans = match &self.data {
            ObjData::Heading { spans, .. }
            | ObjData::Paragraph { spans }
            | ObjData::Bullet { spans }
            | ObjData::Blockquote { spans }
            | ObjData::TaskItem { spans, .. } => spans,
            ObjData::Code { body, .. } => return body.clone(),
            _ => return String::new(),
        };
        let mut s = String::new();
        for span in spans {
            s.push_str(&span.text);
        }
        s
    }

    /// Character count of this object's span text. Zero for non-text
    /// objects.
    pub fn text_len(&self) -> usize {
        self.text().chars().count()
    }

    /// Insert `text` at character `offset` within this object's span text.
    /// No-op for non-text objects. The inserted text inherits no styling
    /// in M3 (spans are plain); when marks become first-class, this will
    /// adopt the surrounding span's marks.
    pub(crate) fn insert_text(&mut self, offset: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        let spans = match &mut self.data {
            ObjData::Heading { spans, .. }
            | ObjData::Paragraph { spans }
            | ObjData::Bullet { spans }
            | ObjData::Blockquote { spans }
            | ObjData::TaskItem { spans, .. } => spans,
            ObjData::Code { body, .. } => {
                let byte = char_index_to_byte(body, offset);
                body.insert_str(byte, text);
                return;
            }
            _ => return,
        };
        insert_into_spans(spans, offset, text);
    }

    /// Delete characters `[from, to)` from this object's span text.
    /// Preserves marks on the surviving spans (the deletion only removes
    /// spans fully inside the range; neighbours keep their marks).
    pub(crate) fn delete_text(&mut self, from: usize, to: usize) {
        if from >= to {
            return;
        }
        let spans = match &mut self.data {
            ObjData::Heading { spans, .. }
            | ObjData::Paragraph { spans }
            | ObjData::Bullet { spans }
            | ObjData::Blockquote { spans }
            | ObjData::TaskItem { spans, .. } => spans,
            ObjData::Code { body, .. } => {
                let lo = char_index_to_byte(body, from);
                let hi = char_index_to_byte(body, to);
                if lo < hi && hi <= body.len() {
                    body.replace_range(lo..hi, "");
                }
                return;
            }
            _ => return,
        };
        delete_from_spans(spans, from, to);
    }

    /// Replace the spans covering character range `[from, to)` with
    /// `replacement`. The split points at `from` and `to` are aligned to
    /// span boundaries first, so the replacement lands exactly on the
    /// range; surrounding spans and their marks are untouched. After the
    /// splice, adjacent equal-mark spans are re-merged. Used by
    /// [`edit::Op::ReplaceSpans`] (mark toggling, paste, any edit that
    /// changes marks on a range without changing its text length).
    pub(crate) fn replace_spans_in_range(
        &mut self,
        from: usize,
        to: usize,
        replacement: Vec<Span>,
    ) {
        let spans = match &mut self.data {
            ObjData::Heading { spans, .. }
            | ObjData::Paragraph { spans }
            | ObjData::Bullet { spans }
            | ObjData::Blockquote { spans }
            | ObjData::TaskItem { spans, .. } => spans,
            _ => return,
        };
        split_spans_at(spans, from);
        split_spans_at(spans, to);
        let mut rebuilt = Vec::with_capacity(spans.len() + replacement.len());
        let mut pos = 0;
        let mut inserted = false;
        for span in spans.drain(..) {
            let len = span.text.chars().count();
            if pos >= from && pos + len <= to {
                if !inserted {
                    rebuilt.extend(replacement.iter().cloned());
                    inserted = true;
                }
            } else {
                rebuilt.push(span);
            }
            pos += len;
        }
        if !inserted {
            rebuilt.extend(replacement);
        }
        merge_adjacent_equal(&mut rebuilt);
        *spans = rebuilt;
    }
}

/// Insert `text` at character `offset` into a span vector, finding the
/// span that contains the offset and splicing into its text. If the
/// vector is empty, a fresh plain span is pushed.
fn insert_into_spans(spans: &mut Vec<Span>, offset: usize, text: &str) {
    if spans.is_empty() {
        spans.push(Span::plain(text));
        return;
    }
    let mut pos = 0usize;
    for span in spans.iter_mut() {
        let span_len = span.text.chars().count();
        if pos + span_len >= offset {
            let within = offset - pos;
            let byte = char_index_to_byte(&span.text, within);
            span.text.insert_str(byte, text);
            return;
        }
        pos += span_len;
    }
    // Offset at end: append to the last span.
    spans
        .last_mut()
        .expect("checked non-empty above")
        .text
        .push_str(text);
}

/// Delete characters `[from, to)` from a span vector, preserving marks on
/// the surviving spans. Splits at the deletion boundaries so only the
/// spans fully inside `[from, to)` are dropped; neighbours keep their
/// marks. Adjacent equal-mark spans left by the split are re-merged.
fn delete_from_spans(spans: &mut Vec<Span>, from: usize, to: usize) {
    if from >= to {
        return;
    }
    split_spans_at(spans, from);
    split_spans_at(spans, to);
    let mut kept = Vec::with_capacity(spans.len());
    let mut pos = 0;
    for span in spans.drain(..) {
        let len = span.text.chars().count();
        if pos >= from && pos + len <= to {
            // Fully inside deletion range — drop.
        } else {
            kept.push(span);
        }
        pos += len;
    }
    merge_adjacent_equal(&mut kept);
    *spans = kept;
}

/// Split the span containing character `offset` into two, so `offset`
/// falls on a span boundary afterwards. No-op if `offset` is already at a
/// boundary (including 0 and past-the-end). Both halves inherit the
/// original span's marks. Used by delete, mark-toggle, and span-replace
/// to align an edit range to span edges.
pub(crate) fn split_spans_at(spans: &mut Vec<Span>, offset: usize) {
    if offset == 0 {
        return;
    }
    let mut pos = 0usize;
    for i in 0..spans.len() {
        let len = spans[i].text.chars().count();
        if pos + len == offset {
            return; // already on a boundary
        }
        if pos + len > offset {
            let within = offset - pos;
            let byte = char_index_to_byte(&spans[i].text, within);
            let right = Span {
                text: spans[i].text[byte..].to_string(),
                marks: spans[i].marks.clone(),
            };
            spans[i].text.truncate(byte);
            spans.insert(i + 1, right);
            return;
        }
        pos += len;
    }
    // offset past the end: nothing to split.
}

/// Merge consecutive spans whose marks are equal. Keeps the span vector
/// minimal — important so the "at most one mark per span" invariant from
/// the parser survives editing, and so round-tripped Markdown doesn't
/// fragment into pointless extra markers.
pub(crate) fn merge_adjacent_equal(spans: &mut Vec<Span>) {
    let mut i = 0;
    while i + 1 < spans.len() {
        if spans[i].marks == spans[i + 1].marks {
            let next_text = spans[i + 1].text.clone();
            spans[i].text.push_str(&next_text);
            spans.remove(i + 1);
        } else {
            i += 1;
        }
    }
}

/// Byte offset of the `char_idx`-th character of `s`, or `s.len()` if
/// `char_idx` is past the end. Used by the editor and by span insert/delete
/// to map between char offsets (what [`edit::ObjPos`] carries) and byte
/// offsets (what `String::insert_str` / `replace_range` need).
pub(crate) fn char_index_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or_else(|| s.len())
}

// ---- Doc -----------------------------------------------------------------

/// A document: the root object's id plus a flat map of every [`Obj`] by id.
///
/// Construct with [`Doc::new`], build with [`Doc::push_child`], read with
/// [`Doc::get`] / [`Doc::children`]. There is no in-place edit API in
/// milestone 1 — that arrives in milestone 3 (`Editor` + `Op`).
#[derive(Debug, Clone)]
pub struct Doc {
    pub root: ObjId,
    pub objects: HashMap<ObjId, Obj>,
}

impl Default for Doc {
    fn default() -> Self {
        Self::new()
    }
}

impl Doc {
    /// An empty document: one `Page` root with no children.
    pub fn new() -> Self {
        let mut root_obj = Obj::page();
        let root_id = root_obj.id;
        root_obj.parent = root_id; // root is its own parent
        let mut objects = HashMap::new();
        objects.insert(root_id, root_obj);
        Self {
            root: root_id,
            objects,
        }
    }

    /// The root object's id.
    pub fn root(&self) -> ObjId {
        self.root
    }

    /// Borrow the object at `id`. Panics if `id` is not in the doc — the
    /// invariant is that every `ObjId` in flight refers to an object in
    /// the owning `Doc`, enforced by [`Doc::push_child`] being the only
    /// way to add objects.
    pub fn get(&self, id: ObjId) -> &Obj {
        self.objects.get(&id).expect("ObjId not in Doc")
    }

    /// Mutably borrow the object at `id`. Same invariant as [`Doc::get`].
    pub fn get_mut(&mut self, id: ObjId) -> &mut Obj {
        self.objects.get_mut(&id).expect("ObjId not in Doc")
    }

    /// The ordered children of `id`.
    pub fn children(&self, id: ObjId) -> &[ObjId] {
        &self.get(id).children
    }

    /// Append `obj` as the last child of `parent`, patching `obj.parent`
    /// to `parent`, and insert it into the map. Returns the stored id.
    pub fn push_child(&mut self, parent: ObjId, mut obj: Obj) -> ObjId {
        let id = obj.id;
        obj.parent = parent;
        self.get_mut(parent).children.push(id);
        self.objects.insert(id, obj);
        id
    }
}

// ---- Tests ---------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_doc_has_a_page_root_that_is_its_own_parent() {
        let doc = Doc::new();
        let root = doc.get(doc.root());
        assert_eq!(root.kind, ObjKind::Page);
        assert_eq!(root.parent, doc.root()); // self-parent
        assert!(root.children.is_empty());
    }

    #[test]
    fn ids_are_process_unique() {
        let a = ObjId::new();
        let b = ObjId::new();
        assert_ne!(a, b, "two mints must not collide");
    }

    #[test]
    fn push_child_links_parent_and_child() {
        let mut doc = Doc::new();
        let para = Obj::paragraph(vec![Span::plain("hi")]);
        let id = doc.push_child(doc.root(), para);
        assert_eq!(doc.children(doc.root()), &[id]);
        assert_eq!(doc.get(id).parent, doc.root());
        assert_eq!(doc.get(id).kind, ObjKind::Paragraph);
    }

    #[test]
    fn children_preserve_insertion_order() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::heading(1, vec![Span::plain("A")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("B")]));
        let c = doc.push_child(doc.root(), Obj::bullet(vec![Span::plain("C")]));
        assert_eq!(doc.children(doc.root()), &[a, b, c]);
    }

    #[test]
    fn obj_constructors_set_kind_and_data_consistently() {
        assert_eq!(Obj::page().data.kind(), ObjKind::Page);
        assert_eq!(Obj::heading(2, vec![]).data.kind(), ObjKind::Heading);
        assert_eq!(Obj::paragraph(vec![]).data.kind(), ObjKind::Paragraph);
        assert_eq!(Obj::bullet(vec![]).data.kind(), ObjKind::Bullet);
        assert_eq!(Obj::code(None, String::new()).data.kind(), ObjKind::Code);
        assert_eq!(
            Obj::image(String::new(), "x.png".into()).data.kind(),
            ObjKind::Image
        );
    }

    #[test]
    fn markset_accessors_reflect_pushed_marks() {
        let mut ms = MarkSet::empty();
        assert!(!ms.is_bold());
        ms.push(Mark::Bold);
        assert!(ms.is_bold());
        assert!(!ms.is_code());
        ms.push(Mark::Code);
        assert!(ms.is_code());
    }

    #[test]
    fn span_plain_has_no_marks() {
        let s = Span::plain("hello");
        assert_eq!(s.text, "hello");
        assert_eq!(s.marks, MarkSet::empty());
    }

    #[test]
    fn a_built_doc_walks_as_a_tree_from_root() {
        // Build:  Page > [Heading, Paragraph, Code, Image]
        let mut doc = Doc::new();
        doc.push_child(doc.root(), Obj::heading(1, vec![Span::plain("Title")]));
        doc.push_child(
            doc.root(),
            Obj::paragraph(vec![
                Span::plain("a "),
                Span {
                    text: "bold".into(),
                    marks: {
                        let mut m = MarkSet::empty();
                        m.push(Mark::Bold);
                        m
                    },
                },
                Span::plain(" word"),
            ]),
        );
        doc.push_child(
            doc.root(),
            Obj::code(Some("rust".into()), "let x = 5;".into()),
        );
        doc.push_child(doc.root(), Obj::image("alt".into(), "pic.png".into()));

        let kids = doc.children(doc.root());
        assert_eq!(kids.len(), 4);
        let kinds: Vec<ObjKind> = kids.iter().map(|&id| doc.get(id).kind).collect();
        assert_eq!(
            kinds,
            vec![
                ObjKind::Heading,
                ObjKind::Paragraph,
                ObjKind::Code,
                ObjKind::Image
            ]
        );
    }
}

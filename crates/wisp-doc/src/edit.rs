//! The editing model over a [`Doc`] (ADR-0009 milestone 3).
//!
//! Edits produce [`Op`]s, not string mutations. An [`Edit`] is a batch of
//! ops applied atomically; each op is invertible (see [`Op::invert`]), so
//! undo is exact and history is bounded by op count, not document size.
//! The [`Editor`] holds the current `Doc` plus a selection in
//! *object-space* ([`ObjPos`] — an `(object_id, char_offset)` pair),
//! replacing the byte-offset-into-a-source-string model the legacy
//! `wisp_md::Editor` used.
//!
//! ## Scope (M3-minimal)
//!
//! Text ops ([`Op::InsertText`], [`Op::DeleteText`]) and structural ops
//! ([`Op::InsertChild`], [`Op::RemoveChild`], [`Op::ReplaceChild`]) are
//! implemented, plus the editor convenience methods a keyboard drives in
//! plain prose: [`Editor::insert_text`], [`Editor::backspace`],
//! [`Editor::delete_forward`], [`Editor::split_paragraph`]. Mark toggling,
//! word movement, vertical movement, and cross-object selection land in
//! follow-ups — they need span-splitting, word-boundary classification,
//! and layout info respectively, none of which the IR owns.
//!
//! ## Undo without cloning
//!
//! [`Editor::apply`] computes each op's inverse against the running
//! pre-op state as it walks the edit forward, so the full inverse edit is
//! captured with no `Doc::clone`. Undo and redo follow the same pattern,
//! making the cycle exact and allocation-free per op. This matches the
//! existing `wisp_md::Editor`'s *behaviour* (undo restores the prior
//! state exactly) while paying memory proportional to op count, not
//! document size.
//!
//! ## Integration status
//!
//! This module is the engine. The legacy `wisp_md::Editor` (caret over a
//! Markdown source buffer) still backs the running app; replacing it
//! with this one is an integration step that lands separately, alongside
//! the renderer consuming `Doc` directly (ADR-0009 M2). The caret model
//! change from source-byte offset to object-space position is what makes
//! M2+M3 an entangled pair.

use crate::{char_index_to_byte, merge_adjacent_equal, Doc, Mark, Obj, ObjId, ObjKind, Span};

// ---- Positions -----------------------------------------------------------

/// A position in the document, in object-space.
///
/// `offset` is a *character* offset within the concatenated span text of
/// `obj` (zero at the start, `obj.text_len()` at the end). For non-text
/// objects (Image, Code) the offset is unused and conventionally zero.
///
/// The caret and selection anchors are both `ObjPos` values. This is
/// what survives paragraph re-flow: the position sticks to the object,
/// not to a byte in a source string that may no longer exist.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct ObjPos {
    pub obj: ObjId,
    pub offset: usize,
}

impl ObjPos {
    /// Start of `obj`'s text (offset 0).
    pub fn start_of(obj: ObjId) -> Self {
        Self { obj, offset: 0 }
    }

    /// End of `obj`'s text (offset == text length).
    pub fn end_of(obj: &Obj) -> Self {
        Self {
            obj: obj.id,
            offset: obj.text_len(),
        }
    }
}

/// A range between two positions. For M3-minimal, text-edit ops require
/// `from.obj == to.obj` (a range within a single text object); the
/// renderer and a future cross-object selection model may relax this.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct ObjRange {
    pub from: ObjPos,
    pub to: ObjPos,
}

// ---- Ops -----------------------------------------------------------------

/// One atomic edit step. Each variant is invertible via [`Op::invert`];
/// an [`Edit`] is a batch of ops applied left-to-right.
#[derive(Debug, Clone)]
pub enum Op {
    /// Insert `text` at `at.offset` within the span text of `at.obj`.
    /// `at.obj` must be a text-bearing object (Heading, Paragraph,
    /// Bullet); applying to a non-text object is a no-op.
    InsertText { at: ObjPos, text: String },

    /// Delete the text in `range`. `range.from.obj` must equal
    /// `range.to.obj` (single-object range) and `from.offset <= to.offset`.
    DeleteText { range: ObjRange },

    /// Replace the spans covering `range` with `spans`. Used for mark
    /// toggling, paste, and any edit that changes marks (and/or text) on
    /// a range. The replacement's concatenated text length should equal
    /// the range's char length for text-preserving mark edits; mismatches
    /// shift downstream offsets and are the caller's responsibility.
    ReplaceSpans { range: ObjRange, spans: Vec<Span> },

    /// Insert `obj` as the `index`-th child of `parent`, shifting later
    /// children right. `index` equal to the child count appends. The
    /// inserted object's `parent` field is set to `parent` on apply.
    InsertChild {
        parent: ObjId,
        index: usize,
        obj: Obj,
    },

    /// Remove the `index`-th child of `parent`. Out-of-range index is a
    /// no-op (defensive — the editor always checks before issuing).
    RemoveChild { parent: ObjId, index: usize },

    /// Replace the `index`-th child of `parent` with `obj`. Out-of-range
    /// index is a no-op.
    ReplaceChild {
        parent: ObjId,
        index: usize,
        obj: Obj,
    },
}

impl Op {
    /// Compute the op that undoes `self`, given the doc state *before*
    /// `self` is applied. Captures any content `self` will delete so the
    /// inverse can restore it.
    pub fn invert(&self, doc: &Doc) -> Op {
        match self {
            Op::InsertText { at, text } => {
                let len = text.chars().count();
                Op::DeleteText {
                    range: ObjRange {
                        from: *at,
                        to: ObjPos {
                            obj: at.obj,
                            offset: at.offset + len,
                        },
                    },
                }
            }
            Op::DeleteText { range } => {
                let text = doc.text_in_range(*range);
                Op::InsertText {
                    at: range.from,
                    text,
                }
            }
            Op::ReplaceSpans { range, .. } => {
                // Capture the spans currently in range (pre-apply) so the
                // inverse restores them exactly — including their marks,
                // which is the whole point of ReplaceSpans.
                let old_spans = doc.spans_in_range(*range);
                Op::ReplaceSpans {
                    range: *range,
                    spans: old_spans,
                }
            }
            Op::InsertChild { parent, index, .. } => Op::RemoveChild {
                parent: *parent,
                index: *index,
            },
            Op::RemoveChild { parent, index } => {
                let children = doc.children(*parent);
                if let Some(&id) = children.get(*index) {
                    Op::InsertChild {
                        parent: *parent,
                        index: *index,
                        obj: doc.get(id).clone(),
                    }
                } else {
                    // Defensive: index out of range means the RemoveChild
                    // was a no-op; its inverse is a no-op too.
                    Op::RemoveChild {
                        parent: *parent,
                        index: *index,
                    }
                }
            }
            Op::ReplaceChild { parent, index, .. } => {
                let children = doc.children(*parent);
                if let Some(&id) = children.get(*index) {
                    Op::ReplaceChild {
                        parent: *parent,
                        index: *index,
                        obj: doc.get(id).clone(),
                    }
                } else {
                    Op::ReplaceChild {
                        parent: *parent,
                        index: *index,
                        obj: Obj::paragraph(Vec::new()),
                    }
                }
            }
        }
    }
}

/// A batch of [`Op`]s applied atomically. Ops apply left-to-right; the
/// inverse (computed by [`Editor::apply`]) applies right-to-left.
#[derive(Debug, Clone, Default)]
pub struct Edit {
    pub ops: Vec<Op>,
}

impl Edit {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, op: Op) {
        self.ops.push(op);
    }
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

// ---- Doc helpers (depend on Op/Range types, so live here) ----------------

impl Doc {
    /// Apply one op mutably. Crate-internal; the editor drives this via
    /// [`Editor::apply`]. Defensive on out-of-range structural indices
    /// (no-op) so a malformed op cannot corrupt the doc.
    pub(crate) fn apply_op(&mut self, op: &Op) {
        match op {
            Op::InsertText { at, text } => {
                if let Some(obj) = self.objects.get_mut(&at.obj) {
                    obj.insert_text(at.offset, text);
                }
            }
            Op::DeleteText { range } => {
                if range.from.obj == range.to.obj {
                    if let Some(obj) = self.objects.get_mut(&range.from.obj) {
                        obj.delete_text(range.from.offset, range.to.offset);
                    }
                }
            }
            Op::ReplaceSpans { range, spans } => {
                if range.from.obj == range.to.obj {
                    if let Some(obj) = self.objects.get_mut(&range.from.obj) {
                        obj.replace_spans_in_range(
                            range.from.offset,
                            range.to.offset,
                            spans.clone(),
                        );
                    }
                }
            }
            Op::InsertChild { parent, index, obj } => {
                let mut obj = obj.clone();
                let id = obj.id;
                obj.parent = *parent;
                if let Some(p) = self.objects.get_mut(parent) {
                    let idx = (*index).min(p.children.len());
                    p.children.insert(idx, id);
                    self.objects.insert(id, obj);
                }
            }
            Op::RemoveChild { parent, index } => {
                let removed = self.objects.get_mut(parent).and_then(|p| {
                    if *index < p.children.len() {
                        Some(p.children.remove(*index))
                    } else {
                        None
                    }
                });
                if let Some(id) = removed {
                    self.objects.remove(&id);
                }
            }
            Op::ReplaceChild { parent, index, obj } => {
                let mut obj = obj.clone();
                let new_id = obj.id;
                obj.parent = *parent;
                let old_id = self.objects.get_mut(parent).and_then(|p| {
                    if *index < p.children.len() {
                        Some(std::mem::replace(&mut p.children[*index], new_id))
                    } else {
                        None
                    }
                });
                if let Some(old) = old_id {
                    self.objects.remove(&old);
                    self.objects.insert(new_id, obj);
                }
            }
        }
    }

    /// Extract the text in `range` (within a single object) as a string.
    /// Asserts `from.obj == to.obj`; cross-object ranges are M3-unsupported.
    pub fn text_in_range(&self, range: ObjRange) -> String {
        assert_eq!(
            range.from.obj, range.to.obj,
            "M3: text range must be within one object"
        );
        let text = self.get(range.from.obj).text();
        let from_byte = char_index_to_byte(&text, range.from.offset);
        let to_byte = char_index_to_byte(&text, range.to.offset);
        if from_byte <= to_byte && to_byte <= text.len() {
            text[from_byte..to_byte].to_string()
        } else {
            String::new()
        }
    }

    /// Extract the spans covering `range` (within a single object),
    /// splitting at the boundaries so the returned spans align exactly to
    /// `[from, to)`. The returned spans carry their marks intact. Used by
    /// [`Op::ReplaceSpans`]'s invert and by the editor's mark-toggle
    /// helpers to read the current state of a range before modifying it.
    pub fn spans_in_range(&self, range: ObjRange) -> Vec<Span> {
        assert_eq!(
            range.from.obj, range.to.obj,
            "M3: span range must be within one object"
        );
        let obj = self.get(range.from.obj);
        let spans: &[Span] = match &obj.data {
            crate::ObjData::Heading { spans, .. }
            | crate::ObjData::Paragraph { spans }
            | crate::ObjData::Bullet { spans } => spans,
            _ => return Vec::new(),
        };
        let mut split: Vec<Span> = spans.to_vec();
        crate::split_spans_at(&mut split, range.from.offset);
        crate::split_spans_at(&mut split, range.to.offset);
        let mut out = Vec::new();
        let mut pos = 0usize;
        for span in split {
            let len = span.text.chars().count();
            if pos >= range.from.offset && pos + len <= range.to.offset {
                out.push(span);
            }
            pos += len;
        }
        out
    }
}

// ---- Editor --------------------------------------------------------------

/// Maximum number of undo steps retained. Matches the legacy
/// `wisp_md::Editor::HISTORY_CAP` so undo depth feels the same.
const HISTORY_CAP: usize = 200;

/// The editing surface over a [`Doc`]: a mutable document plus an
/// object-space selection ([`ObjPos`] caret + optional anchor) and an
/// op-based undo/redo history.
///
/// Construct with [`Editor::new`] from a parsed `Doc`. Drive edits with
/// [`Editor::apply`] (raw op batch) or the convenience methods
/// ([`insert_text`](Self::insert_text), [`backspace`](Self::backspace),
/// [`delete_forward`](Self::delete_forward),
/// [`split_paragraph`](Self::split_paragraph)). Read the current state
/// with [`doc`](Self::doc) / [`caret`](Self::caret) /
/// [`selection`](Self::selection).
pub struct Editor {
    doc: Doc,
    caret: ObjPos,
    anchor: Option<ObjPos>,
    /// Inverse edits, stored in *undo order* (already reversed at apply
    /// time). Popping and applying forward undoes the most recent edit.
    past: Vec<Edit>,
    /// Edits to redo, stored forward (popping and applying redoes).
    future: Vec<Edit>,
}

impl Editor {
    /// Open an editor on `doc`, with the caret at the start of the first
    /// text-bearing child of the root (or the root itself if the doc is
    /// empty).
    pub fn new(doc: Doc) -> Self {
        let caret = Self::initial_caret(&doc);
        Self {
            doc,
            caret,
            anchor: None,
            past: Vec::new(),
            future: Vec::new(),
        }
    }

    fn initial_caret(doc: &Doc) -> ObjPos {
        for &id in doc.children(doc.root()) {
            if doc.get(id).kind.is_text_bearing() {
                return ObjPos::start_of(id);
            }
        }
        // No text-bearing child (empty doc, or only images/code). Park
        // on the root; split_paragraph / insert will move it elsewhere.
        ObjPos {
            obj: doc.root(),
            offset: 0,
        }
    }

    pub fn doc(&self) -> &Doc {
        &self.doc
    }
    pub fn caret(&self) -> ObjPos {
        self.caret
    }
    pub fn anchor(&self) -> Option<ObjPos> {
        self.anchor
    }

    /// The selected range, if the anchor is set and distinct from the
    /// caret and on the same object. Cross-object selections are not
    /// modelled in M3 and return `None`.
    pub fn selection(&self) -> Option<ObjRange> {
        let a = self.anchor?;
        if a == self.caret || a.obj != self.caret.obj {
            return None;
        }
        let (from, to) = if a.offset <= self.caret.offset {
            (a, self.caret)
        } else {
            (self.caret, a)
        };
        Some(ObjRange { from, to })
    }

    // ---- history ----

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    /// Apply an edit, recording its inverse for undo. Allocation-free
    /// per op (the inverse is computed against the running pre-op state,
    /// not a cloned doc).
    pub fn apply(&mut self, edit: Edit) {
        if edit.is_empty() {
            return;
        }
        let mut inverses: Vec<Op> = Vec::with_capacity(edit.ops.len());
        for op in &edit.ops {
            inverses.push(op.invert(&self.doc));
            self.doc.apply_op(op);
        }
        inverses.reverse();
        self.past.push(Edit { ops: inverses });
        if self.past.len() > HISTORY_CAP {
            self.past.remove(0);
        }
        self.future.clear();
        self.ensure_caret_valid();
    }

    /// Roll back the most recent edit. Returns `false` if there is
    /// nothing to undo.
    pub fn undo(&mut self) -> bool {
        let inv_edit = match self.past.pop() {
            Some(e) => e,
            None => return false,
        };
        let mut redos: Vec<Op> = Vec::with_capacity(inv_edit.ops.len());
        for op in &inv_edit.ops {
            redos.push(op.invert(&self.doc));
            self.doc.apply_op(op);
        }
        redos.reverse();
        self.future.push(Edit { ops: redos });
        self.ensure_caret_valid();
        true
    }

    /// Re-apply the most recently undone edit. Returns `false` if there
    /// is nothing to redo.
    pub fn redo(&mut self) -> bool {
        let edit = match self.future.pop() {
            Some(e) => e,
            None => return false,
        };
        let mut undos: Vec<Op> = Vec::with_capacity(edit.ops.len());
        for op in &edit.ops {
            undos.push(op.invert(&self.doc));
            self.doc.apply_op(op);
        }
        undos.reverse();
        self.past.push(Edit { ops: undos });
        self.ensure_caret_valid();
        true
    }

    pub fn clear_history(&mut self) {
        self.past.clear();
        self.future.clear();
    }

    /// After an op, if the caret's object was removed (structural op),
    /// snap back to a valid position. Text ops set the caret explicitly
    /// in their convenience methods; this is a safety net.
    fn ensure_caret_valid(&mut self) {
        if !self.doc.objects.contains_key(&self.caret.obj) {
            self.caret = Self::initial_caret(&self.doc);
            self.anchor = None;
        }
    }

    // ---- convenience ops ----

    /// Insert `text` at the caret, replacing any active selection first.
    /// The caret advances past the inserted text; the selection clears.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() && self.selection().is_none() {
            return;
        }
        if let Some(range) = self.selection() {
            self.delete_range_inline(range);
        }
        let at = self.caret;
        let mut edit = Edit::new();
        edit.push(Op::InsertText {
            at,
            text: text.to_string(),
        });
        self.apply(edit);
        self.caret = ObjPos {
            obj: at.obj,
            offset: at.offset + text.chars().count(),
        };
        self.anchor = None;
    }

    /// Delete the active selection, or the character before the caret.
    /// Returns whether anything changed. At the start of an object with
    /// no selection, returns `false` (M3 does not merge across objects —
    /// paragraph-join is a structural op that lands later).
    pub fn backspace(&mut self) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range_inline(range);
            return true;
        }
        if self.caret.offset == 0 {
            return false;
        }
        let from = ObjPos {
            obj: self.caret.obj,
            offset: self.caret.offset - 1,
        };
        let to = self.caret;
        self.delete_range_inline(ObjRange { from, to });
        true
    }

    /// Delete the active selection, or the character at the caret.
    /// Returns whether anything changed.
    pub fn delete_forward(&mut self) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range_inline(range);
            return true;
        }
        let len = self.doc.get(self.caret.obj).text_len();
        if self.caret.offset >= len {
            return false;
        }
        let from = self.caret;
        let to = ObjPos {
            obj: self.caret.obj,
            offset: self.caret.offset + 1,
        };
        self.delete_range_inline(ObjRange { from, to });
        true
    }

    /// Split the current text object at the caret: text after the caret
    /// moves into a new sibling of the same kind (Heading continues as a
    /// Paragraph, Typora-style). Any active selection is deleted first.
    /// The caret lands at the start of the new object.
    ///
    /// This is the object-space analogue of pressing Enter inside a
    /// paragraph: it does not insert a `\n` into the text (paragraphs do
    /// not contain soft-breaks in the IR), it creates a new sibling.
    pub fn split_paragraph(&mut self) {
        if let Some(range) = self.selection() {
            self.delete_range_inline(range);
        }
        let at = self.caret;
        let obj = self.doc.get(at.obj);
        if !obj.kind.is_text_bearing() {
            return;
        }
        let parent = obj.parent;
        let index_in_parent = self
            .doc
            .children(parent)
            .iter()
            .position(|&id| id == at.obj)
            .unwrap_or(0);
        let full = obj.text();
        let after_byte = char_index_to_byte(&full, at.offset);
        let after_text = full[after_byte..].to_string();

        let mut edit = Edit::new();
        if !after_text.is_empty() {
            edit.push(Op::DeleteText {
                range: ObjRange {
                    from: at,
                    to: ObjPos {
                        obj: at.obj,
                        offset: obj.text_len(),
                    },
                },
            });
        }
        let new_obj = match obj.kind {
            ObjKind::Paragraph | ObjKind::Heading => Obj::paragraph(vec![Span::plain(after_text)]),
            ObjKind::Bullet => Obj::bullet(vec![Span::plain(after_text)]),
            _ => return,
        };
        let new_id = new_obj.id;
        edit.push(Op::InsertChild {
            parent,
            index: index_in_parent + 1,
            obj: new_obj,
        });
        self.apply(edit);
        self.caret = ObjPos {
            obj: new_id,
            offset: 0,
        };
        self.anchor = None;
    }

    /// Delete `range` and collapse the caret to its start. Records one
    /// edit step.
    fn delete_range_inline(&mut self, range: ObjRange) {
        let mut edit = Edit::new();
        edit.push(Op::DeleteText { range });
        self.apply(edit);
        self.caret = range.from;
        self.anchor = None;
    }

    /// Apply `mark` to every span in `range` (the object-space analogue of
    /// selecting text and pressing Ctrl+B). Spans already carrying `mark`
    /// are left as-is (no duplicates). The caret and selection are
    /// preserved so the user can immediately toggle another mark or move on.
    /// No-op if the range is collapsed or on a non-text object.
    pub fn set_mark(&mut self, range: ObjRange, mark: Mark) {
        if range.from.obj != range.to.obj
            || (range.from.offset == range.to.offset)
            || !self.doc.get(range.from.obj).kind.is_text_bearing()
        {
            return;
        }
        let mut new_spans = self.doc.spans_in_range(range);
        for span in &mut new_spans {
            if !span.marks.0.iter().any(|m| m == &mark) {
                span.marks.push(mark.clone());
            }
        }
        merge_adjacent_equal(&mut new_spans);
        let mut edit = Edit::new();
        edit.push(Op::ReplaceSpans {
            range,
            spans: new_spans,
        });
        self.apply(edit);
        // Selection survives a mark toggle.
    }

    /// Toggle `mark` on every span in `range`: if all spans already carry
    /// it, remove it from each; otherwise add it to those that lack it.
    /// This is the Ctrl+B / Ctrl+I affordance — the same key either adds
    /// or removes the mark depending on whether the selection is already
    /// marked.
    pub fn toggle_mark(&mut self, range: ObjRange, mark: Mark) {
        if range.from.obj != range.to.obj
            || (range.from.offset == range.to.offset)
            || !self.doc.get(range.from.obj).kind.is_text_bearing()
        {
            return;
        }
        let mut new_spans = self.doc.spans_in_range(range);
        let all_have = new_spans
            .iter()
            .all(|s| s.marks.0.iter().any(|m| m == &mark));
        for span in &mut new_spans {
            if all_have {
                span.marks.0.retain(|m| m != &mark);
            } else if !span.marks.0.iter().any(|m| m == &mark) {
                span.marks.push(mark.clone());
            }
        }
        merge_adjacent_equal(&mut new_spans);
        let mut edit = Edit::new();
        edit.push(Op::ReplaceSpans {
            range,
            spans: new_spans,
        });
        self.apply(edit);
    }

    // ---- selection ----

    /// Move the caret to `pos`, clearing any active selection.
    pub fn set_caret(&mut self, pos: ObjPos) {
        self.caret = pos;
        self.anchor = None;
    }

    /// Move the caret to `pos` while keeping the anchor fixed, extending
    /// (or collapsing) the selection. Used for drag-select and shift+move.
    pub fn set_caret_extending(&mut self, pos: ObjPos) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        self.caret = pos;
    }
}

// ---- Tests ---------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a doc with one paragraph carrying `text`, and an editor on it
    /// with the caret at the end. The most common test fixture.
    fn ed_on_para(text: &str) -> Editor {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain(text)]));
        let end = doc.get(id).text_len();
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: id,
            offset: end,
        });
        e
    }

    #[test]
    fn new_editor_parks_caret_at_start_of_first_text_child() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hi")]));
        let e = Editor::new(doc);
        assert_eq!(e.caret(), ObjPos::start_of(id));
        assert_eq!(e.anchor(), None);
    }

    #[test]
    fn new_editor_on_empty_doc_parks_caret_on_root() {
        let e = Editor::new(Doc::new());
        assert_eq!(e.caret().obj, e.doc().root());
    }

    #[test]
    fn insert_text_appends_and_advances_caret() {
        let mut e = ed_on_para("ab");
        e.insert_text("cd");
        let kids = e.doc().children(e.doc().root());
        assert_eq!(e.doc().get(kids[0]).text(), "abcd");
        assert_eq!(e.caret().offset, 4);
    }

    #[test]
    fn insert_text_in_middle_splices_correctly() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("ac")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 1 });
        e.insert_text("b");
        assert_eq!(e.doc().get(id).text(), "abc");
        assert_eq!(e.caret().offset, 2);
    }

    #[test]
    fn backspace_deletes_char_before_caret() {
        let mut e = ed_on_para("abc");
        let first = e.doc().children(e.doc().root())[0];
        assert!(e.backspace());
        assert_eq!(e.doc().get(first).text(), "ab");
        assert_eq!(e.caret().offset, 2);
    }

    #[test]
    fn backspace_at_start_of_object_is_noop() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hi")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));
        assert!(!e.backspace(), "M3 does not merge across objects");
        assert_eq!(e.doc().get(id).text(), "hi");
    }

    #[test]
    fn delete_forward_removes_char_at_caret() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("abc")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 1 });
        assert!(e.delete_forward());
        assert_eq!(e.doc().get(id).text(), "ac");
        assert_eq!(e.caret().offset, 1);
    }

    #[test]
    fn delete_forward_at_end_is_noop() {
        let mut e = ed_on_para("x");
        assert!(!e.delete_forward());
    }

    #[test]
    fn selection_is_replaced_by_insert() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello world")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 0 });
        e.set_caret_extending(ObjPos { obj: id, offset: 5 }); // select "hello"
        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos { obj: id, offset: 0 },
                to: ObjPos { obj: id, offset: 5 },
            })
        );
        e.insert_text("HI");
        assert_eq!(e.doc().get(id).text(), "HI world");
        assert_eq!(e.selection(), None);
        assert_eq!(e.caret().offset, 2);
    }

    #[test]
    fn split_paragraph_moves_after_text_into_new_sibling() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello world")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 5 }); // between "hello" and " world"
        e.split_paragraph();
        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2, "should now have two paragraphs");
        assert_eq!(e.doc().get(kids[0]).text(), "hello");
        assert_eq!(e.doc().get(kids[1]).text(), " world");
        assert_eq!(e.caret().obj, kids[1]);
        assert_eq!(e.caret().offset, 0);
    }

    #[test]
    fn split_at_end_creates_empty_sibling() {
        let mut e = ed_on_para("hi");
        e.split_paragraph();
        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        assert_eq!(e.doc().get(kids[0]).text(), "hi");
        assert_eq!(e.doc().get(kids[1]).text(), "");
    }

    #[test]
    fn undo_reverses_last_edit_and_restores_text() {
        let mut e = ed_on_para("abc");
        e.insert_text("d");
        e.insert_text("e");
        assert_eq!(
            e.doc().get(e.doc().children(e.doc().root())[0]).text(),
            "abcde"
        );
        assert!(e.undo());
        assert_eq!(
            e.doc().get(e.doc().children(e.doc().root())[0]).text(),
            "abcd"
        );
        assert!(e.undo());
        assert_eq!(
            e.doc().get(e.doc().children(e.doc().root())[0]).text(),
            "abc"
        );
        assert!(!e.undo());
    }

    #[test]
    fn redo_reapplies_undone_edit() {
        let mut e = ed_on_para("a");
        e.insert_text("b");
        e.undo();
        assert_eq!(e.doc().get(e.doc().children(e.doc().root())[0]).text(), "a");
        assert!(e.redo());
        assert_eq!(
            e.doc().get(e.doc().children(e.doc().root())[0]).text(),
            "ab"
        );
        assert!(!e.redo());
    }

    #[test]
    fn undo_after_split_restores_single_paragraph() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello world")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 5 });
        e.split_paragraph();
        assert_eq!(e.doc().children(e.doc().root()).len(), 2);
        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()).len(), 1);
        assert_eq!(
            e.doc().get(e.doc().children(e.doc().root())[0]).text(),
            "hello world"
        );
    }

    #[test]
    fn new_edit_after_undo_clears_redo() {
        let mut e = ed_on_para("a");
        e.insert_text("b");
        e.undo();
        e.insert_text("c");
        assert!(!e.redo(), "new edit must drop the redo branch");
        assert_eq!(
            e.doc().get(e.doc().children(e.doc().root())[0]).text(),
            "ac"
        );
    }

    #[test]
    fn insert_into_empty_paragraph_creates_content() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));
        e.insert_text("first");
        assert_eq!(e.doc().get(id).text(), "first");
    }

    #[test]
    fn multibyte_insert_advances_by_chars_not_bytes() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("na")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 1 }); // between 'n' and 'a'
        e.insert_text("ï"); // two bytes, one char
        assert_eq!(e.doc().get(id).text(), "nïa");
        assert_eq!(e.caret().offset, 2, "caret advances by char, lands after ï");
    }

    #[test]
    fn delete_selection_then_type_replaces() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("foo bar")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 0 });
        e.set_caret_extending(ObjPos { obj: id, offset: 3 }); // select "foo"
        e.backspace();
        assert_eq!(e.doc().get(id).text(), " bar");
        e.insert_text("baz");
        assert_eq!(e.doc().get(id).text(), "baz bar");
    }

    #[test]
    fn op_invert_round_trips_for_text() {
        // Direct exercise of the invert machinery: apply an insert, then
        // apply its inverse, and confirm the doc is restored.
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello")]));
        let op = Op::InsertText {
            at: ObjPos { obj: id, offset: 5 },
            text: " world".to_string(),
        };
        let inv = op.invert(&doc);
        doc.apply_op(&op);
        assert_eq!(doc.get(id).text(), "hello world");
        doc.apply_op(&inv);
        assert_eq!(doc.get(id).text(), "hello");
    }

    #[test]
    fn op_invert_round_trips_for_structural() {
        let mut doc = Doc::new();
        let para_id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("a")]));
        let new_obj = Obj::paragraph(vec![Span::plain("b")]);
        let op = Op::InsertChild {
            parent: doc.root(),
            index: 1,
            obj: new_obj,
        };
        let inv = op.invert(&doc);
        doc.apply_op(&op);
        assert_eq!(doc.children(doc.root()).len(), 2);
        doc.apply_op(&inv);
        assert_eq!(doc.children(doc.root()).len(), 1);
        assert_eq!(doc.get(para_id).text(), "a");
    }

    #[test]
    fn ensure_caret_valid_after_remove() {
        // If a structural op removes the caret's object, the caret must
        // snap back to a valid position rather than dangling.
        let mut doc = Doc::new();
        let _first = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("stay")]));
        let second = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("gone")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(second)));
        let mut rm = Edit::new();
        rm.push(Op::RemoveChild {
            parent: e.doc().root(),
            index: 1,
        });
        e.apply(rm);
        // Caret must now point at an object that still exists.
        assert!(
            e.doc().objects.contains_key(&e.caret().obj),
            "caret snapped to a valid object after its target was removed"
        );
    }

    // ---- mark toggling (Op::ReplaceSpans + Editor::set_mark/toggle_mark) --

    fn bold_span(text: &str) -> Span {
        Span {
            text: text.into(),
            marks: {
                let mut m = crate::MarkSet::empty();
                m.push(Mark::Bold);
                m
            },
        }
    }

    #[test]
    fn set_mark_adds_bold_to_selected_range() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello world")]));
        let mut e = Editor::new(doc);
        let range = ObjRange {
            from: ObjPos { obj: id, offset: 0 },
            to: ObjPos { obj: id, offset: 5 }, // "hello"
        };
        e.set_mark(range, Mark::Bold);
        let obj = e.doc().get(id);
        let spans = match &obj.data {
            crate::ObjData::Paragraph { spans } => spans,
            _ => unreachable!(),
        };
        assert_eq!(spans.len(), 2, "should split into bold + plain");
        assert!(spans[0].marks.is_bold(), "first span is bold");
        assert_eq!(spans[0].text, "hello");
        assert!(spans[1].marks.0.is_empty(), "second span is plain");
        assert_eq!(spans[1].text, " world");
    }

    #[test]
    fn toggle_mark_adds_then_removes() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hi")]));
        let range = ObjRange {
            from: ObjPos { obj: id, offset: 0 },
            to: ObjPos { obj: id, offset: 2 },
        };
        let mut e = Editor::new(doc);
        // Toggle on.
        e.toggle_mark(range, Mark::Bold);
        {
            let spans = match &e.doc().get(id).data {
                crate::ObjData::Paragraph { spans } => spans,
                _ => unreachable!(),
            };
            assert!(spans[0].marks.is_bold());
        }
        // Toggle off.
        e.toggle_mark(range, Mark::Bold);
        {
            let spans = match &e.doc().get(id).data {
                crate::ObjData::Paragraph { spans } => spans,
                _ => unreachable!(),
            };
            assert!(
                spans[0].marks.0.is_empty(),
                "second toggle removes the mark"
            );
        }
    }

    #[test]
    fn undo_after_set_mark_restores_plain_spans() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello")]));
        let range = ObjRange {
            from: ObjPos { obj: id, offset: 0 },
            to: ObjPos { obj: id, offset: 5 },
        };
        let mut e = Editor::new(doc);
        e.set_mark(range, Mark::Bold);
        assert!(e.can_undo());
        e.undo();
        let spans = match &e.doc().get(id).data {
            crate::ObjData::Paragraph { spans } => spans,
            _ => unreachable!(),
        };
        assert_eq!(spans.len(), 1);
        assert!(spans[0].marks.0.is_empty(), "undo restored plain spans");
        assert_eq!(spans[0].text, "hello");
    }

    #[test]
    fn delete_inside_marked_range_preserves_adjacent_marks() {
        // The delete-from-spans bug this catches: flattening the whole
        // span vec on delete would destroy marks on spans adjacent to
        // the deletion. After the fix, only the deleted chars go; the
        // surrounding bold mark survives.
        let mut doc = Doc::new();
        let id = doc.push_child(
            doc.root(),
            Obj::paragraph(vec![bold_span("bold"), Span::plain(" word")]),
        );
        let mut e = Editor::new(doc);
        // Delete the 'l' in "bold" (char offset 2).
        e.set_caret(ObjPos { obj: id, offset: 2 });
        assert!(e.delete_forward());
        let text = e.doc().get(id).text();
        assert_eq!(text, "bod word", "the deleted char is gone");
        let spans = match &e.doc().get(id).data {
            crate::ObjData::Paragraph { spans } => spans,
            _ => unreachable!(),
        };
        assert!(
            spans[0].marks.is_bold(),
            "bold mark survives on the remaining 'bod' span"
        );
        assert_eq!(spans[0].text, "bod");
    }

    #[test]
    fn replace_spans_invert_round_trips_exactly() {
        // Direct exercise: apply a ReplaceSpans, then its inverse, confirm
        // the original spans (with marks) are restored.
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hello")]));
        let range = ObjRange {
            from: ObjPos { obj: id, offset: 0 },
            to: ObjPos { obj: id, offset: 5 },
        };
        let op = Op::ReplaceSpans {
            range,
            spans: vec![bold_span("hello")],
        };
        let inv = op.invert(&doc);
        doc.apply_op(&op);
        {
            let spans = match &doc.get(id).data {
                crate::ObjData::Paragraph { spans } => spans,
                _ => unreachable!(),
            };
            assert!(spans[0].marks.is_bold());
        }
        doc.apply_op(&inv);
        let spans = match &doc.get(id).data {
            crate::ObjData::Paragraph { spans } => spans,
            _ => unreachable!(),
        };
        assert_eq!(spans.len(), 1);
        assert!(spans[0].marks.0.is_empty(), "inverse restored plain spans");
        assert_eq!(spans[0].text, "hello");
    }
}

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

use crate::{
    char_index_to_byte, merge_adjacent_equal, Doc, Mark, Obj, ObjData, ObjId, ObjKind, Span,
};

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

    /// Replace one object's type-specific payload, preserving the object's
    /// stable id, parent, children, and edges. Used for Markdown-prefix
    /// affordances (`# ` → Heading, `- ` → Bullet) so the UI feels like
    /// continuous typing while the IR becomes typed immediately.
    ReplaceData { obj: ObjId, data: ObjData },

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
            Op::ReplaceData { obj, .. } => Op::ReplaceData {
                obj: *obj,
                data: doc.get(*obj).data.clone(),
            },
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
            Op::ReplaceData { obj, data } => {
                if let Some(obj) = self.objects.get_mut(obj) {
                    obj.kind = data.kind();
                    obj.data = data.clone();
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
            | crate::ObjData::Bullet { spans }
            | crate::ObjData::Blockquote { spans }
            | crate::ObjData::TaskItem { spans, .. } => spans,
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

fn heading_marker_len(text: &str) -> Option<usize> {
    let hashes = text.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) && text.as_bytes().get(hashes) == Some(&b' ') {
        Some(hashes + 1)
    } else {
        None
    }
}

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
    /// caret. The returned endpoints are ordered in page order, so callers
    /// can treat the range as forward even when the user selected backwards.
    pub fn selection(&self) -> Option<ObjRange> {
        let a = self.anchor?;
        if a == self.caret {
            return None;
        }
        let (from, to) = if self.pos_le(a, self.caret) {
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

    fn root_index_of(&self, obj: ObjId) -> Option<usize> {
        self.doc
            .children(self.doc.root())
            .iter()
            .position(|&id| id == obj)
    }

    fn pos_le(&self, a: ObjPos, b: ObjPos) -> bool {
        if a.obj == b.obj {
            return a.offset <= b.offset;
        }
        match (self.root_index_of(a.obj), self.root_index_of(b.obj)) {
            (Some(ai), Some(bi)) => ai <= bi,
            _ => true,
        }
    }

    fn active_root_span(&self) -> Option<(usize, usize)> {
        if let Some(range) = self.selection() {
            let from = self.root_index_of(range.from.obj)?;
            let to = self.root_index_of(range.to.obj)?;
            return Some((from.min(to), from.max(to)));
        }
        let index = self.root_index_of(self.caret.obj)?;
        Some((index, index))
    }

    fn previous_text_object(&self, obj: ObjId) -> Option<ObjId> {
        let idx = self.root_index_of(obj)?;
        self.doc.children(self.doc.root())[..idx]
            .iter()
            .rev()
            .copied()
            .find(|&id| self.doc.get(id).kind.is_text_bearing())
    }

    fn next_text_object(&self, obj: ObjId) -> Option<ObjId> {
        let idx = self.root_index_of(obj)?;
        self.doc.children(self.doc.root())[idx + 1..]
            .iter()
            .copied()
            .find(|&id| self.doc.get(id).kind.is_text_bearing())
    }

    fn previous_root_child(&self, obj: ObjId) -> Option<ObjId> {
        let idx = self.root_index_of(obj)?;
        idx.checked_sub(1)
            .and_then(|i| self.doc.children(self.doc.root()).get(i).copied())
    }

    fn next_root_child(&self, obj: ObjId) -> Option<ObjId> {
        let idx = self.root_index_of(obj)?;
        self.doc.children(self.doc.root()).get(idx + 1).copied()
    }

    fn block_end_offset(&self, obj: &Obj) -> usize {
        if obj.kind.is_text_bearing() {
            obj.text_len()
        } else {
            1
        }
    }

    fn block_end_pos(&self, id: ObjId) -> ObjPos {
        let obj = self.doc.get(id);
        ObjPos {
            obj: id,
            offset: self.block_end_offset(obj),
        }
    }

    fn previous_position(&self, pos: ObjPos) -> Option<ObjPos> {
        if pos.offset > 0 {
            return Some(ObjPos {
                obj: pos.obj,
                offset: pos.offset - 1,
            });
        }
        self.previous_root_child(pos.obj)
            .map(|id| self.block_end_pos(id))
    }

    fn next_position(&self, pos: ObjPos) -> Option<ObjPos> {
        let end = self.block_end_offset(self.doc.get(pos.obj));
        if pos.offset < end {
            return Some(ObjPos {
                obj: pos.obj,
                offset: pos.offset + 1,
            });
        }
        self.next_root_child(pos.obj).map(ObjPos::start_of)
    }

    fn text_slice(obj: &Obj, from: usize, to: usize) -> String {
        let text = obj.text();
        let lo = char_index_to_byte(&text, from.min(obj.text_len()));
        let hi = char_index_to_byte(&text, to.min(obj.text_len()));
        if lo <= hi {
            text[lo..hi].to_string()
        } else {
            String::new()
        }
    }

    fn whole_block_span_for_range(&self, range: ObjRange) -> Option<(usize, usize)> {
        let from_obj = self.doc.get(range.from.obj);
        let to_obj = self.doc.get(range.to.obj);
        if range.from.offset != 0 || range.to.offset != self.block_end_offset(to_obj) {
            return None;
        }
        if range.from.obj == range.to.obj && range.to.offset == 0 {
            return None;
        }
        if range.from.offset > self.block_end_offset(from_obj) {
            return None;
        }
        let from = self.root_index_of(range.from.obj)?;
        let to = self.root_index_of(range.to.obj)?;
        Some((from.min(to), from.max(to)))
    }

    fn clone_subtree_into(&self, out: &mut Doc, parent: ObjId, id: ObjId) {
        let src = self.doc.get(id);
        let children = src.children.clone();
        let mut obj = src.clone();
        obj.parent = parent;
        obj.children.clear();
        out.get_mut(parent).children.push(id);
        out.objects.insert(id, obj);
        for child in children {
            self.clone_subtree_into(out, id, child);
        }
    }

    /// Return a standalone document containing the currently selected full
    /// root blocks, preserving their typed payloads. Returns `None` for
    /// partial text selections so callers can fall back to plain text.
    pub fn selected_blocks_doc(&self) -> Option<Doc> {
        let range = self.selection()?;
        let (from_idx, to_idx) = self.whole_block_span_for_range(range)?;
        let mut out = Doc::new();
        let root = out.root();
        for &id in &self.doc.children(self.doc.root())[from_idx..=to_idx] {
            self.clone_subtree_into(&mut out, root, id);
        }
        Some(out)
    }

    fn prefix_transform_data(text: &str) -> Option<(usize, ObjData)> {
        if let Some(marker_len) = heading_marker_len(text) {
            let level = (marker_len - 1) as u8;
            let rest = text[marker_len..].to_string();
            return Some((
                marker_len,
                ObjData::Heading {
                    level,
                    spans: vec![Span::plain(rest)],
                },
            ));
        }
        if let Some(rest) = text.strip_prefix("- [ ] ") {
            return Some((
                "- [ ] ".chars().count(),
                ObjData::TaskItem {
                    spans: vec![Span::plain(rest)],
                    checked: false,
                },
            ));
        }
        if let Some(rest) = text.strip_prefix("- [x] ") {
            return Some((
                "- [x] ".chars().count(),
                ObjData::TaskItem {
                    spans: vec![Span::plain(rest)],
                    checked: true,
                },
            ));
        }
        if let Some(rest) = text.strip_prefix("- [X] ") {
            return Some((
                "- [X] ".chars().count(),
                ObjData::TaskItem {
                    spans: vec![Span::plain(rest)],
                    checked: true,
                },
            ));
        }
        if let Some(rest) = text.strip_prefix("- ") {
            return Some((
                "- ".chars().count(),
                ObjData::Bullet {
                    spans: vec![Span::plain(rest)],
                },
            ));
        }
        if let Some(rest) = text.strip_prefix("> ") {
            return Some((
                "> ".chars().count(),
                ObjData::Blockquote {
                    spans: vec![Span::plain(rest)],
                },
            ));
        }
        None
    }

    fn code_fence_transform_data(text: &str) -> Option<ObjData> {
        let trimmed = text.trim();
        if !trimmed.starts_with("```") {
            return None;
        }
        let ticks = trimmed.chars().take_while(|&c| c == '`').count();
        if ticks < 3 {
            return None;
        }
        let lang = trimmed[ticks..].trim();
        Some(ObjData::Code {
            lang: (!lang.is_empty()).then(|| lang.to_string()),
            body: String::new(),
        })
    }

    fn thematic_break_transform_data(text: &str) -> Option<ObjData> {
        let trimmed = text.trim();
        if trimmed.len() < 3 {
            return None;
        }
        let mut chars = trimmed.chars();
        let marker = chars.next()?;
        if !matches!(marker, '-' | '*' | '_') {
            return None;
        }
        if chars.all(|c| c == marker) {
            Some(ObjData::ThematicBreak)
        } else {
            None
        }
    }

    fn prefix_transform_after_insert(
        &self,
        inserted_at: ObjPos,
        inserted_text: &str,
    ) -> Option<(usize, ObjData)> {
        let obj = self.doc.get(inserted_at.obj);
        if obj.kind != ObjKind::Paragraph {
            return None;
        }
        let mut text = obj.text();
        let insert_byte = char_index_to_byte(&text, inserted_at.offset);
        text.insert_str(insert_byte, inserted_text);
        let (marker_chars, data) = Self::prefix_transform_data(&text)?;
        let caret_after_insert = inserted_at.offset + inserted_text.chars().count();
        if caret_after_insert < marker_chars {
            return None;
        }
        Some((marker_chars, data))
    }

    fn paragraph_data_from_obj(obj: &Obj) -> Option<ObjData> {
        match &obj.data {
            ObjData::Heading { spans, .. }
            | ObjData::Bullet { spans }
            | ObjData::Blockquote { spans }
            | ObjData::TaskItem { spans, .. } => Some(ObjData::Paragraph {
                spans: spans.clone(),
            }),
            _ => None,
        }
    }

    fn empty_block_exit_data(obj: &Obj, at: ObjPos) -> Option<ObjData> {
        if at.offset != 0 || obj.text_len() != 0 {
            return None;
        }
        match obj.kind {
            ObjKind::Heading | ObjKind::Bullet | ObjKind::Blockquote | ObjKind::TaskItem => {
                Some(ObjData::Paragraph {
                    spans: vec![Span::plain("")],
                })
            }
            _ => None,
        }
    }

    fn continuation_object(obj: &Obj, after_text: String) -> Option<Obj> {
        match obj.kind {
            ObjKind::Paragraph | ObjKind::Heading => {
                Some(Obj::paragraph(vec![Span::plain(after_text)]))
            }
            ObjKind::Bullet => Some(Obj::bullet(vec![Span::plain(after_text)])),
            ObjKind::Blockquote => Some(Obj::blockquote(vec![Span::plain(after_text)])),
            ObjKind::TaskItem => Some(Obj::task_item(vec![Span::plain(after_text)], false)),
            ObjKind::Code => match &obj.data {
                ObjData::Code { lang, .. } => Some(Obj::code(lang.clone(), after_text)),
                _ => None,
            },
            _ => None,
        }
    }

    fn replace_current_data(&mut self, data: ObjData) {
        let obj = self.caret.obj;
        let mut edit = Edit::new();
        edit.push(Op::ReplaceData { obj, data });
        self.apply(edit);
        self.anchor = None;
    }

    fn unstyle_current_block(&mut self) -> bool {
        let obj = self.doc.get(self.caret.obj);
        let Some(data) = Self::paragraph_data_from_obj(obj) else {
            return false;
        };
        self.replace_current_data(data);
        true
    }

    // ---- convenience ops ----

    /// Insert `text` at the caret, replacing any active selection first.
    /// The caret advances past the inserted text; the selection clears.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() && self.selection().is_none() {
            return;
        }
        if let Some(range) = self.selection() {
            self.delete_range(range);
        }
        if !self.doc.get(self.caret.obj).kind.is_text_bearing() {
            self.materialize_paragraph_for_insert();
        }
        let at = self.caret;
        let transform = self.prefix_transform_after_insert(at, text);
        let mut edit = Edit::new();
        edit.push(Op::InsertText {
            at,
            text: text.to_string(),
        });
        if let Some((_, data)) = &transform {
            edit.push(Op::ReplaceData {
                obj: at.obj,
                data: data.clone(),
            });
        }
        self.apply(edit);
        let marker_chars = transform
            .as_ref()
            .map(|(marker_chars, _)| *marker_chars)
            .unwrap_or(0);
        self.caret = ObjPos {
            obj: at.obj,
            offset: at.offset + text.chars().count() - marker_chars,
        };
        self.anchor = None;
    }

    /// Move the caret into text before an insertion that currently targets a
    /// non-text block. The root Page means an empty document; atomic blocks
    /// use offset 0/1 for before/after, so typing beside an image or rule
    /// creates or reuses a neighboring paragraph on the requested side.
    fn materialize_paragraph_for_insert(&mut self) {
        let parent = self.doc.root();

        if self.caret.obj != parent {
            if let Some(index) = self.root_index_of(self.caret.obj) {
                if self.caret.offset == 0 {
                    if index > 0 {
                        if let Some(&prev) = self.doc.children(parent).get(index - 1) {
                            if self.doc.get(prev).kind.is_text_bearing() {
                                self.caret = ObjPos::end_of(self.doc.get(prev));
                                self.anchor = None;
                                return;
                            }
                        }
                    }
                    self.insert_empty_paragraph_at_root_index(index);
                    return;
                }

                if let Some(&next) = self.doc.children(parent).get(index + 1) {
                    if self.doc.get(next).kind.is_text_bearing() {
                        self.caret = ObjPos::start_of(next);
                        self.anchor = None;
                        return;
                    }
                }
                self.insert_empty_paragraph_at_root_index(index + 1);
                return;
            }
        }

        let para = Obj::paragraph(vec![Span::plain("")]);
        let id = para.id;
        let mut edit = Edit::new();
        edit.push(Op::InsertChild {
            parent,
            index: 0,
            obj: para,
        });
        self.apply(edit);
        self.caret = ObjPos::start_of(id);
        self.anchor = None;
    }

    fn insert_empty_paragraph_at_root_index(&mut self, index: usize) {
        let parent = self.doc.root();
        let para = Obj::paragraph(vec![Span::plain("")]);
        let id = para.id;
        let mut edit = Edit::new();
        edit.push(Op::InsertChild {
            parent,
            index,
            obj: para,
        });
        self.apply(edit);
        self.caret = ObjPos::start_of(id);
        self.anchor = None;
    }

    /// Returns whether anything changed. At the start of an object with
    /// no selection, returns `false` (M3 does not merge across objects —
    /// paragraph-join is a structural op that lands later).
    pub fn backspace(&mut self) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        if !self.doc.get(self.caret.obj).kind.is_text_bearing() {
            let Some(index) = self.root_index_of(self.caret.obj) else {
                return false;
            };
            self.delete_root_span(index, index);
            return true;
        }
        if self.caret.offset == 0 {
            if self.unstyle_current_block() {
                return true;
            }
            if self.remove_adjacent_previous_non_text_block() {
                return true;
            }
            return self.join_with_previous_text_object();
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
            self.delete_range(range);
            return true;
        }
        if !self.doc.get(self.caret.obj).kind.is_text_bearing() {
            let Some(index) = self.root_index_of(self.caret.obj) else {
                return false;
            };
            self.delete_root_span(index, index);
            return true;
        }
        let len = self.doc.get(self.caret.obj).text_len();
        if self.caret.offset >= len {
            if self.remove_adjacent_next_non_text_block() {
                return true;
            }
            return self.join_with_next_text_object();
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
            self.delete_range(range);
        }
        let at = self.caret;
        let obj = self.doc.get(at.obj);
        if !obj.kind.is_text_bearing() {
            return;
        }
        if obj.kind == ObjKind::Paragraph {
            let text = obj.text();
            if at.offset == obj.text_len() {
                if let Some(data) = Self::thematic_break_transform_data(&text) {
                    let parent = obj.parent;
                    let index_in_parent = self
                        .doc
                        .children(parent)
                        .iter()
                        .position(|&id| id == at.obj)
                        .unwrap_or(0);
                    let next = Obj::paragraph(vec![Span::plain("")]);
                    let next_id = next.id;
                    let mut edit = Edit::new();
                    edit.push(Op::ReplaceData { obj: at.obj, data });
                    edit.push(Op::InsertChild {
                        parent,
                        index: index_in_parent + 1,
                        obj: next,
                    });
                    self.apply(edit);
                    self.caret = ObjPos::start_of(next_id);
                    self.anchor = None;
                    return;
                }
            }
            if let Some(data) = Self::code_fence_transform_data(&text) {
                let mut edit = Edit::new();
                edit.push(Op::ReplaceData { obj: at.obj, data });
                self.apply(edit);
                self.caret = ObjPos {
                    obj: at.obj,
                    offset: 0,
                };
                self.anchor = None;
                return;
            }
        }
        if let Some(data) = Self::empty_block_exit_data(obj, at) {
            let mut edit = Edit::new();
            edit.push(Op::ReplaceData { obj: at.obj, data });
            self.apply(edit);
            self.caret = ObjPos {
                obj: at.obj,
                offset: 0,
            };
            self.anchor = None;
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
        let Some(new_obj) = Self::continuation_object(obj, after_text) else {
            return;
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

    fn delete_range(&mut self, range: ObjRange) {
        if let Some((from_idx, to_idx)) = self.whole_block_span_for_range(range) {
            self.delete_root_span(from_idx, to_idx);
            return;
        }
        if range.from.obj == range.to.obj {
            self.delete_range_inline(range);
            return;
        }
        let (Some(from_idx), Some(to_idx)) = (
            self.root_index_of(range.from.obj),
            self.root_index_of(range.to.obj),
        ) else {
            return;
        };
        if from_idx >= to_idx {
            return;
        }
        let from_obj = self.doc.get(range.from.obj);
        let to_obj = self.doc.get(range.to.obj);
        if !from_obj.kind.is_text_bearing() || !to_obj.kind.is_text_bearing() {
            return;
        }

        let from_len = from_obj.text_len();
        let to_len = to_obj.text_len();
        let tail = Self::text_slice(to_obj, range.to.offset, to_len);
        let parent = from_obj.parent;

        let mut edit = Edit::new();
        if range.from.offset < from_len {
            edit.push(Op::DeleteText {
                range: ObjRange {
                    from: range.from,
                    to: ObjPos {
                        obj: range.from.obj,
                        offset: from_len,
                    },
                },
            });
        }
        if !tail.is_empty() {
            edit.push(Op::InsertText {
                at: range.from,
                text: tail,
            });
        }
        for idx in ((from_idx + 1)..=to_idx).rev() {
            edit.push(Op::RemoveChild { parent, index: idx });
        }
        self.apply(edit);
        self.caret = range.from;
        self.anchor = None;
    }

    fn delete_root_span(&mut self, from_idx: usize, to_idx: usize) {
        let parent = self.doc.root();
        let children = self.doc.children(parent);
        if from_idx > to_idx || to_idx >= children.len() {
            return;
        }
        let next_id = children.get(to_idx + 1).copied();
        let prev_id = from_idx
            .checked_sub(1)
            .and_then(|idx| children.get(idx).copied());
        let removing_all = from_idx == 0 && to_idx + 1 == children.len();

        let mut edit = Edit::new();
        for idx in (from_idx..=to_idx).rev() {
            edit.push(Op::RemoveChild { parent, index: idx });
        }
        let inserted = if removing_all {
            let obj = Obj::paragraph(vec![Span::plain("")]);
            let id = obj.id;
            edit.push(Op::InsertChild {
                parent,
                index: 0,
                obj,
            });
            Some(id)
        } else {
            None
        };

        self.apply(edit);
        self.caret = if let Some(id) = inserted {
            ObjPos::start_of(id)
        } else if let Some(id) = next_id {
            ObjPos::start_of(id)
        } else if let Some(id) = prev_id {
            ObjPos::end_of(self.doc.get(id))
        } else {
            Self::initial_caret(&self.doc)
        };
        self.anchor = None;
    }

    fn remove_root_child_preserving_caret(&mut self, index: usize, caret: ObjPos) -> bool {
        let parent = self.doc.root();
        if index >= self.doc.children(parent).len() {
            return false;
        }
        let mut edit = Edit::new();
        edit.push(Op::RemoveChild { parent, index });
        self.apply(edit);
        if self.doc.objects.contains_key(&caret.obj) {
            let offset = caret.offset.min(self.doc.get(caret.obj).text_len());
            self.caret = ObjPos {
                obj: caret.obj,
                offset,
            };
        } else {
            self.caret = Self::initial_caret(&self.doc);
        }
        self.anchor = None;
        true
    }

    fn remove_adjacent_previous_non_text_block(&mut self) -> bool {
        let Some(prev) = self.previous_root_child(self.caret.obj) else {
            return false;
        };
        if self.doc.get(prev).kind.is_text_bearing() {
            return false;
        }
        let Some(index) = self.root_index_of(prev) else {
            return false;
        };
        self.remove_root_child_preserving_caret(index, self.caret)
    }

    fn remove_adjacent_next_non_text_block(&mut self) -> bool {
        let Some(next) = self.next_root_child(self.caret.obj) else {
            return false;
        };
        if self.doc.get(next).kind.is_text_bearing() {
            return false;
        }
        let Some(index) = self.root_index_of(next) else {
            return false;
        };
        self.remove_root_child_preserving_caret(index, self.caret)
    }

    fn insert_empty_paragraph_after_root_index(&mut self, index: usize) -> bool {
        let parent = self.doc.root();
        if index >= self.doc.children(parent).len() {
            return false;
        }
        let next = Obj::paragraph(vec![Span::plain("")]);
        let next_id = next.id;
        let mut edit = Edit::new();
        edit.push(Op::InsertChild {
            parent,
            index: index + 1,
            obj: next,
        });
        self.apply(edit);
        self.caret = ObjPos::start_of(next_id);
        self.anchor = None;
        true
    }

    fn newline_after_selected_non_text_blocks(&mut self) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        let Some((from_idx, to_idx)) = self.whole_block_span_for_range(range) else {
            return false;
        };
        let children = self.doc.children(self.doc.root());
        if !children[from_idx..=to_idx]
            .iter()
            .any(|&id| !self.doc.get(id).kind.is_text_bearing())
        {
            return false;
        }
        self.insert_empty_paragraph_after_root_index(to_idx)
    }

    /// Insert the root blocks from `fragment` at the caret. This is the
    /// structured paste path: callers parse Markdown into a typed `Doc`, and
    /// the editor inserts its blocks without flattening them into plain text.
    pub fn insert_doc_blocks(&mut self, fragment: Doc) -> bool {
        let ids = fragment.children(fragment.root()).to_vec();
        if ids.is_empty() {
            return false;
        }

        let parent = self.doc.root();
        let mut edit = Edit::new();
        let selected_block_insert_index = if let Some(range) = self.selection() {
            if let Some((from_idx, to_idx)) = self.whole_block_span_for_range(range) {
                for idx in (from_idx..=to_idx).rev() {
                    edit.push(Op::RemoveChild { parent, index: idx });
                }
                self.anchor = None;
                Some(from_idx)
            } else {
                self.delete_range(range);
                None
            }
        } else {
            None
        };

        let blocks: Vec<Obj> = ids
            .iter()
            .map(|&id| {
                let mut obj = fragment.get(id).clone();
                obj.parent = parent;
                // Current root blocks are flat; nested children need a future
                // recursive structural op before they can be pasted safely.
                obj.children.clear();
                obj
            })
            .collect();
        let Some(first_id) = blocks.first().map(|obj| obj.id) else {
            return false;
        };
        let last_id = blocks.last().map(|obj| obj.id).unwrap_or(first_id);

        let insert_index;
        let mut after_obj = None;

        if let Some(index) = selected_block_insert_index {
            insert_index = index;
        } else if let Some(current_index) = self.root_index_of(self.caret.obj) {
            let obj = self.doc.get(self.caret.obj);
            if !obj.kind.is_text_bearing() {
                insert_index = current_index + usize::from(self.caret.offset > 0);
                after_obj = None;
            } else {
                let len = obj.text_len();
                let full = obj.text();
                let after_byte = char_index_to_byte(&full, self.caret.offset);
                let after_text = full[after_byte..].to_string();
                let empty_paragraph = obj.kind == ObjKind::Paragraph && len == 0;

                if empty_paragraph {
                    edit.push(Op::RemoveChild {
                        parent,
                        index: current_index,
                    });
                    insert_index = current_index;
                } else if self.caret.offset == 0 {
                    insert_index = current_index;
                } else {
                    if self.caret.offset < len {
                        edit.push(Op::DeleteText {
                            range: ObjRange {
                                from: self.caret,
                                to: ObjPos {
                                    obj: self.caret.obj,
                                    offset: len,
                                },
                            },
                        });
                        after_obj = Self::continuation_object(obj, after_text);
                    }
                    insert_index = current_index + 1;
                }
            }
        } else {
            insert_index = self.doc.children(parent).len();
        }

        for (offset, obj) in blocks.into_iter().enumerate() {
            edit.push(Op::InsertChild {
                parent,
                index: insert_index + offset,
                obj,
            });
        }
        if let Some(obj) = after_obj {
            edit.push(Op::InsertChild {
                parent,
                index: insert_index + ids.len(),
                obj,
            });
        }
        self.apply(edit);
        self.caret = self.block_end_pos(last_id);
        self.anchor = None;
        true
    }

    fn join_with_previous_text_object(&mut self) -> bool {
        let Some(prev_id) = self.previous_text_object(self.caret.obj) else {
            return false;
        };
        let Some(cur_idx) = self.root_index_of(self.caret.obj) else {
            return false;
        };
        let prev_len = self.doc.get(prev_id).text_len();
        let current_text = self.doc.get(self.caret.obj).text();
        let parent = self.doc.get(self.caret.obj).parent;
        let mut edit = Edit::new();
        if !current_text.is_empty() {
            edit.push(Op::InsertText {
                at: ObjPos {
                    obj: prev_id,
                    offset: prev_len,
                },
                text: current_text,
            });
        }
        edit.push(Op::RemoveChild {
            parent,
            index: cur_idx,
        });
        self.apply(edit);
        self.caret = ObjPos {
            obj: prev_id,
            offset: prev_len,
        };
        self.anchor = None;
        true
    }

    fn join_with_next_text_object(&mut self) -> bool {
        let Some(next_id) = self.next_text_object(self.caret.obj) else {
            return false;
        };
        let Some(next_idx) = self.root_index_of(next_id) else {
            return false;
        };
        let at = self.caret;
        let next_text = self.doc.get(next_id).text();
        let parent = self.doc.get(next_id).parent;
        let mut edit = Edit::new();
        if !next_text.is_empty() {
            edit.push(Op::InsertText {
                at,
                text: next_text,
            });
        }
        edit.push(Op::RemoveChild {
            parent,
            index: next_idx,
        });
        self.apply(edit);
        self.caret = at;
        self.anchor = None;
        true
    }

    fn move_root_span_to_index(&mut self, start: usize, end: usize, target_index: usize) -> bool {
        let parent = self.doc.root();
        let children = self.doc.children(parent);
        if start > end || end >= children.len() {
            return false;
        }
        let span_len = end - start + 1;
        let remaining_len = children.len() - span_len;
        if target_index > remaining_len {
            return false;
        }
        if target_index == start {
            return false;
        }
        let objs: Vec<Obj> = children[start..=end]
            .iter()
            .map(|&id| self.doc.get(id).clone())
            .collect();
        let mut edit = Edit::new();
        for index in (start..=end).rev() {
            edit.push(Op::RemoveChild { parent, index });
        }
        for (offset, obj) in objs.into_iter().enumerate() {
            edit.push(Op::InsertChild {
                parent,
                index: target_index + offset,
                obj,
            });
        }
        self.apply(edit);
        true
    }

    fn move_root_child(&mut self, obj: ObjId, target_index: usize) -> bool {
        let parent = self.doc.root();
        let Some(from_index) = self.root_index_of(obj) else {
            return false;
        };
        if from_index == target_index || target_index >= self.doc.children(parent).len() {
            return false;
        }
        let obj = self.doc.get(obj).clone();
        let mut edit = Edit::new();
        edit.push(Op::RemoveChild {
            parent,
            index: from_index,
        });
        edit.push(Op::InsertChild {
            parent,
            index: target_index,
            obj,
        });
        self.apply(edit);
        true
    }

    /// Move the block containing the caret one slot earlier in the page.
    /// The block keeps its stable [`ObjId`], so caret/selection anchors remain
    /// attached to the same object while the root child order changes.
    pub fn move_current_block_up(&mut self) -> bool {
        let Some((start, end)) = self.active_root_span() else {
            return false;
        };
        if start == 0 {
            return false;
        }
        self.move_root_span_to_index(start, end, start - 1)
    }

    /// Move the block containing the caret one slot later in the page.
    pub fn move_current_block_down(&mut self) -> bool {
        let Some((start, end)) = self.active_root_span() else {
            return false;
        };
        let len = self.doc.children(self.doc.root()).len();
        if end + 1 >= len {
            return false;
        }
        self.move_root_span_to_index(start, end, start + 1)
    }

    /// Move `obj` to `target_index` among the page root's children. The
    /// target index is the final index after the move; the object's id and
    /// payload are preserved.
    pub fn move_block_to_index(&mut self, obj: ObjId, target_index: usize) -> bool {
        self.move_root_child(obj, target_index)
    }

    /// Move `obj` before/after `target` among root children. This is the
    /// drag-and-drop form: callers describe the visible drop target, and the
    /// editor accounts for the source block's removal when computing the final
    /// insertion index.
    pub fn move_block_to_drop_target(&mut self, obj: ObjId, target: ObjId, after: bool) -> bool {
        let Some(from_index) = self.root_index_of(obj) else {
            return false;
        };
        let Some(target_index) = self.root_index_of(target) else {
            return false;
        };
        if from_index == target_index {
            return false;
        }
        let final_index = match (after, from_index < target_index) {
            (false, true) => target_index.saturating_sub(1),
            (false, false) => target_index,
            (true, true) => target_index,
            (true, false) => target_index + 1,
        };
        self.move_root_child(obj, final_index)
    }

    pub fn toggle_task_checked(&mut self, obj: ObjId) -> bool {
        let data = match &self.doc.get(obj).data {
            ObjData::TaskItem { spans, checked } => ObjData::TaskItem {
                spans: spans.clone(),
                checked: !checked,
            },
            _ => return false,
        };
        let mut edit = Edit::new();
        edit.push(Op::ReplaceData { obj, data });
        self.apply(edit);
        true
    }

    /// Select every root block between `a` and `b`, inclusive. The selection
    /// anchors at the first block's start and lands at the last block's end,
    /// so follow-up block actions operate on the full contiguous span.
    pub fn select_blocks_between(&mut self, a: ObjId, b: ObjId) -> bool {
        let Some(ai) = self.root_index_of(a) else {
            return false;
        };
        let Some(bi) = self.root_index_of(b) else {
            return false;
        };
        let children = self.doc.children(self.doc.root());
        let from = children[ai.min(bi)];
        let to = children[ai.max(bi)];
        self.anchor = Some(ObjPos::start_of(from));
        self.caret = self.block_end_pos(to);
        true
    }

    fn mark_ranges_for_range(&self, range: ObjRange) -> Vec<ObjRange> {
        if range.from == range.to {
            return Vec::new();
        }
        let (from, to) = if self.pos_le(range.from, range.to) {
            (range.from, range.to)
        } else {
            (range.to, range.from)
        };
        let (Some(from_idx), Some(to_idx)) =
            (self.root_index_of(from.obj), self.root_index_of(to.obj))
        else {
            return Vec::new();
        };

        let mut ranges = Vec::new();
        for &id in &self.doc.children(self.doc.root())[from_idx..=to_idx] {
            let obj = self.doc.get(id);
            if !obj.kind.is_text_bearing() {
                continue;
            }
            let start = if id == from.obj { from.offset } else { 0 };
            let end = if id == to.obj {
                to.offset
            } else {
                obj.text_len()
            };
            if start < end {
                ranges.push(ObjRange {
                    from: ObjPos {
                        obj: id,
                        offset: start,
                    },
                    to: ObjPos {
                        obj: id,
                        offset: end,
                    },
                });
            }
        }
        ranges
    }

    /// Apply `mark` to every span in `range` (the object-space analogue of
    /// selecting text and pressing Ctrl+B). Spans already carrying `mark`
    /// are left as-is (no duplicates). The caret and selection are
    /// preserved so the user can immediately toggle another mark or move on.
    /// No-op if the range is collapsed or has no span-backed text.
    pub fn set_mark(&mut self, range: ObjRange, mark: Mark) -> bool {
        let mut edit = Edit::new();
        for range in self.mark_ranges_for_range(range) {
            let mut new_spans = self.doc.spans_in_range(range);
            if new_spans.is_empty() {
                continue;
            }
            for span in &mut new_spans {
                if !span.marks.0.iter().any(|m| m == &mark) {
                    span.marks.push(mark.clone());
                }
            }
            merge_adjacent_equal(&mut new_spans);
            edit.push(Op::ReplaceSpans {
                range,
                spans: new_spans,
            });
        }
        if edit.is_empty() {
            return false;
        }
        self.apply(edit);
        // Selection survives a mark toggle.
        true
    }

    /// Toggle `mark` on every span in `range`: if all spans already carry
    /// it, remove it from each; otherwise add it to those that lack it.
    /// This is the Ctrl+B / Ctrl+I affordance — the same key either adds
    /// or removes the mark depending on whether the selection is already
    /// marked.
    pub fn toggle_mark(&mut self, range: ObjRange, mark: Mark) -> bool {
        let mut jobs = Vec::new();
        for range in self.mark_ranges_for_range(range) {
            let spans = self.doc.spans_in_range(range);
            if !spans.is_empty() {
                jobs.push((range, spans));
            }
        }
        if jobs.is_empty() {
            return false;
        }
        let all_have = jobs
            .iter()
            .flat_map(|(_, spans)| spans)
            .all(|s| s.marks.0.iter().any(|m| m == &mark));

        let mut edit = Edit::new();
        for (range, mut new_spans) in jobs {
            for span in &mut new_spans {
                if all_have {
                    span.marks.0.retain(|m| m != &mark);
                } else if !span.marks.0.iter().any(|m| m == &mark) {
                    span.marks.push(mark.clone());
                }
            }
            merge_adjacent_equal(&mut new_spans);
            edit.push(Op::ReplaceSpans {
                range,
                spans: new_spans,
            });
        }
        self.apply(edit);
        true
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
    fn insert_into_empty_doc_creates_first_paragraph() {
        // A brand-new note parses to an empty Page root with no children.
        // Typing the first character must materialize a paragraph and
        // place the text there — not silently no-op on the root.
        let mut e = Editor::new(Doc::new());
        assert_eq!(e.caret().obj, e.doc().root(), "precondition: empty doc");
        e.insert_text("h");
        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 1, "first paragraph materialized");
        let para = kids[0];
        assert_eq!(
            e.doc().get(para).kind,
            crate::ObjKind::Paragraph,
            "first child is a paragraph"
        );
        assert_eq!(e.doc().get(para).text(), "h");
        assert_eq!(e.caret().obj, para, "caret moved into the paragraph");
        assert_eq!(e.caret().offset, 1);

        // Subsequent typing appends normally (no second paragraph).
        e.insert_text("i");
        assert_eq!(e.doc().children(e.doc().root()).len(), 1);
        assert_eq!(e.doc().get(para).text(), "hi");
        assert_eq!(e.caret().offset, 2);
    }

    #[test]
    fn insert_marker_into_empty_doc_transforms_to_heading() {
        // The materialized paragraph still flows through prefix-transform,
        // so "# " turns it into a heading — the WYSIWYG contract holds for
        // the very first keystrokes of a note.
        let mut e = Editor::new(Doc::new());
        e.insert_text("# ");
        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 1);
        assert_eq!(e.doc().get(kids[0]).kind, crate::ObjKind::Heading);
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
    fn inline_marks_apply_to_quote_and_task_text() {
        let mut doc = Doc::new();
        let quote = doc.push_child(doc.root(), Obj::blockquote(vec![Span::plain("quoted")]));
        let task = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("todo")], false));
        let mut e = Editor::new(doc);

        e.toggle_mark(
            ObjRange {
                from: ObjPos {
                    obj: quote,
                    offset: 0,
                },
                to: ObjPos {
                    obj: quote,
                    offset: 6,
                },
            },
            Mark::Bold,
        );
        e.toggle_mark(
            ObjRange {
                from: ObjPos {
                    obj: task,
                    offset: 0,
                },
                to: ObjPos {
                    obj: task,
                    offset: 4,
                },
            },
            Mark::Italic,
        );

        match &e.doc().get(quote).data {
            crate::ObjData::Blockquote { spans } => assert!(spans[0].marks.is_bold()),
            other => panic!("expected quote, got {other:?}"),
        }
        match &e.doc().get(task).data {
            crate::ObjData::TaskItem { spans, .. } => {
                assert!(spans[0].marks.0.iter().any(|m| matches!(m, Mark::Italic)));
            }
            other => panic!("expected task, got {other:?}"),
        }
    }

    #[test]
    fn inline_marks_do_not_create_empty_history_for_code_blocks() {
        let mut doc = Doc::new();
        let code = doc.push_child(doc.root(), Obj::code(None, "let x = 1;".into()));
        let mut e = Editor::new(doc);

        e.toggle_mark(
            ObjRange {
                from: ObjPos {
                    obj: code,
                    offset: 0,
                },
                to: ObjPos {
                    obj: code,
                    offset: 3,
                },
            },
            Mark::Bold,
        );

        assert!(!e.can_undo());
        assert_eq!(e.doc().get(code).text(), "let x = 1;");
    }

    #[test]
    fn toggle_mark_spans_multiple_blocks_as_one_edit() {
        let mut doc = Doc::new();
        let para = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("alpha")]));
        let quote = doc.push_child(doc.root(), Obj::blockquote(vec![Span::plain("quoted")]));
        let task = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("todo")], false));
        let range = ObjRange {
            from: ObjPos {
                obj: para,
                offset: 2,
            },
            to: ObjPos {
                obj: task,
                offset: 2,
            },
        };
        let mut e = Editor::new(doc);

        assert!(e.toggle_mark(range, Mark::Bold));

        match &e.doc().get(para).data {
            crate::ObjData::Paragraph { spans } => {
                assert_eq!(spans[0].text, "al");
                assert!(!spans[0].marks.is_bold());
                assert_eq!(spans[1].text, "pha");
                assert!(spans[1].marks.is_bold());
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
        match &e.doc().get(quote).data {
            crate::ObjData::Blockquote { spans } => assert!(spans[0].marks.is_bold()),
            other => panic!("expected quote, got {other:?}"),
        }
        match &e.doc().get(task).data {
            crate::ObjData::TaskItem { spans, .. } => {
                assert_eq!(spans[0].text, "to");
                assert!(spans[0].marks.is_bold());
                assert_eq!(spans[1].text, "do");
                assert!(!spans[1].marks.is_bold());
            }
            other => panic!("expected task, got {other:?}"),
        }

        assert!(e.undo());
        for id in [para, quote, task] {
            match &e.doc().get(id).data {
                crate::ObjData::Paragraph { spans }
                | crate::ObjData::Blockquote { spans }
                | crate::ObjData::TaskItem { spans, .. } => {
                    assert!(spans.iter().all(|s| !s.marks.is_bold()));
                }
                other => panic!("expected span-backed block, got {other:?}"),
            }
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

    #[test]
    fn move_right_crosses_block_boundary_like_continuous_text() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(a)));

        e.move_right();

        assert_eq!(e.caret(), ObjPos::start_of(b));
    }

    #[test]
    fn arrow_keys_traverse_non_text_blocks_as_atomic_positions() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(before)));

        e.move_right();
        assert_eq!(e.caret(), ObjPos::start_of(rule));

        e.move_right();
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: rule,
                offset: 1
            }
        );

        e.move_right();
        assert_eq!(e.caret(), ObjPos::start_of(after));

        e.move_left();
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: rule,
                offset: 1
            }
        );

        e.move_left();
        assert_eq!(e.caret(), ObjPos::start_of(rule));

        e.move_left();
        assert_eq!(e.caret(), ObjPos::end_of(e.doc().get(before)));
    }

    #[test]
    fn shift_arrow_selection_can_span_non_text_blocks() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("a")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("b")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(before)));

        e.move_right_extending();
        e.move_right_extending();

        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::end_of(e.doc().get(before)),
                to: ObjPos {
                    obj: rule,
                    offset: 1
                },
            })
        );

        e.move_right_extending();
        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::end_of(e.doc().get(before)),
                to: ObjPos::start_of(after),
            })
        );
    }

    #[test]
    fn plain_arrow_collapses_selection_to_edge() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(rule, after));

        e.move_left();
        assert_eq!(e.caret(), ObjPos::start_of(rule));
        assert_eq!(e.selection(), None);

        assert!(e.select_blocks_between(before, rule));
        e.move_right();
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: rule,
                offset: 1
            }
        );
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn backspace_at_start_joins_with_previous_text_block() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(b));

        assert!(e.backspace());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids, &[a]);
        assert_eq!(e.doc().get(a).text(), "onetwo");
        assert_eq!(e.caret(), ObjPos { obj: a, offset: 3 });
    }

    #[test]
    fn move_current_block_down_reorders_root_children_without_changing_id() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: b, offset: 1 });

        assert!(e.move_current_block_down());

        assert_eq!(e.doc().children(e.doc().root()), &[a, c, b]);
        assert_eq!(e.caret(), ObjPos { obj: b, offset: 1 });
        assert_eq!(e.doc().get(b).text(), "two");
    }

    #[test]
    fn move_current_block_up_undo_restores_original_order() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: c, offset: 2 });

        assert!(e.move_current_block_up());
        assert_eq!(e.doc().children(e.doc().root()), &[a, c, b]);

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[a, b, c]);
        assert_eq!(e.caret(), ObjPos { obj: c, offset: 2 });
    }

    #[test]
    fn move_selected_block_range_down_preserves_order_and_selection() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let d = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("four")]));
        let mut e = Editor::new(doc);
        e.select_range(ObjPos::start_of(b), ObjPos::end_of(e.doc().get(c)));

        assert!(e.move_current_block_down());

        assert_eq!(e.doc().children(e.doc().root()), &[a, d, b, c]);
        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::start_of(b),
                to: ObjPos::end_of(e.doc().get(c)),
            })
        );
    }

    #[test]
    fn select_blocks_between_selects_full_contiguous_range() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let mut e = Editor::new(doc);

        assert!(e.select_blocks_between(c, a));

        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::start_of(a),
                to: ObjPos::end_of(e.doc().get(c)),
            })
        );
        assert_eq!(e.active_root_span(), Some((0, 2)));
        assert_eq!(e.doc().get(b).text(), "two");
    }

    #[test]
    fn select_blocks_between_supports_single_non_text_block() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let mut e = Editor::new(doc);

        assert!(e.select_blocks_between(rule, rule));

        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::start_of(rule),
                to: ObjPos {
                    obj: rule,
                    offset: 1
                },
            })
        );
        assert_eq!(e.active_root_span(), Some((1, 1)));

        assert!(e.backspace());
        assert_eq!(e.doc().children(e.doc().root()), &[a, c]);
    }

    #[test]
    fn selected_blocks_doc_contains_only_full_selected_blocks() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::heading(1, vec![Span::plain("Title")]));
        let b = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("done")], true));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("tail")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(a, b));

        let selected = e.selected_blocks_doc().expect("full block selection");

        let kids = selected.children(selected.root());
        assert_eq!(kids.len(), 2);
        assert_eq!(selected.get(kids[0]).kind, ObjKind::Heading);
        assert_eq!(selected.get(kids[1]).kind, ObjKind::TaskItem);
        assert!(!selected.children(selected.root()).contains(&c));

        e.select_range(ObjPos::start_of(a), ObjPos { obj: a, offset: 2 });
        assert!(e.selected_blocks_doc().is_none());
    }

    #[test]
    fn selected_blocks_doc_preserves_non_text_blocks() {
        let mut doc = Doc::new();
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let table = doc.push_child(
            doc.root(),
            Obj::table(
                vec![crate::Align::None, crate::Align::Right],
                vec![vec![Span::plain("Name")], vec![Span::plain("Status")]],
                vec![vec![vec![Span::plain("wisp")], vec![Span::plain("ok")]]],
            ),
        );
        let image = doc.push_child(doc.root(), Obj::image("alt".into(), "media/a.png".into()));
        let tail = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("tail")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(rule, image));

        let selected = e
            .selected_blocks_doc()
            .expect("full non-text block selection");

        let kids = selected.children(selected.root());
        assert_eq!(kids.len(), 3);
        assert_eq!(kids[0], rule);
        assert_eq!(kids[1], table);
        assert_eq!(kids[2], image);
        assert_eq!(selected.get(rule).kind, ObjKind::ThematicBreak);
        assert_eq!(selected.get(table).kind, ObjKind::Table);
        assert_eq!(selected.get(image).kind, ObjKind::Image);
        assert!(!selected.children(selected.root()).contains(&tail));
    }

    #[test]
    fn select_all_includes_non_text_edge_blocks() {
        let mut doc = Doc::new();
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let p = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("body")]));
        let image = doc.push_child(doc.root(), Obj::image("alt".into(), "media/a.png".into()));
        let mut e = Editor::new(doc);

        e.select_all();

        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::start_of(rule),
                to: ObjPos {
                    obj: image,
                    offset: 1
                },
            })
        );
        assert_eq!(e.active_root_span(), Some((0, 2)));
        assert_eq!(e.doc().get(p).text(), "body");
    }

    #[test]
    fn insert_doc_blocks_replaces_empty_paragraph_with_typed_blocks() {
        let mut doc = Doc::new();
        let empty = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("")]));
        let mut fragment = Doc::new();
        let h = fragment.push_child(fragment.root(), Obj::heading(1, vec![Span::plain("Title")]));
        let t = fragment.push_child(
            fragment.root(),
            Obj::task_item(vec![Span::plain("done")], true),
        );
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(empty));

        assert!(e.insert_doc_blocks(fragment));

        assert_eq!(e.doc().children(e.doc().root()), &[h, t]);
        assert_eq!(e.doc().get(h).kind, ObjKind::Heading);
        assert_eq!(e.doc().get(t).kind, ObjKind::TaskItem);
        assert_eq!(e.caret(), ObjPos::end_of(e.doc().get(t)));
    }

    #[test]
    fn insert_doc_blocks_splits_current_text_block() {
        let mut doc = Doc::new();
        let p = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("beforeafter")]));
        let mut fragment = Doc::new();
        let code = fragment.push_child(
            fragment.root(),
            Obj::code(Some("rust".into()), "fn x() {}".into()),
        );
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: p, offset: 6 });

        assert!(e.insert_doc_blocks(fragment));

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 3);
        assert_eq!(kids[0], p);
        assert_eq!(kids[1], code);
        assert_eq!(e.doc().get(kids[0]).text(), "before");
        assert_eq!(e.doc().get(kids[1]).kind, ObjKind::Code);
        assert_eq!(e.doc().get(kids[2]).text(), "after");
    }

    #[test]
    fn insert_doc_blocks_replaces_selected_non_text_block() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut fragment = Doc::new();
        let table = fragment.push_child(
            fragment.root(),
            Obj::table(
                vec![crate::Align::Left],
                vec![vec![Span::plain("Name")]],
                vec![vec![vec![Span::plain("wisp")]]],
            ),
        );
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(rule, rule));

        assert!(e.insert_doc_blocks(fragment));

        assert_eq!(e.doc().children(e.doc().root()), &[before, table, after]);
        assert_eq!(e.doc().get(table).kind, ObjKind::Table);
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: table,
                offset: 1
            }
        );

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[before, rule, after]);
    }

    #[test]
    fn insert_doc_blocks_at_atomic_caret_uses_before_after_offset() {
        let mut doc = Doc::new();
        let first = doc.push_child(doc.root(), Obj::image("one".into(), "media/one.png".into()));
        let mut fragment = Doc::new();
        let second = fragment.push_child(
            fragment.root(),
            Obj::image("two".into(), "media/two.png".into()),
        );
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: first,
            offset: 1,
        });

        assert!(e.insert_doc_blocks(fragment));

        assert_eq!(e.doc().children(e.doc().root()), &[first, second]);
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: second,
                offset: 1
            }
        );
    }

    #[test]
    fn typing_after_atomic_block_creates_following_paragraph() {
        let mut doc = Doc::new();
        let image = doc.push_child(doc.root(), Obj::image("alt".into(), "media/a.png".into()));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: image,
            offset: 1,
        });

        e.insert("caption");

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0], image);
        assert_eq!(e.doc().get(kids[1]).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(kids[1]).text(), "caption");
    }

    #[test]
    fn insert_doc_blocks_is_one_undo_step() {
        let mut doc = Doc::new();
        let p = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("body")]));
        let mut fragment = Doc::new();
        fragment.push_child(fragment.root(), Obj::heading(2, vec![Span::plain("Title")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(p)));

        assert!(e.insert_doc_blocks(fragment));
        assert_eq!(e.doc().children(e.doc().root()).len(), 2);

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[p]);
        assert_eq!(e.doc().get(p).text(), "body");
    }

    #[test]
    fn backspace_on_single_selected_block_removes_the_block() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(b, b));

        assert!(e.backspace());

        assert_eq!(e.doc().children(e.doc().root()), &[a, c]);
        assert_eq!(e.caret(), ObjPos::start_of(c));
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn backspace_on_selected_block_range_removes_all_blocks_and_undo_restores() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let d = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("four")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(b, c));

        assert!(e.backspace());

        assert_eq!(e.doc().children(e.doc().root()), &[a, d]);
        assert_eq!(e.caret(), ObjPos::start_of(d));
        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[a, b, c, d]);
        assert_eq!(e.doc().get(b).text(), "two");
        assert_eq!(e.doc().get(c).text(), "three");
    }

    #[test]
    fn backspace_at_start_removes_adjacent_non_text_block_before_joining_text() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(after));

        assert!(e.backspace());

        assert_eq!(e.doc().children(e.doc().root()), &[before, after]);
        assert_eq!(e.caret(), ObjPos::start_of(after));
        assert_eq!(e.doc().get(before).text(), "before");
        assert_eq!(e.doc().get(after).text(), "after");

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[before, rule, after]);
    }

    #[test]
    fn delete_at_end_removes_adjacent_non_text_block_before_joining_text() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(before)));

        assert!(e.delete_forward());

        assert_eq!(e.doc().children(e.doc().root()), &[before, after]);
        assert_eq!(e.caret(), ObjPos::end_of(e.doc().get(before)));
        assert_eq!(e.doc().get(before).text(), "before");
        assert_eq!(e.doc().get(after).text(), "after");

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[before, rule, after]);
    }

    #[test]
    fn backspace_on_current_non_text_block_removes_that_block() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(rule));

        assert!(e.backspace());

        assert_eq!(e.doc().children(e.doc().root()), &[before, after]);
        assert_eq!(e.caret(), ObjPos::start_of(after));
    }

    #[test]
    fn deleting_all_selected_blocks_leaves_an_empty_paragraph() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(a, b));

        assert!(e.delete_forward());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 1);
        assert_eq!(e.doc().get(kids[0]).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(kids[0]).text(), "");
        assert_eq!(e.caret(), ObjPos::start_of(kids[0]));
    }

    #[test]
    fn move_selected_block_range_up_undo_restores_original_order() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let d = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("four")]));
        let mut e = Editor::new(doc);
        e.select_range(ObjPos::start_of(c), ObjPos::end_of(e.doc().get(d)));

        assert!(e.move_current_block_up());
        assert_eq!(e.doc().children(e.doc().root()), &[a, c, d, b]);

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[a, b, c, d]);
        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::start_of(c),
                to: ObjPos::end_of(e.doc().get(d)),
            })
        );
    }

    #[test]
    fn move_block_to_index_supports_drag_reorder() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let d = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("four")]));
        let mut e = Editor::new(doc);

        assert!(e.move_block_to_index(b, 3));

        assert_eq!(e.doc().children(e.doc().root()), &[a, c, d, b]);
    }

    #[test]
    fn move_block_to_drop_target_accounts_for_source_position() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let c = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("three")]));
        let d = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("four")]));
        let mut e = Editor::new(doc);

        assert!(e.move_block_to_drop_target(b, c, true));
        assert_eq!(e.doc().children(e.doc().root()), &[a, c, b, d]);

        assert!(e.move_block_to_drop_target(d, a, false));
        assert_eq!(e.doc().children(e.doc().root()), &[d, a, c, b]);
    }

    #[test]
    fn move_current_block_stops_at_document_edges() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("one")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("two")]));
        let mut e = Editor::new(doc);

        e.set_caret(ObjPos::start_of(a));
        assert!(!e.move_current_block_up());
        assert_eq!(e.doc().children(e.doc().root()), &[a, b]);

        e.set_caret(ObjPos::start_of(b));
        assert!(!e.move_current_block_down());
        assert_eq!(e.doc().children(e.doc().root()), &[a, b]);
    }

    #[test]
    fn byte_selection_maps_linear_text_back_to_object_space() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("alpha")]));
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("beta")]));
        let mut e = Editor::new(doc);

        e.select_range_bytes(7, 9); // "be" after "alpha\n\n"

        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos { obj: b, offset: 0 },
                to: ObjPos { obj: b, offset: 2 },
            })
        );
        assert_eq!(e.selection_bytes(), Some((7, 9)));
        assert_eq!(e.body(), "alpha\n\nbeta");
        assert_eq!(e.doc().get(a).text(), "alpha");
    }

    #[test]
    fn byte_selection_maps_non_text_block_as_atomic_range() {
        let mut doc = Doc::new();
        let a = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("alpha")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let b = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("beta")]));
        let mut e = Editor::new(doc);

        e.select_range_bytes(7, 10); // "alpha\n\n---"

        assert_eq!(
            e.selection(),
            Some(ObjRange {
                from: ObjPos::start_of(rule),
                to: ObjPos {
                    obj: rule,
                    offset: 1,
                },
            })
        );
        assert_eq!(e.selection_bytes(), Some((7, 10)));
        assert_eq!(e.body(), "alpha\n\n---\n\nbeta");
        assert_eq!(e.doc().get(a).text(), "alpha");
        assert_eq!(e.doc().get(b).text(), "beta");
    }

    #[test]
    fn code_object_body_is_editable_text() {
        let mut doc = Doc::new();
        let code = doc.push_child(
            doc.root(),
            Obj::code(Some("rust".into()), "fn a() {}".into()),
        );
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: code,
            offset: 5,
        });

        e.insert_text("main");

        assert_eq!(e.doc().get(code).text(), "fn a(main) {}");
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: code,
                offset: 9
            }
        );
    }

    #[test]
    fn enter_inside_code_inserts_newline_in_same_object() {
        let mut doc = Doc::new();
        let code = doc.push_child(doc.root(), Obj::code(None, "let a;let b;".into()));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: code,
            offset: 6,
        });

        assert!(e.newline());

        assert_eq!(e.doc().children(e.doc().root()), &[code]);
        assert_eq!(e.doc().get(code).text(), "let a;\nlet b;");
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: code,
                offset: 7
            }
        );
    }

    #[test]
    fn enter_on_selected_non_text_block_inserts_paragraph_after_it() {
        let mut doc = Doc::new();
        let before = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("before")]));
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let after = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("after")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(rule, rule));

        assert!(e.newline());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 4);
        assert_eq!(kids[0], before);
        assert_eq!(kids[1], rule);
        let inserted = kids[2];
        assert_eq!(kids[3], after);
        assert_eq!(e.doc().get(rule).kind, ObjKind::ThematicBreak);
        assert_eq!(e.doc().get(inserted).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(inserted).text(), "");
        assert_eq!(e.caret(), ObjPos::start_of(inserted));
        assert_eq!(e.selection(), None);

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[before, rule, after]);
    }

    #[test]
    fn enter_on_selected_range_with_non_text_block_inserts_after_selection() {
        let mut doc = Doc::new();
        let first = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("first")]));
        let table = doc.push_child(
            doc.root(),
            Obj::table(
                vec![crate::Align::None],
                vec![vec![Span::plain("Name")]],
                vec![vec![vec![Span::plain("wisp")]]],
            ),
        );
        let last = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("last")]));
        let mut e = Editor::new(doc);
        assert!(e.select_blocks_between(first, table));

        assert!(e.newline());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 4);
        assert_eq!(kids[0], first);
        assert_eq!(kids[1], table);
        let inserted = kids[2];
        assert_eq!(kids[3], last);
        assert_eq!(e.doc().get(inserted).kind, ObjKind::Paragraph);
        assert_eq!(e.caret(), ObjPos::start_of(inserted));
    }

    #[test]
    fn soft_break_inserts_newline_inside_current_text_object() {
        let mut doc = Doc::new();
        let para = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("firstsecond")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: para,
            offset: 5,
        });

        assert!(e.soft_break());

        assert_eq!(e.doc().children(e.doc().root()), &[para]);
        assert_eq!(e.doc().get(para).text(), "first\nsecond");
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: para,
                offset: 6
            }
        );
    }

    #[test]
    fn ctrl_enter_exits_code_block_to_following_paragraph() {
        let mut doc = Doc::new();
        let code = doc.push_child(
            doc.root(),
            Obj::code(Some("rust".into()), "fn main() {}".into()),
        );
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos {
            obj: code,
            offset: 2,
        });

        assert!(e.exit_code_block());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0], code);
        let next = kids[1];
        assert_eq!(e.doc().get(next).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(next).text(), "");
        assert_eq!(e.caret(), ObjPos::start_of(next));

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[code]);
    }

    #[test]
    fn exit_code_block_is_noop_outside_code() {
        let mut e = ed_on_para("plain");

        assert!(!e.exit_code_block());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 1);
        assert_eq!(e.doc().get(kids[0]).text(), "plain");
    }

    #[test]
    fn markdown_heading_prefix_turns_paragraph_into_heading_in_place() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(Vec::new()));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));

        e.insert_text("# ");

        assert_eq!(e.caret(), ObjPos { obj: id, offset: 0 });
        assert_eq!(e.doc().get(id).kind, ObjKind::Heading);
        match &e.doc().get(id).data {
            ObjData::Heading { level, spans } => {
                assert_eq!(*level, 1);
                assert_eq!(spans[0].text, "");
            }
            other => panic!("expected heading, got {other:?}"),
        }
    }

    #[test]
    fn markdown_task_prefix_turns_paragraph_into_task_in_place() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(Vec::new()));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));

        e.insert_text("- [x] ");

        assert_eq!(e.doc().get(id).kind, ObjKind::TaskItem);
        match &e.doc().get(id).data {
            ObjData::TaskItem { checked, spans } => {
                assert!(*checked);
                assert_eq!(spans[0].text, "");
            }
            other => panic!("expected task, got {other:?}"),
        }
    }

    #[test]
    fn toggle_task_checked_is_undoable() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("done")], false));
        let mut e = Editor::new(doc);

        assert!(e.toggle_task_checked(id));

        match &e.doc().get(id).data {
            ObjData::TaskItem { checked, .. } => assert!(*checked),
            other => panic!("expected task item, got {other:?}"),
        }

        assert!(e.undo());
        match &e.doc().get(id).data {
            ObjData::TaskItem { checked, .. } => assert!(!*checked),
            other => panic!("expected task item, got {other:?}"),
        }
    }

    #[test]
    fn markdown_quote_prefix_turns_paragraph_into_blockquote_in_place() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(Vec::new()));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));

        e.insert_text("> ");

        assert_eq!(e.doc().get(id).kind, ObjKind::Blockquote);
        assert_eq!(e.caret(), ObjPos { obj: id, offset: 0 });
    }

    #[test]
    fn enter_after_thematic_break_marker_creates_rule_and_following_paragraph() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("---")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(id)));

        assert!(e.newline());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0], id);
        assert_eq!(e.doc().get(id).kind, ObjKind::ThematicBreak);
        assert_eq!(e.doc().get(kids[1]).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(kids[1]).text(), "");
        assert_eq!(e.caret(), ObjPos::start_of(kids[1]));

        assert!(e.undo());
        assert_eq!(e.doc().children(e.doc().root()), &[id]);
        assert_eq!(e.doc().get(id).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(id).text(), "---");
    }

    #[test]
    fn thematic_break_marker_only_transforms_at_end_of_paragraph() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("---after")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos { obj: id, offset: 3 });

        assert!(e.newline());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        assert_eq!(e.doc().get(kids[0]).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(kids[0]).text(), "---");
        assert_eq!(e.doc().get(kids[1]).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(kids[1]).text(), "after");
    }

    #[test]
    fn markdown_prefix_transform_undoes_as_one_edit() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(Vec::new()));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));

        e.insert_text("# ");

        assert_eq!(e.doc().get(id).kind, ObjKind::Heading);
        assert!(e.undo());
        assert_eq!(e.doc().get(id).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(id).text(), "");
        assert!(!e.can_undo());
    }

    #[test]
    fn enter_continues_task_item_as_unchecked_task() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("done")], true));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(id)));

        assert!(e.newline());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        let next = kids[1];
        assert_eq!(e.doc().get(next).kind, ObjKind::TaskItem);
        match &e.doc().get(next).data {
            ObjData::TaskItem { checked, spans } => {
                assert!(!checked);
                assert_eq!(spans[0].text, "");
            }
            other => panic!("expected task, got {other:?}"),
        }
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: next,
                offset: 0
            }
        );
    }

    #[test]
    fn enter_continues_blockquote() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::blockquote(vec![Span::plain("quoted")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(id)));

        assert!(e.newline());

        let kids = e.doc().children(e.doc().root());
        assert_eq!(kids.len(), 2);
        let next = kids[1];
        assert_eq!(e.doc().get(next).kind, ObjKind::Blockquote);
        assert_eq!(e.doc().get(next).text(), "");
        assert_eq!(
            e.caret(),
            ObjPos {
                obj: next,
                offset: 0
            }
        );
    }

    #[test]
    fn enter_on_empty_list_block_exits_to_paragraph_in_place() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::bullet(vec![Span::plain("")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));

        assert!(e.newline());

        assert_eq!(e.doc().children(e.doc().root()), &[id]);
        assert_eq!(e.doc().get(id).kind, ObjKind::Paragraph);
        assert_eq!(e.caret(), ObjPos { obj: id, offset: 0 });
    }

    #[test]
    fn backspace_at_start_unstyles_block_before_joining() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::heading(2, vec![Span::plain("Title")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::start_of(id));

        assert!(e.backspace());

        assert_eq!(e.doc().get(id).kind, ObjKind::Paragraph);
        assert_eq!(e.doc().get(id).text(), "Title");
        assert_eq!(e.caret(), ObjPos { obj: id, offset: 0 });
    }

    #[test]
    fn enter_after_code_fence_turns_paragraph_into_code_block_in_place() {
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("```rust")]));
        let mut e = Editor::new(doc);
        e.set_caret(ObjPos::end_of(e.doc().get(id)));

        assert!(e.newline());

        assert_eq!(e.doc().children(e.doc().root()), &[id]);
        assert_eq!(e.doc().get(id).kind, ObjKind::Code);
        match &e.doc().get(id).data {
            ObjData::Code { lang, body } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert_eq!(body, "");
            }
            other => panic!("expected code, got {other:?}"),
        }
        assert_eq!(e.caret(), ObjPos { obj: id, offset: 0 });
    }
}

impl Editor {
    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }
    pub fn move_left(&mut self) {
        if let Some(range) = self.selection() {
            self.caret = range.from;
        } else if let Some(pos) = self.previous_position(self.caret) {
            self.caret = pos;
        }
        self.anchor = None;
    }
    pub fn move_right(&mut self) {
        if let Some(range) = self.selection() {
            self.caret = range.to;
        } else if let Some(pos) = self.next_position(self.caret) {
            self.caret = pos;
        }
        self.anchor = None;
    }
    pub fn move_down(&mut self) {
        if let Some(next) = self.next_text_object(self.caret.obj) {
            let offset = self.caret.offset.min(self.doc.get(next).text_len());
            self.caret = ObjPos { obj: next, offset };
        }
        self.anchor = None;
    }
    pub fn move_up(&mut self) {
        if let Some(prev) = self.previous_text_object(self.caret.obj) {
            let offset = self.caret.offset.min(self.doc.get(prev).text_len());
            self.caret = ObjPos { obj: prev, offset };
        }
        self.anchor = None;
    }
    pub fn move_home(&mut self) {
        self.caret.offset = 0;
        self.anchor = None;
    }
    pub fn move_end(&mut self) {
        self.caret.offset = self.block_end_offset(self.doc.get(self.caret.obj));
        self.anchor = None;
    }
    pub fn move_word_left(&mut self) {
        let byte = self.previous_word_boundary(self.caret_bytes());
        self.set_caret_bytes(byte);
    }
    pub fn move_word_right(&mut self) {
        let byte = self.next_word_boundary(self.caret_bytes());
        self.set_caret_bytes(byte);
    }
    pub fn move_left_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        if let Some(pos) = self.previous_position(self.caret) {
            self.caret = pos;
        }
    }
    pub fn move_right_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        if let Some(pos) = self.next_position(self.caret) {
            self.caret = pos;
        }
    }
    pub fn move_down_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        if let Some(next) = self.next_text_object(self.caret.obj) {
            let offset = self.caret.offset.min(self.doc.get(next).text_len());
            self.caret = ObjPos { obj: next, offset };
        }
    }
    pub fn move_up_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        if let Some(prev) = self.previous_text_object(self.caret.obj) {
            let offset = self.caret.offset.min(self.doc.get(prev).text_len());
            self.caret = ObjPos { obj: prev, offset };
        }
    }
    pub fn move_home_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        self.caret.offset = 0;
    }
    pub fn move_end_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        self.caret.offset = self.block_end_offset(self.doc.get(self.caret.obj));
    }
    pub fn move_word_left_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        let byte = self.previous_word_boundary(self.caret_bytes());
        self.set_caret_extending(self.pos_for_body_byte(byte));
    }
    pub fn move_word_right_extending(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        let byte = self.next_word_boundary(self.caret_bytes());
        self.set_caret_extending(self.pos_for_body_byte(byte));
    }
    pub fn select_all(&mut self) {
        let children = self.doc.children(self.doc.root());
        if let (Some(&first), Some(&last)) = (children.first(), children.last()) {
            self.anchor = Some(ObjPos::start_of(first));
            self.caret = self.block_end_pos(last);
        }
    }
    pub fn select_word_at(&mut self, pos: ObjPos) {
        self.set_caret(pos);
        let body_byte = self.caret_bytes();
        let lo = self.previous_word_boundary(body_byte);
        let hi = self.next_word_boundary(body_byte);
        self.select_range_bytes(lo, hi);
    }
    pub fn select_line_at(&mut self, pos: ObjPos) {
        if self.doc.get(pos.obj).kind.is_text_bearing() {
            self.anchor = Some(ObjPos::start_of(pos.obj));
            self.caret = ObjPos::end_of(self.doc.get(pos.obj));
        }
    }
    pub fn select_range(&mut self, from: ObjPos, to: ObjPos) {
        self.anchor = Some(from);
        self.caret = to;
    }
    pub fn exit_code_block(&mut self) -> bool {
        let obj = self.doc.get(self.caret.obj);
        if obj.kind != ObjKind::Code {
            return false;
        }
        let parent = obj.parent;
        let Some(index_in_parent) = self
            .doc
            .children(parent)
            .iter()
            .position(|&id| id == self.caret.obj)
        else {
            return false;
        };

        let next = Obj::paragraph(vec![Span::plain("")]);
        let next_id = next.id;
        let mut edit = Edit::new();
        edit.push(Op::InsertChild {
            parent,
            index: index_in_parent + 1,
            obj: next,
        });
        self.apply(edit);
        self.caret = ObjPos::start_of(next_id);
        self.anchor = None;
        true
    }
    pub fn newline(&mut self) -> bool {
        if self.newline_after_selected_non_text_blocks() {
            return true;
        }
        if self.doc.get(self.caret.obj).kind == ObjKind::Code {
            self.insert_text("\n");
        } else if !self.doc.get(self.caret.obj).kind.is_text_bearing() {
            let Some(index) = self.root_index_of(self.caret.obj) else {
                return false;
            };
            return self.insert_empty_paragraph_after_root_index(index);
        } else {
            self.split_paragraph();
        }
        true
    }
    pub fn soft_break(&mut self) -> bool {
        self.insert_text("\n");
        true
    }
    pub fn insert(&mut self, text: &str) -> bool {
        self.insert_text(text);
        true
    }
    pub fn delete_word_backward(&mut self) -> bool {
        let hi = self.caret_bytes();
        let lo = self.previous_word_boundary(hi);
        if lo == hi {
            return false;
        }
        self.select_range_bytes(lo, hi);
        self.backspace()
    }
    pub fn delete_word_forward(&mut self) -> bool {
        let lo = self.caret_bytes();
        let hi = self.next_word_boundary(lo);
        if lo == hi {
            return false;
        }
        self.select_range_bytes(lo, hi);
        self.backspace()
    }

    /// Plain, user-visible linear text. This is for clipboard, find, and
    /// counters; Markdown persistence is handled by `wisp-md::serialize_md`.
    pub fn body(&self) -> String {
        self.body_segments().0
    }

    pub fn selection_bytes(&self) -> Option<(usize, usize)> {
        let range = self.selection()?;
        let lo = self.byte_for_pos(range.from);
        let hi = self.byte_for_pos(range.to);
        Some((lo.min(hi), lo.max(hi)))
    }

    pub fn select_range_bytes(&mut self, lo: usize, hi: usize) {
        let from = self.pos_for_body_byte(lo);
        let to = self.pos_for_body_byte(hi);
        self.anchor = Some(from);
        self.caret = to;
    }

    pub fn caret_bytes(&self) -> usize {
        self.byte_for_pos(self.caret)
    }

    fn set_caret_bytes(&mut self, byte: usize) {
        self.caret = self.pos_for_body_byte(byte);
        self.anchor = None;
    }

    fn body_segments(&self) -> (String, Vec<(usize, usize, ObjId, bool)>) {
        let mut out = String::new();
        let mut segments = Vec::new();
        for (i, &id) in self.doc.children(self.doc.root()).iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            let obj = self.doc.get(id);
            let start = out.len();
            let text = match &obj.data {
                crate::ObjData::Heading { .. }
                | crate::ObjData::Paragraph { .. }
                | crate::ObjData::Bullet { .. }
                | crate::ObjData::Blockquote { .. }
                | crate::ObjData::TaskItem { .. } => obj.text(),
                crate::ObjData::Code { body, .. } => body.clone(),
                crate::ObjData::Image { alt, src } => {
                    if alt.is_empty() {
                        src.clone()
                    } else {
                        alt.clone()
                    }
                }
                crate::ObjData::Table { header, rows, .. } => {
                    let mut table = String::new();
                    let row_text = |row: &[Vec<Span>]| {
                        row.iter()
                            .map(|cell| cell.iter().map(|s| s.text.as_str()).collect::<String>())
                            .collect::<Vec<_>>()
                            .join("\t")
                    };
                    table.push_str(&row_text(header));
                    for row in rows {
                        table.push('\n');
                        table.push_str(&row_text(row));
                    }
                    table
                }
                crate::ObjData::ThematicBreak => "---".to_string(),
                crate::ObjData::Page { .. } => String::new(),
            };
            out.push_str(&text);
            let end = out.len();
            segments.push((start, end, id, !obj.kind.is_text_bearing()));
        }
        (out, segments)
    }

    fn byte_for_pos(&self, pos: ObjPos) -> usize {
        let (_body, segments) = self.body_segments();
        for (start, end, id, atomic) in segments {
            if id == pos.obj {
                if atomic {
                    return if pos.offset == 0 { start } else { end };
                }
                let text = self.doc.get(id).text();
                let byte = char_index_to_byte(&text, pos.offset);
                return (start + byte).min(end);
            }
        }
        0
    }

    fn pos_for_body_byte(&self, byte: usize) -> ObjPos {
        let (body, segments) = self.body_segments();
        if segments.is_empty() {
            return ObjPos {
                obj: self.doc.root(),
                offset: 0,
            };
        }
        let b = byte.min(body.len());
        for (start, end, id, atomic) in &segments {
            if b >= *start && b <= *end {
                if *atomic {
                    return ObjPos {
                        obj: *id,
                        offset: usize::from(b > *start),
                    };
                }
                let text = self.doc.get(*id).text();
                let rel = b.saturating_sub(*start).min(text.len());
                let rel = if text.is_char_boundary(rel) {
                    rel
                } else {
                    let mut r = rel;
                    while r > 0 && !text.is_char_boundary(r) {
                        r -= 1;
                    }
                    r
                };
                return ObjPos {
                    obj: *id,
                    offset: text[..rel].chars().count(),
                };
            }
        }
        for (start, _, id, _) in &segments {
            if b < *start {
                return ObjPos::start_of(*id);
            }
        }
        let &(_, _, id, _) = segments.last().unwrap();
        self.block_end_pos(id)
    }

    fn previous_word_boundary(&self, byte: usize) -> usize {
        let body = self.body();
        let mut i = byte.min(body.len());
        while i > 0 && !body.is_char_boundary(i) {
            i -= 1;
        }
        while i > 0 {
            let prev = body[..i].char_indices().last().map(|(j, c)| (j, c));
            match prev {
                Some((j, c)) if c.is_whitespace() => i = j,
                _ => break,
            }
        }
        while i > 0 {
            let prev = body[..i].char_indices().last().map(|(j, c)| (j, c));
            match prev {
                Some((j, c)) if !c.is_whitespace() => i = j,
                _ => break,
            }
        }
        i
    }

    fn next_word_boundary(&self, byte: usize) -> usize {
        let body = self.body();
        let mut i = byte.min(body.len());
        while i < body.len() && !body.is_char_boundary(i) {
            i += 1;
        }
        while i < body.len() {
            let c = body[i..].chars().next().unwrap();
            if !c.is_whitespace() {
                break;
            }
            i += c.len_utf8();
        }
        while i < body.len() {
            let c = body[i..].chars().next().unwrap();
            if c.is_whitespace() {
                break;
            }
            i += c.len_utf8();
        }
        i
    }
}

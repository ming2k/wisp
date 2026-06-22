//! The editor model: a caret over a note's Markdown source, with the text
//! operations a keyboard drives.
//!
//! The note body stays the source of truth (plain Markdown); the caret is a
//! byte offset kept on a UTF-8 char boundary at all times. Movement is
//! char-wise and line-wise; the visual column-snapping that BiDi/proportional
//! fonts need is layered on at render time via flux-text, but the logical
//! model here is exact and fully testable without a GPU.
//!
//! A selection is an optional *anchor* byte offset distinct from the caret.
//! The selected range is `[min(anchor, caret), max(anchor, caret))`; a
//! collapsed selection (anchor == caret, or no anchor) is just the caret.

use crate::note::Note;

/// Maximum number of undo snapshots retained. Older snapshots are dropped
/// once the cap is reached (a modest editor ring — not a memory hog).
const HISTORY_CAP: usize = 200;

/// Upper bound on the total bytes retained across all undo snapshots. The
/// snapshot count cap ([`HISTORY_CAP`]) alone is unsafe for big bodies: a
/// 5 MB paste followed by typing would retain ~200 × 5 MB ≈ 1 GB. Once this
/// byte budget is exceeded the oldest snapshots are evicted even if the count
/// is under `HISTORY_CAP`, so worst-case undo memory stays bounded.
const HISTORY_BYTES_CAP: usize = 64 * 1024 * 1024;

/// Coarse classification of an editing op, used to coalesce consecutive
/// single-char inserts (or backspaces) into one undo step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OpTag {
    Insert,
    Delete,
}

/// A saved editor state for undo/redo.
#[derive(Clone, Debug)]
struct Snapshot {
    body: String,
    caret: usize,
    anchor: Option<usize>,
}

/// A note plus an insertion point.
#[derive(Debug, Clone)]
pub struct Editor {
    note: Note,
    /// Byte offset into `note.body`, always on a char boundary.
    caret: usize,
    /// Selection anchor (byte offset). When set and distinct from `caret`,
    /// the range between them is selected.
    anchor: Option<usize>,
    /// Preferred column (byte offset within a line) for vertical movement, so
    /// up/down through short lines preserves the original column.
    goal_col: Option<usize>,
    /// States older than the current one, available for undo.
    past: Vec<Snapshot>,
    /// States newer than the current one, available for redo.
    future: Vec<Snapshot>,
    /// Tag of the most recent op, for coalescing consecutive inserts/deletes.
    last_op: Option<OpTag>,
}

impl Editor {
    /// Open an editor on `note`, caret at the end (where you resume writing).
    pub fn new(note: Note) -> Self {
        let caret = note.body.len();
        Editor {
            note,
            caret,
            anchor: None,
            goal_col: None,
            past: Vec::new(),
            future: Vec::new(),
            last_op: None,
        }
    }

    /// A fresh, empty note ready to type into.
    pub fn empty() -> Self {
        Self::new(Note::new())
    }

    pub fn note(&self) -> &Note {
        &self.note
    }

    /// Mutable access to the note (e.g. to hand to the store for saving).
    pub fn note_mut(&mut self) -> &mut Note {
        &mut self.note
    }

    pub fn body(&self) -> &str {
        &self.note.body
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// Selection anchor, if any. The anchor is the fixed end of a selection;
    /// the caret is the mobile end. `None` means no selection.
    pub fn anchor(&self) -> Option<usize> {
        self.anchor
    }

    /// The selected byte range as `(lo, hi)`, or `None` if there is no
    /// selection (no anchor, or anchor == caret).
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        if a == self.caret {
            None
        } else if a < self.caret {
            Some((a, self.caret))
        } else {
            Some((self.caret, a))
        }
    }

    /// Move the caret to `byte`, snapping down to a valid UTF-8 boundary.
    /// Clears any active selection.
    pub fn set_caret(&mut self, byte: usize) {
        self.caret = snap_boundary(&self.note.body, byte.min(self.note.body.len()));
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    /// Move the caret to `byte` while keeping the anchor fixed, extending (or
    /// collapsing) the selection. Used for drag-select and shift+move.
    pub fn set_caret_extending(&mut self, byte: usize) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        self.caret = snap_boundary(&self.note.body, byte.min(self.note.body.len()));
        self.goal_col = None;
        self.last_op = None;
    }

    /// Select the byte range `[lo, hi)` (clamped/snap to char boundaries),
    /// placing the caret at `hi` and the anchor at `lo`.
    pub fn select_range(&mut self, lo: usize, hi: usize) {
        let n = self.note.body.len();
        let lo = snap_boundary(&self.note.body, lo.min(n));
        let hi = snap_boundary(&self.note.body, hi.min(n));
        self.anchor = Some(lo);
        self.caret = hi;
        self.goal_col = None;
        self.last_op = None;
    }

    /// Drop any active selection without moving the caret.
    pub fn clear_selection(&mut self) {
        self.anchor = None;
        self.last_op = None;
    }

    // ---- undo / redo --------------------------------------------------

    /// Whether there is a state to undo.
    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    /// Whether there is a state to redo.
    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    /// Roll back one editing step. Returns `true` if anything changed.
    pub fn undo(&mut self) -> bool {
        let snap = match self.past.pop() {
            Some(s) => s,
            None => return false,
        };
        self.future.push(self.snapshot());
        self.restore(snap);
        self.last_op = None;
        true
    }

    /// Re-apply one undone editing step. Returns `true` if anything changed.
    pub fn redo(&mut self) -> bool {
        let snap = match self.future.pop() {
            Some(s) => s,
            None => return false,
        };
        self.push_past_now();
        self.restore(snap);
        self.last_op = None;
        true
    }

    /// Clear all undo/redo history (e.g. after loading a fresh note).
    pub fn clear_history(&mut self) {
        self.past.clear();
        self.future.clear();
        self.last_op = None;
    }

    /// Begin an editing op with the given tag. If the previous op had the
    /// same tag and it's a coalesceable tag (Insert/Delete), the snapshot is
    /// not pushed — so typing one char per keystroke collapses into a single
    /// undo step. Otherwise the current state is pushed onto `past` and
    /// `future` is cleared (a new branch cuts off redo).
    fn begin_op(&mut self, tag: OpTag) {
        let coalesce = matches!(tag, OpTag::Insert | OpTag::Delete) && self.last_op == Some(tag);
        if !coalesce {
            self.future.clear();
            self.push_past_now();
        }
        self.last_op = Some(tag);
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            body: self.note.body.clone(),
            caret: self.caret,
            anchor: self.anchor,
        }
    }

    fn push_past_now(&mut self) {
        self.past.push(self.snapshot());
        if self.past.len() > HISTORY_CAP {
            self.past.remove(0);
        }
        // Enforce the byte budget by dropping the oldest snapshots until we're
        // back under the cap (always keep at least the most recent one, so a
        // single huge body doesn't wipe undo entirely).
        while self.past.len() > 1 {
            let total: usize = self.past.iter().map(|s| s.body.len()).sum();
            if total <= HISTORY_BYTES_CAP {
                break;
            }
            self.past.remove(0);
        }
    }

    fn restore(&mut self, snap: Snapshot) {
        let n = snap.body.len();
        self.note.body = snap.body;
        self.caret = snap.caret.min(n);
        self.anchor = snap.anchor.filter(|&a| a <= n);
        self.goal_col = None;
    }

    /// Select the word (a maximal run of identifier characters: alphanumeric
    /// plus underscore) containing `byte`. If `byte` is not on an identifier
    /// character, the maximal run of the same non-whitespace character class
    /// (punctuation, symbol) is selected instead; a whitespace click selects
    /// the whitespace run, and a newline click selects exactly that one line
    /// break. See [`word_bounds`] for the full boundary rules.
    pub fn select_word_at(&mut self, byte: usize) {
        let n = self.note.body.len();
        let b = byte.min(n);
        let (lo, hi) = word_bounds(&self.note.body, b);
        self.select_range(lo, hi);
    }

    /// Select the entire document.
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.note.body.len();
        self.goal_col = None;
    }

    /// Caret position as `(line_index, byte_column)` — line is 0-based, column
    /// is the byte offset within that line.
    pub fn caret_line_col(&self) -> (usize, usize) {
        let before = &self.note.body[..self.caret];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let col = self.caret - line_start(&self.note.body, self.caret);
        (line, col)
    }

    // ---- editing ------------------------------------------------------

    /// Insert UTF-8 text at the caret, advancing past it. Any active
    /// selection is replaced. Returns whether the document changed.
    pub fn insert(&mut self, s: &str) -> bool {
        let sel = self.selection();
        if sel.is_none() && s.is_empty() {
            return false;
        }
        self.begin_op(OpTag::Insert);
        if let Some((lo, hi)) = sel {
            self.note.body.replace_range(lo..hi, "");
            self.caret = lo;
        }
        self.anchor = None;
        if !s.is_empty() {
            self.note.body.insert_str(self.caret, s);
            self.caret += s.len();
        }
        self.goal_col = None;
        self.touch();
        true
    }

    /// Insert a single character.
    pub fn insert_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.insert(c.encode_utf8(&mut buf));
    }

    /// Insert a newline — or, when the caret sits on a soft-break `\n`
    /// inside a paragraph, step past it instead.
    ///
    /// A paragraph's source lines are separated by single `\n`s (CommonMark
    /// soft breaks). If the caret is on one of those `\n`s, inserting another
    /// would produce `\n\n` and split the paragraph. The user expects
    /// "Enter at end of line" to move to the next source line in the same
    /// paragraph, which stepping past achieves. A second Enter (now on the
    /// content of the next source line) inserts `\n` there and does produce
    /// `\n\n` — so double Enter still creates a paragraph break, and the
    /// user can always delete the `\n` with Backspace to re-join.
    ///
    /// `\n\n` paragraph boundaries (both bytes `\n`) are left alone: Enter
    /// there inserts normally so the user can add blank lines.
    ///
    /// Returns whether the document body changed (`false` = caret moved only).
    pub fn newline(&mut self) -> bool {
        // Active selection: standard insert-replace with `\n`.
        if self.selection().is_some() {
            self.insert("\n");
            return true;
        }
        // Soft-break `\n` within a paragraph: a `\n` that is NOT followed
        // by another `\n` (i.e. not part of a `\n\n` paragraph break).
        // Step past it instead of turning it into `\n\n`.
        let bytes = self.note.body.as_bytes();
        if bytes.get(self.caret) == Some(&b'\n') && bytes.get(self.caret + 1) != Some(&b'\n') {
            self.caret += 1;
            self.goal_col = None;
            return false;
        }
        self.insert("\n")
    }

    /// Exit a fenced code block when the caret is on one of its content
    /// lines. If the block is still open (no closing fence), this inserts a
    /// closing fence (matching the opener's backtick count) at the end of
    /// the caret's line plus a fresh line below it and moves the caret
    /// there; if the block is already closed, the caret jumps to the start
    /// of the line after the closing fence. Returns `true` if the editor
    /// state changed.
    ///
    /// Returns `false` when the caret isn't on a content line of a fenced
    /// block, so the caller can fall back to a plain newline. Driven by
    /// `Ctrl+Enter` — a quick escape hatch so typing inside ` ``` ` doesn't
    /// box you in.
    pub fn exit_code_block(&mut self) -> bool {
        let ctx = match crate::doc::code_block_at(&self.note.body, self.caret) {
            Some(c) => c,
            None => return false,
        };

        match ctx.close_start {
            Some(close_start) => {
                // Jump the caret past the closing fence's terminating
                // newline (or to end of body if there's no trailing
                // newline). No insertion needed — the closer is already
                // there.
                let after = self.note.body[close_start..]
                    .find('\n')
                    .map(|i| close_start + i + 1)
                    .unwrap_or(self.note.body.len());
                if self.caret == after {
                    return false;
                }
                self.set_caret(after);
                true
            }
            None => {
                // Unterminated block: append a closing fence (matching the
                // opener's backtick count) at the end of the body, plus a
                // fresh blank line for the caret to land on. Anything
                // already typed below the caret stays inside the block as
                // code content; the closer goes after the last line.
                let body_len = self.note.body.len();
                let needs_leading_newline =
                    !self.note.body.is_empty() && !self.note.body.ends_with('\n');
                let prefix = if needs_leading_newline { "\n" } else { "" };
                let ticks = "`".repeat(ctx.open_backticks);
                let snippet = format!("{prefix}{ticks}\n");
                self.begin_op(OpTag::Insert);
                self.note.body.push_str(&snippet);
                self.caret = body_len + snippet.len();
                self.anchor = None;
                self.goal_col = None;
                self.touch();
                true
            }
        }
    }

    /// Delete the character before the caret, or the whole selection if one
    /// is active. Returns whether anything changed.
    pub fn backspace(&mut self) -> bool {
        let sel = self.selection();
        if sel.is_none() && self.caret == 0 {
            return false;
        }
        self.begin_op(OpTag::Delete);
        let start = if let Some((lo, hi)) = sel {
            self.note.body.replace_range(lo..hi, "");
            lo
        } else {
            let s = prev_boundary(&self.note.body, self.caret);
            self.note.body.replace_range(s..self.caret, "");
            s
        };
        self.caret = start;
        self.anchor = None;
        self.goal_col = None;
        self.touch();
        true
    }

    /// Delete the character at the caret, or the whole selection if one is
    /// active. Returns whether anything changed.
    pub fn delete_forward(&mut self) -> bool {
        let sel = self.selection();
        if sel.is_none() && self.caret >= self.note.body.len() {
            return false;
        }
        self.begin_op(OpTag::Delete);
        if let Some((lo, hi)) = sel {
            self.note.body.replace_range(lo..hi, "");
            self.caret = lo;
        } else {
            let end = next_boundary(&self.note.body, self.caret);
            self.note.body.replace_range(self.caret..end, "");
        }
        self.anchor = None;
        self.goal_col = None;
        self.touch();
        true
    }

    /// Delete the word before the caret (Ctrl+Backspace). If a selection is
    /// active, it is deleted instead (same affordance as plain Backspace).
    /// The word boundary is [`prev_word_start`], which skips any whitespace
    /// immediately before the caret and then deletes through the previous
    /// word's trailing edge. Returns whether anything changed.
    pub fn delete_word_backward(&mut self) -> bool {
        let sel = self.selection();
        if let Some((lo, hi)) = sel {
            if hi > lo {
                self.begin_op(OpTag::Delete);
                self.note.body.replace_range(lo..hi, "");
                self.caret = lo;
                self.anchor = None;
                self.goal_col = None;
                self.touch();
                return true;
            }
        }
        if self.caret == 0 {
            return false;
        }
        let target = prev_word_start(&self.note.body, self.caret);
        if target >= self.caret {
            return false;
        }
        self.begin_op(OpTag::Delete);
        self.note.body.replace_range(target..self.caret, "");
        self.caret = target;
        self.anchor = None;
        self.goal_col = None;
        self.touch();
        true
    }

    /// Delete the word after the caret (Ctrl+Delete). If a selection is
    /// active, it is deleted instead. The word boundary is
    /// [`next_word_end`], which skips whitespace immediately after the
    /// caret and then deletes through the next word's trailing edge.
    /// Returns whether anything changed.
    pub fn delete_word_forward(&mut self) -> bool {
        let sel = self.selection();
        if let Some((lo, hi)) = sel {
            if hi > lo {
                self.begin_op(OpTag::Delete);
                self.note.body.replace_range(lo..hi, "");
                self.caret = lo;
                self.anchor = None;
                self.goal_col = None;
                self.touch();
                return true;
            }
        }
        let n = self.note.body.len();
        if self.caret >= n {
            return false;
        }
        let target = next_word_end(&self.note.body, self.caret);
        if target <= self.caret {
            return false;
        }
        self.begin_op(OpTag::Delete);
        self.note.body.replace_range(self.caret..target, "");
        self.anchor = None;
        self.goal_col = None;
        self.touch();
        true
    }

    // ---- movement -----------------------------------------------------

    pub fn move_left(&mut self) {
        if self.caret > 0 {
            self.caret = prev_boundary(&self.note.body, self.caret);
        }
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    pub fn move_right(&mut self) {
        if self.caret < self.note.body.len() {
            self.caret = next_boundary(&self.note.body, self.caret);
        }
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    /// Jump one word to the left. A "word" is a maximal run of identifier
    /// characters (`[A-Za-z0-9_]`); other non-whitespace characters form their
    /// own runs. Skips trailing whitespace first, then the run.
    pub fn move_word_left(&mut self) {
        self.caret = prev_word_start(&self.note.body, self.caret);
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    /// Jump one word to the right (end of the current word, then end of the
    /// next).
    pub fn move_word_right(&mut self) {
        self.caret = next_word_end(&self.note.body, self.caret);
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    pub fn move_home(&mut self) {
        self.caret = line_start(&self.note.body, self.caret);
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    pub fn move_end(&mut self) {
        self.caret = line_end(&self.note.body, self.caret);
        self.anchor = None;
        self.goal_col = None;
        self.last_op = None;
    }

    pub fn move_up(&mut self) {
        let (_, col) = self.caret_line_col();
        let goal = self.goal_col.unwrap_or(col);
        let cur_start = line_start(&self.note.body, self.caret);
        if cur_start == 0 {
            self.anchor = None;
            self.last_op = None;
            return; // already on the first line
        }
        // Previous line spans [prev_start, cur_start - 1].
        let prev_start = line_start(&self.note.body, cur_start - 1);
        let prev_len = (cur_start - 1) - prev_start;
        let target = prev_start + goal.min(prev_len);
        self.caret = snap_boundary(&self.note.body, target);
        self.anchor = None;
        self.goal_col = Some(goal);
        self.last_op = None;
    }

    pub fn move_down(&mut self) {
        let (_, col) = self.caret_line_col();
        let goal = self.goal_col.unwrap_or(col);
        let cur_end = line_end(&self.note.body, self.caret);
        if cur_end >= self.note.body.len() {
            self.anchor = None;
            self.last_op = None;
            return; // already on the last line
        }
        let next_start = cur_end + 1; // skip the '\n'
        let next_end = line_end(&self.note.body, next_start);
        let next_len = next_end - next_start;
        let target = next_start + goal.min(next_len);
        self.caret = snap_boundary(&self.note.body, target);
        self.anchor = None;
        self.goal_col = Some(goal);
        self.last_op = None;
    }

    /// Run `f` as a caret move that extends the selection (preserves the
    /// anchor instead of clearing it). Used by the `*_extending` moves that
    /// shift+arrow drives.
    fn extend_with<F: FnOnce(&mut Self)>(&mut self, f: F) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        let anchor = self.anchor;
        f(self);
        self.anchor = anchor;
        self.last_op = None;
    }

    pub fn move_left_extending(&mut self) {
        self.extend_with(Self::move_left);
    }
    pub fn move_right_extending(&mut self) {
        self.extend_with(Self::move_right);
    }
    pub fn move_word_left_extending(&mut self) {
        self.extend_with(Self::move_word_left);
    }
    pub fn move_word_right_extending(&mut self) {
        self.extend_with(Self::move_word_right);
    }
    pub fn move_home_extending(&mut self) {
        self.extend_with(Self::move_home);
    }
    pub fn move_end_extending(&mut self) {
        self.extend_with(Self::move_end);
    }
    pub fn move_up_extending(&mut self) {
        self.extend_with(Self::move_up);
    }
    pub fn move_down_extending(&mut self) {
        self.extend_with(Self::move_down);
    }

    /// Select the source line containing `byte` (the bytes from its line
    /// start through the line terminator, or body end on the last line).
    /// Driven by triple-click.
    pub fn select_line_at(&mut self, byte: usize) {
        let n = self.note.body.len();
        let b = byte.min(n);
        let lo = line_start(&self.note.body, b);
        let hi = line_end(&self.note.body, b);
        // Include the trailing newline if there is one (so paste/deletion
        // takes the whole line, not just its contents).
        let hi = if hi < n && self.note.body.as_bytes().get(hi) == Some(&b'\n') {
            hi + 1
        } else {
            hi
        };
        self.select_range(lo, hi);
    }

    fn touch(&mut self) {
        self.note.modified_ms = now_ms();
    }
}

/// Byte offset of the start of the line containing byte `i`.
fn line_start(s: &str, i: usize) -> usize {
    s[..i].rfind('\n').map(|n| n + 1).unwrap_or(0)
}

/// Byte offset of the end of the line containing byte `i` (the index of the
/// next '\n', or the string length).
fn line_end(s: &str, i: usize) -> usize {
    match s[i..].find('\n') {
        Some(rel) => i + rel,
        None => s.len(),
    }
}

fn prev_boundary(s: &str, i: usize) -> usize {
    let mut j = i - 1;
    while !s.is_char_boundary(j) {
        j -= 1;
    }
    j
}

fn next_boundary(s: &str, i: usize) -> usize {
    let mut j = i + 1;
    while j < s.len() && !s.is_char_boundary(j) {
        j += 1;
    }
    j
}

/// Character class used for word-movement and word-selection. Identifier
/// characters form words; other non-whitespace characters form their own
/// single-class runs (so `foo.bar` is three runs: `foo`, `.`, `bar`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Whitespace,
    Word,
    Other,
}

fn class_at(s: &str, byte: usize) -> Class {
    match s[byte..].chars().next() {
        Some(c) if c.is_whitespace() => Class::Whitespace,
        Some(c) if is_word_char(c) => Class::Word,
        Some(_) => Class::Other,
        None => Class::Whitespace,
    }
}

/// Byte offset of the previous char boundary strictly before `i`.
fn prev_char_boundary(s: &str, i: usize) -> usize {
    let mut j = i.saturating_sub(1);
    while j > 0 && !s.is_char_boundary(j) {
        j -= 1;
    }
    j
}

/// Byte offset of the source byte index just before the char that starts at
/// or contains byte `i`, snapping to a boundary. Used to inspect the character
/// to the left of the caret.
fn class_before(s: &str, i: usize) -> Class {
    if i == 0 {
        return Class::Whitespace;
    }
    let j = prev_char_boundary(s, i);
    // The char immediately to the left of position `i` is the one whose bytes
    // span `[j, i)`; take the first char of that slice.
    match s[j..i].chars().next() {
        Some(c) if c.is_whitespace() => Class::Whitespace,
        Some(c) if is_word_char(c) => Class::Word,
        Some(_) => Class::Other,
        None => Class::Whitespace,
    }
}

fn is_word_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// Byte offset of the start of the previous word, moving left from `i`. A
/// "word" is a maximal run of identifier characters (`[A-Za-z0-9_]`); each
/// run of other non-whitespace characters is its own stop, so movement
/// alternates over `foo`, `.`, `bar` in `foo.bar`.
pub fn prev_word_start(s: &str, i: usize) -> usize {
    let mut j = i;
    // Skip whitespace to the left.
    while j > 0 && class_before(s, j) == Class::Whitespace {
        j = prev_char_boundary(s, j);
    }
    // Skip the contiguous run of whatever class we landed on.
    if j > 0 {
        let c = class_before(s, j);
        while j > 0 && class_before(s, j) == c {
            j = prev_char_boundary(s, j);
        }
    }
    j
}

/// Byte offset of the end of the current word, moving right from `i`. Mirrors
/// [`prev_word_start`]: stops at the end of each run, skipping any whitespace
/// run first so a caret on whitespace lands at the end of the next word.
pub fn next_word_end(s: &str, i: usize) -> usize {
    let n = s.len();
    let mut j = i;
    if j >= n {
        return n;
    }
    // If on whitespace, jump past it and consume the next run.
    if class_at(s, j) == Class::Whitespace {
        while j < n && class_at(s, j) == Class::Whitespace {
            j = next_boundary(s, j);
        }
    }
    if j < n {
        let c = class_at(s, j);
        while j < n && class_at(s, j) == c {
            j = next_boundary(s, j);
        }
    }
    j
}

/// `(lo, hi)` byte range of the word containing click position `byte`.
///
/// The click lands on a glyph boundary. We bias toward the glyph that starts
/// at `byte` (the typical case for hit-testing that returns the leftmost
/// boundary nearest the click); if `byte` is past the end we use the trailing
/// glyph instead. The maximal run of the chosen glyph's class is selected —
/// identifier characters form words, other non-whitespace characters form
/// their own single-class runs (so clicking `.` selects the `.`), and a
/// whitespace click selects the whitespace run.
///
/// Newlines are treated as individual units: clicking a line break selects
/// exactly that one `\n` (so double-clicking an empty line never pulls in
/// adjacent blank lines), and a whitespace run never crosses a newline.
pub fn word_bounds(s: &str, byte: usize) -> (usize, usize) {
    let n = s.len();
    let b = byte.min(n);
    if b == n {
        if n == 0 {
            return (0, 0);
        }
        // Trailing newline: select just that one line break.
        let prev = prev_char_boundary(s, n);
        if s[prev..n].starts_with('\n') {
            return (prev, n);
        }
        let c = class_before(s, n);
        let mut lo = n;
        while lo > 0 && class_before(s, lo) == c && !char_before_is(s, lo, '\n') {
            lo = prev_char_boundary(s, lo);
        }
        return (lo, n);
    }
    // A newline is always its own one-character selection.
    if s[b..].starts_with('\n') {
        return (b, next_boundary(s, b));
    }
    let c = class_at(s, b);
    let mut lo = b;
    while lo > 0 && class_before(s, lo) == c && !char_before_is(s, lo, '\n') {
        lo = prev_char_boundary(s, lo);
    }
    let mut hi = b;
    while hi < n && class_at(s, hi) == c && !s[hi..].starts_with('\n') {
        hi = next_boundary(s, hi);
    }
    (lo, hi)
}

/// Whether the character immediately to the left of `i` equals `target`.
fn char_before_is(s: &str, i: usize, target: char) -> bool {
    if i == 0 {
        return false;
    }
    let j = prev_char_boundary(s, i);
    s[j..i].starts_with(target)
}

/// Snap `i` down to the nearest char boundary at or before it.
fn snap_boundary(s: &str, mut i: usize) -> usize {
    if i > s.len() {
        i = s.len();
    }
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(body: &str, caret: usize) -> Editor {
        let mut e = Editor::new(Note::from_markdown(body));
        e.caret = caret;
        e
    }

    #[test]
    fn set_caret_snaps_to_char_boundary() {
        let mut e = ed("aïb", 0);
        e.set_caret(2);
        assert_eq!(e.caret(), 1);
        e.set_caret(99);
        assert_eq!(e.caret(), "aïb".len());
    }

    #[test]
    fn insert_advances_caret() {
        let mut e = Editor::empty();
        e.insert("he");
        e.insert_char('y');
        assert_eq!(e.body(), "hey");
        assert_eq!(e.caret(), 3);
    }

    #[test]
    fn backspace_handles_multibyte() {
        // "naïve" — the 'ï' is two bytes.
        let mut e = ed("naïve", "naïve".len());
        assert!(e.backspace()); // removes 'e'
        assert_eq!(e.body(), "naïv");
        e.move_left(); // before 'v'
        e.move_left(); // before 'ï'... actually before 'ï' is after 'a'
                       // Move caret to just after 'ï' and delete it.
        let mut e2 = ed("naïve", 0);
        e2.move_right(); // n
        e2.move_right(); // a
        e2.move_right(); // ï (2 bytes) -> caret now after ï
        assert_eq!(e2.caret(), "naï".len());
        assert!(e2.backspace());
        assert_eq!(e2.body(), "nave");
    }

    #[test]
    fn newline_and_line_col() {
        let mut e = Editor::empty();
        e.insert("ab");
        e.newline();
        e.insert("cd");
        assert_eq!(e.body(), "ab\ncd");
        assert_eq!(e.caret_line_col(), (1, 2));
    }

    #[test]
    fn newline_at_soft_break_steps_past() {
        // A paragraph's internal `\n` is a soft break. Enter at that `\n`
        // should step past it (to the next source line) instead of inserting
        // another `\n` — which would create `\n\n` and split the paragraph.
        let mut e = ed("hello\nworld", 5); // caret on the `\n`
        let changed = e.newline();
        assert!(!changed, "stepping past a soft break is not a document edit");
        assert_eq!(e.body(), "hello\nworld", "body unchanged");
        assert_eq!(e.caret, 6, "caret moved past the `\\n` to start of `world`");
    }

    #[test]
    fn newline_at_paragraph_boundary_inserts() {
        // `\n\n` is a paragraph boundary. Enter at the first `\n` should
        // insert normally (the user is adding blank lines between blocks).
        let mut e = ed("para1\n\npara2", 5); // caret on the first `\n`
        let changed = e.newline();
        assert!(changed);
        assert_eq!(e.body(), "para1\n\n\npara2");
    }

    #[test]
    fn newline_double_enter_at_source_line_end_creates_paragraph_break() {
        // First Enter steps past the soft-break `\n`; second Enter (now on
        // the next source line's content) inserts `\n`, producing `\n\n`.
        let mut e = ed("hello\nworld", 5);
        assert!(!e.newline()); // step past
        assert_eq!(e.caret, 6); // start of "world"
        assert!(e.newline()); // insert
        assert_eq!(e.body(), "hello\n\nworld");
    }

    // ---- exit_code_block (Ctrl+Enter) --------------------------------

    #[test]
    fn exit_code_block_unterminated_inserts_closer() {
        // Caret on a content line in an unterminated block.
        // bytes: 0..3 "```", 3 '\n', 4..15 "fn foo() {}", 15 '\n', 16.. "more"
        let mut e = ed("```\nfn foo() {}\nmore", 11);
        assert!(e.exit_code_block());
        // The closer lands at the end of the body, so "more" stays inside
        // the block as content; the caret moves past the inserted fence.
        assert_eq!(e.body(), "```\nfn foo() {}\nmore\n```\n");
        assert_eq!(e.caret(), "```\nfn foo() {}\nmore\n```\n".len());
    }

    #[test]
    fn exit_code_block_unterminated_at_body_end() {
        // Body has no trailing newline; caret in an unterminated block.
        let mut e = ed("```\ncode", 7);
        assert!(e.exit_code_block());
        assert_eq!(e.body(), "```\ncode\n```\n");
        assert_eq!(e.caret(), "```\ncode\n```\n".len());
    }

    #[test]
    fn exit_code_block_unterminated_with_trailing_newline() {
        // Body already ends with '\n'; the inserted closer reuses it
        // rather than adding a blank content line.
        let mut e = ed("```\ncode\n", 7);
        assert!(e.exit_code_block());
        assert_eq!(e.body(), "```\ncode\n```\n");
        assert_eq!(e.caret(), "```\ncode\n```\n".len());
    }

    #[test]
    fn exit_code_block_terminated_jumps_past_closer() {
        // bytes: 0..3 "```", 3 '\n', 4..8 "code", 8 '\n', 9..12 "```",
        //         12 '\n', 13.. "para"
        let mut e = ed("```\ncode\n```\npara", 6);
        assert!(e.exit_code_block());
        // Body is unchanged.
        assert_eq!(e.body(), "```\ncode\n```\npara");
        // Caret lands at the start of "para".
        assert_eq!(e.caret(), 13);
    }

    #[test]
    fn exit_code_block_terminated_no_trailing_newline() {
        // Closing fence is at end of body (no '\n' after it). Caret should
        // jump to end of body.
        let mut e = ed("```\ncode\n```", 6);
        assert!(e.exit_code_block());
        assert_eq!(e.body(), "```\ncode\n```");
        assert_eq!(e.caret(), "```\ncode\n```".len());
    }

    #[test]
    fn exit_code_block_outside_is_noop() {
        let mut e = ed("just text", 3);
        assert!(!e.exit_code_block());
        assert_eq!(e.body(), "just text");
        assert_eq!(e.caret(), 3);
    }

    #[test]
    fn exit_code_block_on_opening_fence_is_noop() {
        // Caret on the opening fence line — not a content line.
        let mut e = ed("```\ncode\n```\n", 1);
        assert!(!e.exit_code_block());
    }

    #[test]
    fn exit_code_block_on_closing_fence_is_noop() {
        // Caret on the closing fence line — not a content line.
        let mut e = ed("```\ncode\n```\n", 10);
        assert!(!e.exit_code_block());
    }

    #[test]
    fn exit_code_block_matches_opener_backtick_count() {
        // A 4-backtick opener must produce a 4-backtick closer.
        let mut e = ed("````\ncode\nmore", 8);
        assert!(e.exit_code_block());
        assert_eq!(e.body(), "````\ncode\nmore\n````\n");
    }

    #[test]
    fn exit_code_block_is_one_undo_step() {
        let mut e = ed("```\ncode", 6);
        assert!(e.exit_code_block());
        assert_eq!(e.body(), "```\ncode\n```\n");
        assert!(e.undo());
        assert_eq!(e.body(), "```\ncode");
    }

    #[test]
    fn home_and_end() {
        let mut e = ed("hello\nworld", 8); // within "world", col 2
        e.move_home();
        assert_eq!(e.caret(), 6); // start of "world"
        e.move_end();
        assert_eq!(e.caret(), 11); // end of body
    }

    #[test]
    fn up_down_preserve_goal_column() {
        // lines: "abcd" (0..4), "xy" (5..7), "mnop" (8..12)
        let mut e = ed("abcd\nxy\nmnop", 3); // col 3 on line 0
        e.move_down(); // line 1 "xy" len 2 -> clamp col to 2
        assert_eq!(e.caret_line_col(), (1, 2));
        e.move_down(); // line 2 "mnop" -> goal col 3 restored
        assert_eq!(e.caret_line_col(), (2, 3));
        e.move_up();
        e.move_up();
        assert_eq!(e.caret_line_col(), (0, 3));
    }

    #[test]
    fn delete_forward_at_end_is_noop() {
        let mut e = ed("x", 1);
        assert!(!e.delete_forward());
        assert_eq!(e.body(), "x");
    }

    // ---- word movement ------------------------------------------------

    #[test]
    fn word_movement_basic() {
        // bytes: 0..3 "foo", 3 '.', 4..7 "bar", 7 ' ', 8..11 "baz"
        let s = "foo.bar baz";
        assert_eq!(prev_word_start(s, 11), 8); // before "baz"
        assert_eq!(prev_word_start(s, 8), 4); // before "bar"
        assert_eq!(prev_word_start(s, 7), 4); // in/after space, lands on "bar"
        assert_eq!(prev_word_start(s, 4), 3); // before "."
        assert_eq!(prev_word_start(s, 3), 0); // on '.', skips to "foo"

        assert_eq!(next_word_end(s, 0), 3); // end of "foo"
        assert_eq!(next_word_end(s, 3), 4); // end of "."
        assert_eq!(next_word_end(s, 4), 7); // end of "bar"
        assert_eq!(next_word_end(s, 7), 11); // ws -> end of "baz"
        assert_eq!(next_word_end(s, 8), 11); // end of "baz"
        assert_eq!(next_word_end(s, 11), 11); // at end stays
    }

    #[test]
    fn word_movement_skips_leading_whitespace() {
        let s = "   foo";
        assert_eq!(prev_word_start(s, 3), 0); // jump back over the spaces
        assert_eq!(next_word_end(s, 0), 6); // ws -> end of "foo"
    }

    #[test]
    fn word_movement_handles_multibyte() {
        // "aï b" — bytes: 'a'(1) 'ï'(2) ' '(1) 'b'(1) = 5
        let s = "aï b";
        // From end, prev_word_start skips space, lands on 'b', then skips to 'b' start.
        assert_eq!(prev_word_start(s, 5), 4);
        // From 'b' (4), prev_word_start skips space, lands on 'ï'/'a' run.
        assert_eq!(prev_word_start(s, 4), 0);
    }

    #[test]
    fn move_word_methods_clear_selection() {
        let mut e = ed("foo bar baz", 4);
        e.select_range(0, 3);
        assert_eq!(e.selection(), Some((0, 3)));
        // After select_range, caret sits at `hi` = 3 (on the space).
        e.move_word_left(); // back over "foo" to 0
        assert_eq!(e.caret(), 0);
        assert_eq!(e.selection(), None);

        let mut e = ed("foo bar baz", 4);
        e.select_range(0, 3);
        e.move_word_right(); // skip space then to end of "bar" (7)
        assert_eq!(e.caret(), 7);
        assert_eq!(e.selection(), None);
    }

    // ---- selection ----------------------------------------------------

    #[test]
    fn selection_range_is_ordered() {
        let mut e = ed("hello world", 0);
        e.select_range(2, 5);
        assert_eq!(e.selection(), Some((2, 5)));
        assert_eq!(e.anchor(), Some(2));
        assert_eq!(e.caret(), 5);
        // Move the caret backwards through the anchor: the range re-orders and
        // the anchor stays put.
        e.set_caret_extending(0);
        assert_eq!(e.selection(), Some((0, 2)));
        assert_eq!(e.anchor(), Some(2));
    }

    #[test]
    fn collapsed_selection_is_none() {
        let mut e = ed("hello", 2);
        e.select_range(2, 2);
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn set_caret_clears_selection() {
        let mut e = ed("hello world", 0);
        e.select_range(0, 5);
        assert!(e.selection().is_some());
        e.set_caret(3);
        assert_eq!(e.selection(), None);
        assert_eq!(e.caret(), 3);
    }

    #[test]
    fn movement_clears_selection() {
        let mut e = ed("hello world", 0);
        e.select_range(0, 5);
        e.move_left();
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn insert_replaces_selection() {
        let mut e = ed("hello world", 0);
        e.select_range(0, 5); // select "hello"
        assert!(e.insert("HI"));
        assert_eq!(e.body(), "HI world");
        assert_eq!(e.caret(), 2);
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn backspace_deletes_selection() {
        let mut e = ed("hello world", 0);
        e.select_range(0, 5);
        assert!(e.backspace());
        assert_eq!(e.body(), " world");
        assert_eq!(e.caret(), 0);
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn delete_forward_deletes_selection() {
        let mut e = ed("hello world", 0);
        e.select_range(0, 5);
        assert!(e.delete_forward());
        assert_eq!(e.body(), " world");
        assert_eq!(e.selection(), None);
    }

    #[test]
    fn select_word_at_identifier() {
        let mut e = ed("foo bar baz", 5); // inside "bar"
        e.select_word_at(5);
        assert_eq!(e.selection(), Some((4, 7)));
    }

    #[test]
    fn select_word_at_punctuation() {
        let mut e = ed("foo.bar", 3); // on the '.'
        e.select_word_at(3);
        // '.' is one punctuation run; selects just the dot.
        assert_eq!(e.selection(), Some((3, 4)));
    }

    #[test]
    fn select_word_at_whitespace_selects_whitespace_run() {
        let mut e = ed("foo bar", 3); // on the space
        e.select_word_at(3);
        assert_eq!(e.selection(), Some((3, 4))); // single-space run
    }

    #[test]
    fn select_word_at_newline_selects_single_newline() {
        // Three consecutive blank lines; clicking any of them selects only
        // that one line break, not the whole run.
        // positions: f0 o1 o2 \n3 \n4 \n5 b6 a7 r8
        let mut e = ed("foo\n\n\nbar", 4); // middle newline
        e.select_word_at(4);
        assert_eq!(e.selection(), Some((4, 5)));
        e.select_word_at(3); // first newline
        assert_eq!(e.selection(), Some((3, 4)));
        e.select_word_at(5); // last newline
        assert_eq!(e.selection(), Some((5, 6)));
    }

    #[test]
    fn select_word_at_trailing_newline_selects_single_newline() {
        // Clicking past the end of a doc ending in blank lines selects only
        // the final line break.
        // positions: f0 o1 o2 \n3 \n4
        let mut e = ed("foo\n\n", 5);
        e.select_word_at(5);
        assert_eq!(e.selection(), Some((4, 5)));
    }

    #[test]
    fn select_word_at_whitespace_run_stops_at_newline() {
        // Spaces on either side of a newline form separate runs.
        // positions: a0 sp1 sp2 \n3 sp4 sp5 b6
        let mut e = ed("a  \n  b", 1);
        e.select_word_at(1);
        assert_eq!(e.selection(), Some((1, 3))); // leading two spaces only
    }

    #[test]
    fn select_all_selects_entire_body() {
        let mut e = ed("abc\ndef", 0);
        e.select_all();
        assert_eq!(e.selection(), Some((0, 7)));
    }

    #[test]
    fn set_caret_extending_creates_selection_from_caret() {
        let mut e = ed("hello world", 0);
        e.set_caret(2);
        assert_eq!(e.selection(), None);
        e.set_caret_extending(8);
        assert_eq!(e.selection(), Some((2, 8)));
        // Further extends move the caret only; anchor stays.
        e.set_caret_extending(0);
        assert_eq!(e.selection(), Some((0, 2)));
    }

    #[test]
    fn shift_arrows_extend_selection() {
        let mut e = ed("hello world", 0);
        e.set_caret(5);
        assert_eq!(e.selection(), None);
        e.move_left_extending();
        assert_eq!(e.selection(), Some((4, 5)));
        e.move_left_extending();
        assert_eq!(e.selection(), Some((3, 5)));
        // Right shrinks the selection back toward the caret.
        e.move_right_extending();
        assert_eq!(e.selection(), Some((4, 5)));
        // Cross past the anchor: selection re-orders.
        e.move_right_extending();
        e.move_right_extending();
        assert_eq!(e.selection(), Some((5, 6)));
    }

    #[test]
    fn shift_word_jump_extends() {
        let mut e = ed("foo bar baz", 0);
        e.set_caret(0);
        e.move_word_right_extending();
        assert_eq!(e.selection(), Some((0, 3))); // end of "foo"
        e.move_word_right_extending();
        assert_eq!(e.selection(), Some((0, 7))); // end of "bar"
    }

    #[test]
    fn shift_home_selects_to_line_start() {
        let mut e = ed("hello\nworld", 8);
        e.move_home_extending();
        assert_eq!(e.selection(), Some((6, 8)));
    }

    #[test]
    fn select_line_at_includes_newline() {
        let mut e = ed("hello\nworld", 8); // inside "world"
        e.select_line_at(8);
        assert_eq!(e.selection(), Some((6, 11))); // "world" has no trailing \n
        let mut e = ed("hello\nworld", 2); // inside "hello"
        e.select_line_at(2);
        assert_eq!(e.selection(), Some((0, 6))); // includes the \n
    }

    // ---- undo / redo --------------------------------------------------

    #[test]
    fn undo_basic() {
        let mut e = Editor::empty();
        e.insert("a");
        e.insert("b");
        assert_eq!(e.body(), "ab");
        assert!(e.undo());
        assert_eq!(e.body(), "");
        assert!(!e.undo()); // past is now empty
    }

    #[test]
    fn redo_after_undo() {
        let mut e = Editor::empty();
        e.insert("a");
        e.insert("b");
        e.undo();
        assert_eq!(e.body(), "");
        assert!(e.redo());
        assert_eq!(e.body(), "ab");
        assert!(!e.redo());
    }

    #[test]
    fn insert_coalesces_into_one_undo_step() {
        let mut e = Editor::empty();
        e.insert("a");
        e.insert("b");
        e.insert("c");
        // One undo collapses all three inserts.
        e.undo();
        assert_eq!(e.body(), "");
    }

    #[test]
    fn movement_breaks_coalescing() {
        let mut e = Editor::empty();
        e.insert("abc");
        e.move_left();
        e.insert("X");
        // First undo rolls back only the X.
        e.undo();
        assert_eq!(e.body(), "abc");
        // Second undo rolls back the initial "abc".
        e.undo();
        assert_eq!(e.body(), "");
    }

    #[test]
    fn backspace_coalesces_into_one_undo_step() {
        let mut e = Editor::empty();
        e.insert("hello");
        e.move_end();
        e.backspace();
        e.backspace();
        // Undo once restores the last two chars.
        e.undo();
        assert_eq!(e.body(), "hello");
    }

    #[test]
    fn insert_then_backspace_do_not_coalesce() {
        let mut e = Editor::empty();
        e.insert("a");
        e.backspace();
        // Undo the backspace → "a" restored.
        assert!(e.undo());
        assert_eq!(e.body(), "a");
        // Undo the insert → "".
        assert!(e.undo());
        assert_eq!(e.body(), "");
    }

    #[test]
    fn new_edit_after_undo_drops_redo_branch() {
        let mut e = Editor::empty();
        e.insert("a");
        e.undo();
        assert_eq!(e.body(), "");
        e.insert("b");
        // Redo should now be a no-op (future was cleared by the new edit).
        assert!(!e.redo());
        assert_eq!(e.body(), "b");
    }

    #[test]
    fn replacing_selection_is_one_undo_step() {
        let mut e = Editor::empty();
        e.insert("foo bar");
        e.select_range(0, 3);
        e.insert("baz");
        assert_eq!(e.body(), "baz bar");
        e.undo();
        assert_eq!(e.body(), "foo bar");
    }

    #[test]
    fn history_cap_drops_oldest() {
        let mut e = Editor::empty();
        // Each movement breaks coalescing so each insert becomes a new
        // history entry. Add more than HISTORY_CAP entries.
        for _ in 0..(HISTORY_CAP + 50) {
            e.insert("x");
            e.move_left();
        }
        // Undo should still work (the latest entries are retained), but we
        // can't undo back to the very first empty state.
        while e.can_undo() {
            assert!(e.undo());
        }
        // body is non-empty: the oldest snapshots were dropped.
        assert!(!e.body().is_empty());
    }

    #[test]
    fn byte_budget_evicts_old_snapshots_for_big_bodies() {
        // Realistic shape of the M5 concern: many medium edits to a growing
        // body. Without a byte budget, 200 snapshots of a growing multi-MB
        // body would retain hundreds of MB. Each movement breaks coalescing
        // so every insert is its own undo step.
        let chunk = "x".repeat(4 * 1024 * 1024); // 4 MiB per insert
        let mut e = Editor::empty();
        for _ in 0..40 {
            e.select_range(0, 0);
            e.insert(&chunk);
        }
        // Undo of the most recent steps still works…
        assert!(e.can_undo());
        assert!(e.undo());
        // …and retained undo memory stays bounded by the budget, not by the
        // count cap (40 inserts × growing body would otherwise be ~3 GB).
        let past_bytes: usize = e.past.iter().map(|s| s.body.len()).sum();
        assert!(
            past_bytes <= HISTORY_BYTES_CAP,
            "undo retained {past_bytes} bytes, budget is {HISTORY_BYTES_CAP}"
        );
    }

    // ---- word-delete (Ctrl+Backspace / Ctrl+Delete) ------------------

    #[test]
    fn delete_word_backward_removes_word_and_leading_whitespace() {
        // Caret at end: skip the trailing space, then delete "world".
        // The space before "world" is what gets removed along with the
        // word (prev_word_start lands at the start of the run after
        // skipping whitespace); the trailing space stays.
        let mut e = Editor::new(Note::from_markdown("hello world"));
        e.set_caret("hello world".len());
        assert!(e.delete_word_backward());
        assert_eq!(e.body(), "hello ");
    }

    #[test]
    fn delete_word_backward_in_middle_of_word() {
        // Caret inside "wo|rld": deletes back to the start of the word
        // ("wo"), leaving the rest ("rld").
        let mut e = Editor::new(Note::from_markdown("world"));
        e.set_caret("wo".len());
        assert!(e.delete_word_backward());
        assert_eq!(e.body(), "rld");
    }

    #[test]
    fn delete_word_backward_at_start_is_noop() {
        let mut e = Editor::new(Note::from_markdown("hello"));
        e.set_caret(0);
        assert!(!e.delete_word_backward());
        assert_eq!(e.body(), "hello");
    }

    #[test]
    fn delete_word_backward_with_active_selection_deletes_selection() {
        // Same affordance as plain Backspace: an active selection takes
        // precedence over word-deletion, so Ctrl+Backspace with a
        // selection just removes the selection (no surprise word-extend).
        let mut e = Editor::new(Note::from_markdown("hello world"));
        e.select_range("hel".len(), "hello".len());
        assert!(e.delete_word_backward());
        // Selection [3, 5) is "lo" → "hel" + " world" = "hel world".
        assert_eq!(e.body(), "hel world");
    }

    #[test]
    fn delete_word_forward_removes_word_only() {
        // Caret at start: next_word_end lands at the end of "hello"
        // (the following space is a different class), so only "hello" is
        // deleted; the space remains.
        let mut e = Editor::new(Note::from_markdown("hello world"));
        e.set_caret(0);
        assert!(e.delete_word_forward());
        assert_eq!(e.body(), " world");
    }

    #[test]
    fn delete_word_forward_at_end_is_noop() {
        let mut e = Editor::new(Note::from_markdown("hello"));
        e.set_caret("hello".len());
        assert!(!e.delete_word_forward());
        assert_eq!(e.body(), "hello");
    }

    #[test]
    fn delete_word_backward_is_one_undo_step() {
        // A word-delete should be a single undo step, not one per byte.
        let mut e = Editor::new(Note::from_markdown("hello brave world"));
        e.set_caret("hello brave ".len());
        e.delete_word_backward(); // deletes "brave "
        assert_eq!(e.body(), "hello world");
        assert!(e.undo());
        assert_eq!(e.body(), "hello brave world");
    }
}

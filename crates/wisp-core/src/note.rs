//! The `Note` — wisp's unit of content.
//!
//! M0 seed: a note is its Markdown source plus identity and timestamps. The
//! parsed block tree, rope-backed editing, and incremental tokenisation arrive
//! in M4; the source string is the source of truth and stays so (notes persist
//! as Markdown text in the store database).

use crate::id::NoteId;

/// A single note: identity, Markdown body, and lifecycle timestamps
/// (milliseconds since the Unix epoch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: NoteId,
    pub body: String,
    pub created_ms: u64,
    pub modified_ms: u64,
}

impl Note {
    /// Create an empty note stamped now.
    pub fn new() -> Self {
        let id = NoteId::new();
        let now = id.timestamp_ms();
        Self {
            id,
            body: String::new(),
            created_ms: now,
            modified_ms: now,
        }
    }

    /// Create a note from existing Markdown.
    pub fn from_markdown(body: impl Into<String>) -> Self {
        let mut n = Self::new();
        n.body = body.into();
        n
    }

    /// The display title: the first non-empty line, with a leading run of
    /// heading `#` and surrounding whitespace stripped. Empty notes report
    /// "Untitled". The user never names a note; this is always derived.
    pub fn title(&self) -> &str {
        for line in self.body.lines() {
            let t = line.trim_start_matches('#').trim();
            if !t.is_empty() {
                return t;
            }
        }
        "Untitled"
    }

    /// True if the note has no meaningful content.
    pub fn is_empty(&self) -> bool {
        self.body.trim().is_empty()
    }
}

impl Default for Note {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_strips_heading_markers() {
        let n = Note::from_markdown("##  Grocery list \nmilk\neggs");
        assert_eq!(n.title(), "Grocery list");
    }

    #[test]
    fn title_skips_leading_blank_lines() {
        let n = Note::from_markdown("\n\n   \nFirst real line");
        assert_eq!(n.title(), "First real line");
    }

    #[test]
    fn empty_note_is_untitled_and_empty() {
        let n = Note::new();
        assert!(n.is_empty());
        assert_eq!(n.title(), "Untitled");
    }
}

//! User-defined note titles ("aliases"), persisted alongside the store.
//!
//! The note body is plain Markdown whose first non-empty line derives the
//! display title (see [`crate::note::Note::title`]). An alias is an optional
//! user-chosen override — set via the sidebar context menu — that takes
//! precedence over the derived title in lists, the palette, and the window
//! title. The body itself is never touched, so notes stay portable and the
//! derived title remains the fallback if the alias is cleared.
//!
//! ## On-disk format
//!
//! A single `aliases` file at the store root, next to `settings`. One entry
//! per line as `<id>=<alias>`; the alias is the text after the first `=`,
//! whitespace-trimmed, with embedded newlines stripped at save time. Missing
//! or unreadable files yield an empty map; unknown lines are skipped. This
//! mirrors [`crate::settings`] philosophy: plain text, greppable, recoverable,
//! and forward/backward-compatible (unknown ids are simply ignored by
//! callers).
//!
//! See `docs/adr/` for the design tradeoffs (sidecar file vs. frontmatter vs.
//! per-note sidecars).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use crate::id::NoteId;

/// User-defined titles keyed by note id. Wraps a `BTreeMap` so callers can
/// borrow, iterate, and mutate with the usual map API.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Aliases {
    map: BTreeMap<NoteId, String>,
}

impl Aliases {
    /// An empty alias map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load aliases from `path`, returning an empty map if the file is
    /// missing or unreadable. Malformed lines are skipped silently so a
    /// hand-edited file can't brick the store.
    pub fn load(path: impl AsRef<Path>) -> Self {
        let mut out = Aliases::new();
        let Ok(text) = fs::read_to_string(path) else {
            return out;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((id_str, alias)) = line.split_once('=') else {
                continue;
            };
            let Some(id) = NoteId::parse(id_str.trim()) else {
                continue;
            };
            let alias = alias.trim().to_string();
            if alias.is_empty() {
                continue;
            }
            out.map.insert(id, alias);
        }
        out
    }

    /// Atomically write the map to `path` (write-temp-then-rename, matching
    /// [`crate::settings::Settings::save`]).
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let mut body = String::new();
        for (id, alias) in &self.map {
            // Defensive: strip any embedded newlines so one entry can't spawn
            // a phantom second line on reload.
            let single_line: String = alias.chars().filter(|c| *c != '\n' && *c != '\r').collect();
            body.push_str(&format!("{id}={single_line}\n"));
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)
    }

    /// The alias for `id`, if any.
    pub fn get(&self, id: NoteId) -> Option<&str> {
        self.map.get(&id).map(String::as_str)
    }

    /// Set or replace the alias for `id`. An empty `alias` clears it.
    pub fn set(&mut self, id: NoteId, alias: &str) {
        let alias = alias.trim();
        if alias.is_empty() {
            self.map.remove(&id);
        } else {
            let single_line: String = alias.chars().filter(|c| *c != '\n' && *c != '\r').collect();
            self.map.insert(id, single_line);
        }
    }

    /// Remove any alias for `id`. No-op if none was set.
    pub fn clear(&mut self, id: NoteId) {
        self.map.remove(&id);
    }

    /// Number of aliases currently stored.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// True when no aliases are stored.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Borrow the underlying map.
    pub fn iter(&self) -> impl Iterator<Item = (NoteId, &str)> {
        self.map.iter().map(|(k, v)| (*k, v.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("wisp-aliases-{}", NoteId::new()))
    }

    #[test]
    fn missing_file_yields_empty() {
        let a = Aliases::load("/nonexistent/wisp/aliases");
        assert!(a.is_empty());
    }

    #[test]
    fn round_trips_through_disk() {
        let path = tmp_path();
        let id1 = NoteId::new();
        let id2 = NoteId::new();
        let mut a = Aliases::new();
        a.set(id1, "Groceries");
        a.set(id2, "  spaced  ");
        a.save(&path).unwrap();

        let loaded = Aliases::load(&path);
        assert_eq!(loaded.get(id1), Some("Groceries"));
        // Trimmed on insert.
        assert_eq!(loaded.get(id2), Some("spaced"));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn empty_alias_clears() {
        let id = NoteId::new();
        let mut a = Aliases::new();
        a.set(id, "Named");
        assert_eq!(a.len(), 1);
        a.set(id, "   ");
        assert!(a.is_empty());
    }

    #[test]
    fn embedded_newlines_stripped() {
        let path = tmp_path();
        let id = NoteId::new();
        let mut a = Aliases::new();
        // A multi-line alias would corrupt the file format; save() must
        // collapse it to one line.
        a.set(id, "line one\nline two");
        a.save(&path).unwrap();
        let loaded = Aliases::load(&path);
        assert_eq!(loaded.get(id), Some("line oneline two"));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn malformed_lines_skipped() {
        let path = tmp_path();
        let id = NoteId::new();
        let body = format!(
            "# comment\n\
             bogus_no_equals\n\
             notavalidid=hello\n\
             {id}=Real Alias\n\
             =missing id\n"
        );
        fs::write(&path, body).unwrap();
        let loaded = Aliases::load(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get(id), Some("Real Alias"));
        fs::remove_file(&path).ok();
    }
}

//! User-defined note groups ("favorites"), persisted alongside the store.
//!
//! A group is a named, ordered set of note ids. The sidebar's Favorites tab
//! renders one collapsible section per group; clicking a row opens the note.
//! Groups are pure presentation — they never move or copy notes, so a note
//! can live in any number of groups (or none) without affecting its on-disk
//! location. This mirrors [`crate::aliases`]: lightweight user metadata
//! layered over the plain-Markdown store, lost-on-edit nothing.
//!
//! ## On-disk format
//!
//! A single `groups` file at the store root, next to `aliases` and
//! `settings`. One entry per line as `<group name>=<id>,<id>,…`; the name is
//! the text before the first `=` (whitespace-trimmed), the ids after it are
//! comma-separated Crockford-base32 ids. Empty groups keep the `=` with an
//! empty RHS so an explicitly-created-but-empty group survives a round-trip.
//! Missing or unreadable files yield an empty map; unknown lines and
//! unparseable ids are skipped. As with [`crate::aliases`], embedded newlines
//! in group names are stripped at save time so one entry can't spawn a
//! phantom second line on reload.
//!
//! See `docs/adr/` for the design tradeoffs (sidecar file vs. frontmatter vs.
//! per-note sidecars).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use crate::id::NoteId;

/// User-defined note groups, keyed by group name. Wraps a `BTreeMap` so
/// callers can borrow, iterate, and mutate with the usual map API. Group
/// names are unique and case-sensitive; ids within a group are deduped via
/// `BTreeSet`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Groups {
    map: BTreeMap<String, BTreeSet<NoteId>>,
}

impl Groups {
    /// An empty group set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load groups from `path`, returning an empty map if the file is missing
    /// or unreadable. Malformed lines and unparseable ids are skipped silently
    /// so a hand-edited file can't brick the store.
    pub fn load(path: impl AsRef<Path>) -> Self {
        let mut out = Groups::new();
        let Ok(text) = fs::read_to_string(path) else {
            return out;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((name, ids)) = line.split_once('=') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let single_line: String = name.chars().filter(|c| *c != '\n' && *c != '\r').collect();
            let set = out.map.entry(single_line).or_default();
            for tok in ids.split(',') {
                let tok = tok.trim();
                if tok.is_empty() {
                    continue;
                }
                if let Some(id) = NoteId::parse(tok) {
                    set.insert(id);
                }
            }
        }
        out
    }

    /// Atomically write the map to `path`, routing through
    /// [`crate::fsutil::write_atomic`] (durable fsync + parent-dir sync).
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let mut body = String::new();
        for (name, ids) in &self.map {
            // Defensive: strip embedded newlines so one entry can't spawn a
            // phantom second line on reload.
            let single_line: String = name.chars().filter(|c| *c != '\n' && *c != '\r').collect();
            body.push_str(&single_line);
            body.push('=');
            let mut first = true;
            for id in ids {
                if !first {
                    body.push(',');
                }
                body.push_str(&format!("{id}"));
                first = false;
            }
            body.push('\n');
        }
        crate::fsutil::write_atomic(path, body.as_bytes())
    }

    /// All group names, in lexicographic order (the underlying BTreeMap's
    /// natural iteration order).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(String::as_str)
    }

    /// The ids in group `name`, if any. `None` when the group doesn't exist.
    pub fn ids_in(&self, name: &str) -> Option<&BTreeSet<NoteId>> {
        self.map.get(name)
    }

    /// True when `id` is a member of group `name`. False when the group
    /// doesn't exist or doesn't contain the id.
    pub fn contains(&self, name: &str, id: NoteId) -> bool {
        self.map.get(name).is_some_and(|s| s.contains(&id))
    }

    /// Create an empty group `name`. No-op if it already exists (the existing
    /// membership is untouched). Returns `true` when a new group was created.
    pub fn create(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        if self.map.contains_key(name) {
            return false;
        }
        self.map.insert(name.to_string(), BTreeSet::new());
        true
    }

    /// Add `id` to group `name`, creating the group if it doesn't exist.
    /// Returns `true` when the id was newly inserted.
    pub fn add(&mut self, name: &str, id: NoteId) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        self.map.entry(name.to_string()).or_default().insert(id)
    }

    /// Remove `id` from group `name`. No-op when the group or id is absent.
    /// Returns `true` when an id was actually removed.
    pub fn remove(&mut self, name: &str, id: NoteId) -> bool {
        if let Some(set) = self.map.get_mut(name) {
            let removed = set.remove(&id);
            // Drop empty groups so the file (and the sidebar) doesn't fill
            // with phantom "[empty]" sections. Callers that want to keep an
            // explicitly-empty group should call [`Self::create`] after.
            if set.is_empty() {
                self.map.remove(name);
            }
            removed
        } else {
            false
        }
    }

    /// Rename group `old` to `new`. The old group's membership moves over; an
    /// existing group at `new` is overwritten. Returns `true` when an actual
    /// rename happened (the old group existed and `new` differs).
    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty() || old == new {
            return false;
        }
        let Some(set) = self.map.remove(old) else {
            return false;
        };
        // Merge into any existing `new` group (rare, but defined behaviour).
        self.map.entry(new.to_string()).or_default().extend(set);
        true
    }

    /// Delete group `name`. No-op when absent. Returns `true` when a group
    /// was actually removed.
    pub fn delete(&mut self, name: &str) -> bool {
        self.map.remove(name).is_some()
    }

    /// Names of every group that contains `id`. Useful for the sidebar's
    /// "Remove from <group>" context-menu entries.
    pub fn groups_containing(&self, id: NoteId) -> impl Iterator<Item = &str> {
        self.map
            .iter()
            .filter_map(move |(name, set)| set.contains(&id).then_some(name.as_str()))
    }

    /// Number of groups currently stored.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// True when no groups are stored.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Borrow the underlying map for iteration.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &BTreeSet<NoteId>)> {
        self.map.iter().map(|(k, v)| (k.as_str(), v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("wisp-groups-{}", NoteId::new()))
    }

    #[test]
    fn missing_file_yields_empty() {
        let g = Groups::load("/nonexistent/wisp/groups");
        assert!(g.is_empty());
    }

    #[test]
    fn round_trips_through_disk() {
        let path = tmp_path();
        let id1 = NoteId::new();
        let id2 = NoteId::new();
        let mut g = Groups::new();
        g.add("Project Foo", id1);
        g.add("Project Foo", id2);
        g.create("Reading List");
        g.add("Inbox", id1);
        g.save(&path).unwrap();

        let loaded = Groups::load(&path);
        assert_eq!(
            loaded.ids_in("Project Foo"),
            Some(&{
                let mut s = BTreeSet::new();
                s.insert(id1);
                s.insert(id2);
                s
            })
        );
        // Explicitly-created empty group survives the round-trip.
        assert!(loaded.ids_in("Reading List").is_some());
        assert_eq!(loaded.ids_in("Reading List").map(|s| s.len()), Some(0));
        // Same id can live in multiple groups.
        assert_eq!(
            loaded.ids_in("Inbox"),
            Some(&{
                let mut s = BTreeSet::new();
                s.insert(id1);
                s
            })
        );
        fs::remove_file(&path).ok();
    }

    #[test]
    fn empty_name_rejected() {
        let mut g = Groups::new();
        let id = NoteId::new();
        assert!(!g.add("   ", id));
        assert!(!g.create(""));
        assert!(g.is_empty());
    }

    #[test]
    fn remove_drops_empty_group() {
        let mut g = Groups::new();
        let id = NoteId::new();
        g.add("Solo", id);
        assert!(g.remove("Solo", id));
        // The group auto-evicts once empty so the file/sidebar stay clean.
        assert!(g.ids_in("Solo").is_none());
    }

    #[test]
    fn rename_moves_membership() {
        let mut g = Groups::new();
        let id = NoteId::new();
        g.add("Old", id);
        assert!(g.rename("Old", "New"));
        assert!(g.ids_in("Old").is_none());
        assert_eq!(g.ids_in("New").map(|s| s.len()), Some(1));
        // Renaming to the same name is a no-op.
        assert!(!g.rename("New", "New"));
        // Renaming a missing group is a no-op.
        assert!(!g.rename("Phantom", "Other"));
    }

    #[test]
    fn delete_removes_group() {
        let mut g = Groups::new();
        let id = NoteId::new();
        g.add("Tmp", id);
        assert!(g.delete("Tmp"));
        assert!(!g.delete("Tmp")); // already gone
        assert!(g.is_empty());
    }

    #[test]
    fn groups_containing_finds_memberships() {
        let mut g = Groups::new();
        let id = NoteId::new();
        g.add("A", id);
        g.add("B", id);
        g.add("C", NoteId::new()); // some other id, not in A/B
        let names: Vec<&str> = g.groups_containing(id).collect();
        assert_eq!(names, vec!["A", "B"]);
    }

    #[test]
    fn malformed_lines_skipped() {
        let path = tmp_path();
        let id = NoteId::new();
        let body = format!(
            "# comment\n\
             bogus_no_equals\n\
             =missing name\n\
             Real Group={id},notavalidid\n\
             Another=  {id}  \n"
        );
        fs::write(&path, body).unwrap();
        let loaded = Groups::load(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.ids_in("Real Group").map(|s| s.len()), Some(1));
        // Ids are trimmed before parsing.
        assert_eq!(loaded.ids_in("Another").map(|s| s.len()), Some(1));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn embedded_newlines_in_name_stripped() {
        let path = tmp_path();
        let id = NoteId::new();
        // A multi-line name would corrupt the file format; save() must
        // collapse it to one line.
        let mut g = Groups::new();
        g.add("line one\nline two", id);
        g.save(&path).unwrap();
        let loaded = Groups::load(&path);
        // The collapsed name is what survived.
        assert_eq!(loaded.len(), 1);
        let name = loaded.names().next().unwrap();
        assert_eq!(name, "line oneline two");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn contains_handles_missing_group() {
        let g = Groups::new();
        assert!(!g.contains("Phantom", NoteId::new()));
    }
}

//! The auto-managed note store.
//!
//! wisp's promise is that the user never files anything. The store owns
//! persistence: it mints ids, writes notes as plain Markdown under the
//! platform data dir, lists them most-recent-first, and searches them. The
//! user organises by writing and searching — not by maintaining a tree.
//!
//! Design choices:
//! - **Plain Markdown on disk.** One note → one `<id>.md` file. No database,
//!   no proprietary container: notes stay portable, greppable, and
//!   recoverable even though wisp hides the filesystem from the user.
//! - **Timestamps without a sidecar.** `created` comes from the note's id
//!   (which embeds its creation time); `modified` comes from the file's mtime.
//!   So a fresh listing needs no separate index to stay correct.
//! - **Empty notes don't linger.** Saving an empty note removes it — an
//!   abandoned "new note" leaves no trace.
//!
//! Revision history (undo across sessions) and a cached search index are
//! tracked for later; the on-disk format above is forward-compatible with
//! both.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::id::NoteId;
use crate::note::Note;
use crate::settings::Settings;

/// Lightweight listing entry — enough to render a note list without loading
/// every body in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteMeta {
    pub id: NoteId,
    pub title: String,
    pub created_ms: u64,
    pub modified_ms: u64,
}

/// A directory of notes, managed for the user.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    notes_dir: PathBuf,
    media_dir: PathBuf,
}

impl Store {
    /// Open (creating if needed) a store rooted at `root`. Notes live in
    /// `root/notes/`; embedded media in `root/media/`.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Store> {
        let root = root.as_ref().to_path_buf();
        let notes_dir = root.join("notes");
        let media_dir = root.join("media");
        fs::create_dir_all(&notes_dir)?;
        fs::create_dir_all(&media_dir)?;
        Ok(Store {
            root,
            notes_dir,
            media_dir,
        })
    }

    /// Open the store at the platform default location
    /// (`$XDG_DATA_HOME/wisp` or `~/.local/share/wisp` on Linux).
    pub fn open_default() -> io::Result<Store> {
        Self::open(default_data_dir()?)
    }

    /// The store's root directory (holds `notes/`, `media/`, and `settings`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of the settings file at the store root.
    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings")
    }

    /// Load persisted [`Settings`], or defaults if none are saved yet.
    pub fn load_settings(&self) -> Settings {
        Settings::load(self.settings_path())
    }

    /// Persist [`Settings`] atomically at the store root.
    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        settings.save(self.settings_path())
    }

    /// The directory notes are stored in.
    pub fn notes_dir(&self) -> &Path {
        &self.notes_dir
    }

    /// The directory embedded media is stored in.
    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    /// Store `bytes` as a content-addressed media blob with extension `ext`
    /// (e.g. `"png"`). Identical bytes dedupe to the same name. Returns the
    /// note-relative reference (`media/<hash>.<ext>`) to embed in Markdown as
    /// `![alt](media/<hash>.<ext>)`.
    pub fn add_media(&self, bytes: &[u8], ext: &str) -> io::Result<String> {
        let name = format!("{:016x}.{}", content_hash(bytes), ext);
        let path = self.media_dir.join(&name);
        if !path.exists() {
            write_atomic(&path, bytes)?;
        }
        Ok(format!("media/{name}"))
    }

    /// Resolve a note-relative media reference (`media/<name>`) to an absolute
    /// path under the store.
    pub fn media_path(&self, reference: &str) -> PathBuf {
        let name = reference.strip_prefix("media/").unwrap_or(reference);
        self.media_dir.join(name)
    }

    /// Read a media blob by its note-relative reference.
    pub fn read_media(&self, reference: &str) -> io::Result<Vec<u8>> {
        fs::read(self.media_path(reference))
    }

    /// Mint a fresh, empty note. It is not written until it gains content and
    /// is [`save`](Self::save)d — an untouched new note never hits disk.
    pub fn create(&self) -> Note {
        Note::new()
    }

    fn path_for(&self, id: NoteId) -> PathBuf {
        self.notes_dir.join(format!("{id}.md"))
    }

    /// Persist `note`. Writing an empty note removes it instead (abandoned
    /// "new note" → no file). The note's `modified_ms` reflects the write.
    pub fn save(&self, note: &mut Note) -> io::Result<()> {
        let path = self.path_for(note.id);
        if note.is_empty() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            return Ok(());
        }
        write_atomic(&path, note.body.as_bytes())?;
        note.modified_ms = file_modified_ms(&path).unwrap_or_else(now_ms);
        Ok(())
    }

    /// Load a note by id.
    pub fn load(&self, id: NoteId) -> io::Result<Note> {
        let path = self.path_for(id);
        let body = fs::read_to_string(&path)?;
        Ok(Note {
            id,
            body,
            created_ms: id.timestamp_ms(),
            modified_ms: file_modified_ms(&path).unwrap_or_else(|| id.timestamp_ms()),
        })
    }

    /// Permanently delete a note. Missing notes are not an error.
    pub fn delete(&self, id: NoteId) -> io::Result<()> {
        match fs::remove_file(self.path_for(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// All notes' metadata, most-recently-modified first.
    pub fn list(&self) -> io::Result<Vec<NoteMeta>> {
        let mut metas = Vec::new();
        for entry in fs::read_dir(&self.notes_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(NoteId::parse)
            else {
                continue; // not a wisp note file; ignore.
            };
            let title = first_title(&path).unwrap_or_else(|| "Untitled".to_string());
            metas.push(NoteMeta {
                id,
                title,
                created_ms: id.timestamp_ms(),
                modified_ms: file_modified_ms(&path).unwrap_or_else(|| id.timestamp_ms()),
            });
        }
        metas.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms).then(b.id.cmp(&a.id)));
        Ok(metas)
    }

    /// Notes whose title or body contains `query` (case-insensitive),
    /// most-recently-modified first. An empty query lists everything.
    pub fn search(&self, query: &str) -> io::Result<Vec<NoteMeta>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.list();
        }
        let mut hits = Vec::new();
        for meta in self.list()? {
            if meta.title.to_lowercase().contains(&needle) {
                hits.push(meta);
                continue;
            }
            // Fall back to scanning the body.
            if let Ok(body) = fs::read_to_string(self.path_for(meta.id)) {
                if body.to_lowercase().contains(&needle) {
                    hits.push(meta);
                }
            }
        }
        Ok(hits)
    }
}

/// First non-empty line of a note file, heading markers stripped — the
/// derived title, without reading the whole body.
fn first_title(path: &Path) -> Option<String> {
    let body = fs::read_to_string(path).ok()?;
    for line in body.lines() {
        let t = line.trim_start_matches('#').trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

/// Write `bytes` to `path` atomically: write a temp sibling, then rename over
/// the target so a crash mid-write never truncates an existing file.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".wisptmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

/// FNV-1a 64-bit hash — fast, dependency-free content addressing. Not
/// cryptographic; collisions are astronomically unlikely for personal note
/// media, and the format can move to SHA-256 later without breaking notes.
fn content_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn file_modified_ms(path: &Path) -> Option<u64> {
    let mtime = fs::metadata(path).ok()?.modified().ok()?;
    Some(
        mtime
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `$XDG_DATA_HOME/wisp`, falling back to `$HOME/.local/share/wisp`.
fn default_data_dir() -> io::Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(xdg).join("wisp"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(home).join(".local/share/wisp"));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "neither XDG_DATA_HOME nor HOME is set",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway store under the system temp dir, removed on drop.
    struct TempStore {
        root: PathBuf,
        store: Store,
    }

    impl TempStore {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("wisp-test-{}", NoteId::new()));
            let store = Store::open(&root).unwrap();
            TempStore { root, store }
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn save_and_load_roundtrip() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "# Title\nbody text".to_string();
        t.store.save(&mut n).unwrap();

        let loaded = t.store.load(n.id).unwrap();
        assert_eq!(loaded.id, n.id);
        assert_eq!(loaded.body, "# Title\nbody text");
        assert_eq!(loaded.title(), "Title");
        assert_eq!(loaded.created_ms, n.id.timestamp_ms());
    }

    #[test]
    fn saving_empty_note_removes_it() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "scratch".to_string();
        t.store.save(&mut n).unwrap();
        assert!(t.store.load(n.id).is_ok());

        // Clear it out and save again — the file should be gone.
        n.body = "   \n".to_string();
        t.store.save(&mut n).unwrap();
        assert!(t.store.load(n.id).is_err());
        assert!(t.store.list().unwrap().is_empty());
    }

    #[test]
    fn list_is_most_recently_modified_first() {
        let t = TempStore::new();
        let mut a = t.store.create();
        a.body = "# Alpha".into();
        t.store.save(&mut a).unwrap();
        let mut b = t.store.create();
        b.body = "# Beta".into();
        t.store.save(&mut b).unwrap();

        // Touch `a` again so it becomes the most recently modified.
        a.body = "# Alpha edited".into();
        // Ensure a later mtime even on coarse filesystems.
        std::thread::sleep(std::time::Duration::from_millis(10));
        t.store.save(&mut a).unwrap();

        let list = t.store.list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, a.id, "edited note sorts first");
        assert_eq!(list[0].title, "Alpha edited");
    }

    #[test]
    fn search_matches_title_and_body_case_insensitively() {
        let t = TempStore::new();
        let mut a = t.store.create();
        a.body = "# Groceries\nmilk and EGGS".into();
        t.store.save(&mut a).unwrap();
        let mut b = t.store.create();
        b.body = "# Ideas\nbuild a notes app".into();
        t.store.save(&mut b).unwrap();

        let by_title = t.store.search("groc").unwrap();
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, a.id);

        let by_body = t.store.search("EGGS").unwrap();
        assert_eq!(by_body.len(), 1);
        assert_eq!(by_body[0].id, a.id);

        let none = t.store.search("zzz").unwrap();
        assert!(none.is_empty());

        let all = t.store.search("  ").unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn media_is_content_addressed_and_dedupes() {
        let t = TempStore::new();
        let a = t.store.add_media(b"\x89PNG fake bytes", "png").unwrap();
        let b = t.store.add_media(b"\x89PNG fake bytes", "png").unwrap();
        assert_eq!(a, b, "identical bytes dedupe to one blob");
        assert!(a.starts_with("media/") && a.ends_with(".png"));
        assert_eq!(t.store.read_media(&a).unwrap(), b"\x89PNG fake bytes");

        let c = t.store.add_media(b"different", "png").unwrap();
        assert_ne!(a, c);
    }

    #[test]
    fn delete_is_idempotent() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "x".into();
        t.store.save(&mut n).unwrap();
        t.store.delete(n.id).unwrap();
        t.store.delete(n.id).unwrap(); // no error the second time
        assert!(t.store.load(n.id).is_err());
    }
}

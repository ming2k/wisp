//! The auto-managed note store.
//!
//! wisp's promise is that the user never files anything. The store owns
//! persistence: it mints ids, writes notes as plain Markdown under the
//! platform data dir, moves discarded notes to a local trash directory, lists
//! them most-recent-first, and searches them. The user organises by writing
//! and searching — not by maintaining a tree.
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

use crate::aliases::Aliases;
use crate::id::NoteId;
use crate::note::Note;
use crate::settings::Settings;

/// Lightweight listing entry — enough to render a note list without loading
/// every body in full. The display title is `alias` when set, otherwise the
/// title derived from the note's first non-empty line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteMeta {
    pub id: NoteId,
    pub title: String,
    /// User-set display title that takes precedence over the derived `title`.
    /// `None` when the note has no alias; the caller falls back to `title`.
    pub alias: Option<String>,
    pub created_ms: u64,
    pub modified_ms: u64,
}

impl NoteMeta {
    /// The title a UI should display: the alias if set, otherwise the derived
    /// title.
    pub fn display_title(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.title)
    }
}

/// A directory of notes, managed for the user.
#[derive(Debug, Clone)]
pub struct Store {
    data_root: PathBuf,
    config_root: PathBuf,
    notes_dir: PathBuf,
    trash_dir: PathBuf,
    media_dir: PathBuf,
    drafts_dir: PathBuf,
}

impl Store {
    /// Open (creating if needed) a store with both data and config rooted at
    /// `root`. Notes, media, drafts, trash, and aliases live under `root`;
    /// settings also live under `root`. This is convenient for tests and for
    /// explicitly passing a store path; [`Store::open_default`] uses separate
    /// platform directories instead.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Store> {
        let root = root.as_ref().to_path_buf();
        Self::open_with_config(&root, &root)
    }

    /// Open the store at the platform default locations:
    ///
    /// - Linux: data in `$XDG_DATA_HOME/wisp` (fallback `~/.local/share/wisp`),
    ///   config in `$XDG_CONFIG_HOME/wisp` (fallback `~/.config/wisp`).
    /// - macOS: data in `~/Library/Application Support/wisp`, config in
    ///   `~/Library/Preferences/wisp`.
    /// - Windows: data in `%LOCALAPPDATA%/wisp`, config in `%APPDATA%/wisp`.
    pub fn open_default() -> io::Result<Store> {
        let (data, config) = default_dirs()?;
        Self::open_with_config(&data, &config)
    }

    /// Open (creating if needed) a store with an explicit data root and config
    /// root. Notes, media, drafts, trash, and aliases live under `data_root`;
    /// settings live under `config_root`.
    pub fn open_with_config(
        data_root: impl AsRef<Path>,
        config_root: impl AsRef<Path>,
    ) -> io::Result<Store> {
        let data_root = data_root.as_ref().to_path_buf();
        let config_root = config_root.as_ref().to_path_buf();
        let notes_dir = data_root.join("notes");
        let trash_dir = data_root.join("trash");
        let media_dir = data_root.join("media");
        let drafts_dir = data_root.join("drafts");
        fs::create_dir_all(&notes_dir)?;
        fs::create_dir_all(&trash_dir)?;
        fs::create_dir_all(&media_dir)?;
        fs::create_dir_all(&drafts_dir)?;
        fs::create_dir_all(&config_root)?;
        Ok(Store {
            data_root,
            config_root,
            notes_dir,
            trash_dir,
            media_dir,
            drafts_dir,
        })
    }

    /// The store's data root directory (holds `notes/`, `media/`, `drafts/`,
    /// `trash/`, and `aliases`).
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// The store's config root directory (holds `settings`).
    pub fn config_root(&self) -> &Path {
        &self.config_root
    }

    /// Path of the settings file under the config root.
    pub fn settings_path(&self) -> PathBuf {
        self.config_root.join("settings")
    }

    /// Legacy settings path under the data root. Used only to migrate existing
    /// users who created their store before settings moved to the config dir.
    fn legacy_settings_path(&self) -> PathBuf {
        self.data_root.join("settings")
    }

    /// Path of the aliases file at the data root. Holds user-set display
    /// titles (see [`Aliases`]).
    pub fn aliases_path(&self) -> PathBuf {
        self.data_root.join("aliases")
    }

    /// Load persisted [`Settings`], or defaults if none are saved yet.
    ///
    /// For backward compatibility, if no settings file exists in the config
    /// root, this falls back to the legacy location in the data root. The next
    /// explicit save writes to the config root.
    pub fn load_settings(&self) -> Settings {
        let path = self.settings_path();
        if path.exists() {
            return Settings::load(path);
        }
        Settings::load(self.legacy_settings_path())
    }

    /// Persist [`Settings`] atomically under the config root.
    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        settings.save(self.settings_path())
    }

    /// Load the alias map from disk (empty if missing/unreadable).
    pub fn load_aliases(&self) -> Aliases {
        Aliases::load(self.aliases_path())
    }

    /// Persist the alias map atomically at the data root.
    pub fn save_aliases(&self, aliases: &Aliases) -> io::Result<()> {
        aliases.save(self.aliases_path())
    }

    /// Set or replace the alias for `id` and persist the map. An empty
    /// `alias` clears the entry.
    pub fn set_alias(&self, id: NoteId, alias: &str, aliases: &mut Aliases) -> io::Result<()> {
        aliases.set(id, alias);
        self.save_aliases(aliases)
    }

    /// Remove any alias for `id` and persist the map.
    pub fn clear_alias(&self, id: NoteId, aliases: &mut Aliases) -> io::Result<()> {
        aliases.clear(id);
        self.save_aliases(aliases)
    }

    /// The directory notes are stored in.
    pub fn notes_dir(&self) -> &Path {
        &self.notes_dir
    }

    /// The directory trashed notes are stored in. Entries keep their original
    /// `<id>.md` filename so aliases and future restore flows can still match
    /// by stable note id.
    pub fn trash_dir(&self) -> &Path {
        &self.trash_dir
    }

    /// The directory embedded media is stored in.
    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    /// The directory crash-recovery drafts are stored in. A draft shadows a
    /// note's saved body with the in-flight edits; the autosave timer writes
    /// here so a crash never loses more than a few seconds of typing. The
    /// drafts dir is separate from `notes/` so drafts don't appear in the
    /// regular note listing.
    pub fn drafts_dir(&self) -> &Path {
        &self.drafts_dir
    }

    fn draft_path(&self, id: NoteId) -> PathBuf {
        self.drafts_dir.join(format!("{id}.md"))
    }

    /// Atomically write a crash-recovery draft for `id` containing `body`.
    /// A draft is a verbatim copy of the editor's in-flight body, separate
    /// from the saved note; the autosave timer calls this every few seconds
    /// while a note is dirty. An empty body removes the draft (matches
    /// [`Store::save`]'s semantics for empty notes).
    pub fn save_draft(&self, id: NoteId, body: &str) -> io::Result<()> {
        let path = self.draft_path(id);
        if body.trim().is_empty() {
            return self.discard_draft(id);
        }
        write_atomic(&path, body.as_bytes())
    }

    /// Load the draft body for `id`, if any. `None` when no draft exists.
    pub fn load_draft(&self, id: NoteId) -> Option<String> {
        fs::read_to_string(self.draft_path(id)).ok()
    }

    /// Remove the draft for `id`. Called after an explicit save (the saved
    /// note now matches the editor, so the shadow is no longer needed) or
    /// when the user discards recovered edits. Missing drafts are not an
    /// error.
    pub fn discard_draft(&self, id: NoteId) -> io::Result<()> {
        match fs::remove_file(self.draft_path(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// All note ids that currently have a recovery draft, in arbitrary order.
    /// Used at startup to detect "we crashed with unsaved edits last time".
    pub fn list_drafts(&self) -> io::Result<Vec<NoteId>> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.drafts_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(NoteId::parse)
            {
                ids.push(id);
            }
        }
        Ok(ids)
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

    fn trash_path_for(&self, id: NoteId) -> PathBuf {
        self.trash_dir.join(format!("{id}.md"))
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

    /// Move a note to the store trash. Missing notes are not an error.
    pub fn trash(&self, id: NoteId) -> io::Result<()> {
        let src = self.path_for(id);
        let dst = self.trash_path_for(id);
        match fs::rename(&src, &dst) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Permanently delete a note. Missing notes are not an error.
    pub fn delete(&self, id: NoteId) -> io::Result<()> {
        match fs::remove_file(self.path_for(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn list_dir(&self, dir: &Path, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        let mut metas = Vec::new();
        for entry in fs::read_dir(dir)? {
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
            let alias = aliases.get(id).map(|s| s.to_string());
            metas.push(NoteMeta {
                id,
                title,
                alias,
                created_ms: id.timestamp_ms(),
                modified_ms: file_modified_ms(&path).unwrap_or_else(|| id.timestamp_ms()),
            });
        }
        metas.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms).then(b.id.cmp(&a.id)));
        Ok(metas)
    }

    /// All active notes' metadata, most-recently-modified first. Note aliases
    /// (`alias` field) are populated from the persisted sidecar; pass an
    /// empty [`Aliases`] if you don't care about them.
    pub fn list(&self, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        self.list_dir(&self.notes_dir, aliases)
    }

    /// All trashed notes' metadata, most-recently-modified first.
    pub fn list_trash(&self, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        self.list_dir(&self.trash_dir, aliases)
    }

    /// Notes whose title, alias, or body contains `query` (case-insensitive),
    /// most-recently-modified first. An empty query lists everything.
    pub fn search(&self, query: &str, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.list(aliases);
        }
        let mut hits = Vec::new();
        for meta in self.list(aliases)? {
            // Match against alias (user-chosen) or derived title first.
            let in_alias = meta
                .alias
                .as_deref()
                .map(|a| a.to_lowercase().contains(&needle))
                .unwrap_or(false);
            if in_alias || meta.title.to_lowercase().contains(&needle) {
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

/// Platform-specific default (data_dir, config_dir) for wisp.
///
/// - Linux follows the XDG Base Directory Specification.
/// - macOS follows Apple conventions (`Application Support` / `Preferences`).
/// - Windows follows Known Folders (`LocalAppData` / `RoamingAppData`).
fn default_dirs() -> io::Result<(PathBuf, PathBuf)> {
    let dirs = directories::ProjectDirs::from("", "", "wisp").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not determine platform home directory",
        )
    })?;
    Ok((
        dirs.data_dir().to_path_buf(),
        dirs.config_dir().to_path_buf(),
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
        assert!(t.store.list(&Aliases::new()).unwrap().is_empty());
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

        let list = t.store.list(&Aliases::new()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, a.id, "edited note sorts first");
        assert_eq!(list[0].title, "Alpha edited");
    }

    #[test]
    fn search_matches_title_alias_and_body_case_insensitively() {
        let t = TempStore::new();
        let mut a = t.store.create();
        a.body = "# Groceries\nmilk and EGGS".into();
        t.store.save(&mut a).unwrap();
        let mut b = t.store.create();
        b.body = "# Ideas\nbuild a notes app".into();
        t.store.save(&mut b).unwrap();
        let mut c = t.store.create();
        c.body = "# X\nshort body".into();
        t.store.save(&mut c).unwrap();

        // Give `c` an alias that's only discoverable through the alias.
        let mut aliases = Aliases::new();
        aliases.set(c.id, "Project Quantum");
        t.store.save_aliases(&aliases).unwrap();

        let by_title = t.store.search("groc", &Aliases::new()).unwrap();
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, a.id);

        let by_body = t.store.search("EGGS", &aliases).unwrap();
        assert_eq!(by_body.len(), 1);
        assert_eq!(by_body[0].id, a.id);

        let by_alias = t.store.search("quantum", &aliases).unwrap();
        assert_eq!(by_alias.len(), 1);
        assert_eq!(by_alias[0].id, c.id);
        assert_eq!(by_alias[0].display_title(), "Project Quantum");

        let none = t.store.search("zzz", &aliases).unwrap();
        assert!(none.is_empty());

        let all = t.store.search("  ", &aliases).unwrap();
        assert_eq!(all.len(), 3);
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

    #[test]
    fn trash_moves_note_out_of_active_list() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "# Keep alias\nbody".into();
        t.store.save(&mut n).unwrap();

        let mut aliases = Aliases::new();
        aliases.set(n.id, "Custom name");
        t.store.trash(n.id).unwrap();

        assert!(t.store.load(n.id).is_err());
        assert!(t.store.list(&aliases).unwrap().is_empty());

        let trash = t.store.list_trash(&aliases).unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].id, n.id);
        assert_eq!(trash[0].display_title(), "Custom name");
    }

    #[test]
    fn drafts_round_trip_and_list() {
        let t = TempStore::new();
        let id = NoteId::new();
        // No draft initially.
        assert!(t.store.load_draft(id).is_none());
        assert!(t.store.list_drafts().unwrap().is_empty());

        // Write a draft; it's loadable and listed.
        t.store.save_draft(id, "drafty edits").unwrap();
        assert_eq!(t.store.load_draft(id).as_deref(), Some("drafty edits"));
        assert_eq!(t.store.list_drafts().unwrap(), vec![id]);

        // Discard via empty body — same as discard_draft.
        t.store.save_draft(id, "   ").unwrap();
        assert!(t.store.load_draft(id).is_none());
        assert!(t.store.list_drafts().unwrap().is_empty());
    }

    #[test]
    fn drafts_are_separate_from_saved_notes() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "saved body".into();
        t.store.save(&mut n).unwrap();

        // Writing a draft for `n` does not change the saved body.
        t.store.save_draft(n.id, "drafty body").unwrap();
        let loaded = t.store.load(n.id).unwrap();
        assert_eq!(loaded.body, "saved body");
        assert_eq!(t.store.load_draft(n.id).as_deref(), Some("drafty body"));

        // Discarding the draft leaves the saved note intact.
        t.store.discard_draft(n.id).unwrap();
        assert!(t.store.load_draft(n.id).is_none());
        assert_eq!(t.store.load(n.id).unwrap().body, "saved body");
    }

    #[test]
    fn discard_draft_is_idempotent() {
        let t = TempStore::new();
        let id = NoteId::new();
        // Discarding a draft that doesn't exist is a no-op.
        t.store.discard_draft(id).unwrap();
        // And again after writing+discarding.
        t.store.save_draft(id, "x").unwrap();
        t.store.discard_draft(id).unwrap();
        t.store.discard_draft(id).unwrap();
        assert!(t.store.load_draft(id).is_none());
    }

    #[test]
    fn settings_load_falls_back_to_legacy_data_root() {
        // When settings exist only in the data root (pre-platform-dir stores),
        // load_settings should still find them. The next save writes to the
        // config root.
        let data_root = std::env::temp_dir().join(format!("wisp-data-{}-1", NoteId::new()));
        let config_root = std::env::temp_dir().join(format!("wisp-config-{}-1", NoteId::new()));
        let store = Store::open_with_config(&data_root, &config_root).unwrap();

        fs::create_dir_all(&data_root).unwrap();
        fs::write(data_root.join("settings"), "dark=true\n").unwrap();

        let loaded = store.load_settings();
        assert_eq!(loaded.theme, crate::settings::ThemeMode::Dark);

        // After saving, the config root should hold the settings and the data
        // root copy is no longer consulted.
        store.save_settings(&loaded).unwrap();
        assert!(config_root.join("settings").exists());
        fs::write(data_root.join("settings"), "theme=light\n").unwrap();
        let reloaded = store.load_settings();
        assert_eq!(
            reloaded.theme,
            crate::settings::ThemeMode::Dark,
            "config root takes precedence over legacy"
        );

        let _ = fs::remove_dir_all(&data_root);
        let _ = fs::remove_dir_all(&config_root);
    }
}

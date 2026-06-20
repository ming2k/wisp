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
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::aliases::Aliases;
use crate::fsutil;
use crate::groups::Groups;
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
///
/// Opening a `Store` ([`Store::open`], [`Store::open_default`]) is cheap and
/// non-blocking — read-only tooling (`wisp --export`, `--png`) opens it freely
/// even while the editor is running. The interactive editor additionally
/// calls [`Store::acquire_lock`] to hold an advisory exclusive lock for the
/// life of the process, so a second editor instance on the same store fails
/// fast instead of silently racing on `aliases` / `groups` / `settings` / note writes.
/// The lock auto-releases when the `Store` (its `.lock` file handle) drops.
#[derive(Debug)]
pub struct Store {
    data_root: PathBuf,
    config_root: PathBuf,
    notes_dir: PathBuf,
    trash_dir: PathBuf,
    media_dir: PathBuf,
    drafts_dir: PathBuf,
    /// Advisory exclusive lock on `<data_root>/.lock`, held only after
    /// [`Store::acquire_lock`] succeeds. Never read or written.
    #[allow(dead_code)]
    lock: Option<fs::File>,
    /// Memoised note bodies keyed by id, paired with the `modified_ms` they
    /// were read at. [`Store::search`] consults this so a keystroke-by-keystroke
    /// palette query doesn't re-read every note file from disk. Lazily filled
    /// and invalidated by mtime, so an edited note is re-read exactly once.
    body_cache: std::cell::RefCell<std::collections::HashMap<NoteId, (u64, String)>>,
}

impl Store {
    /// Open (creating if needed) a store with both data and config rooted at
    /// `root`. Notes, media, drafts, trash, aliases, and groups live under
    /// `root`; settings also live under `root`. This is convenient for tests
    /// and for explicitly passing a store path; [`Store::open_default`] uses
    /// separate platform directories instead.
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
    /// root. Notes, media, drafts, trash, aliases, and groups live under
    /// `data_root`; settings live under `config_root`.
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
            lock: None,
            body_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
        })
    }

    /// Acquire an advisory exclusive lock on this store, held for the life of
    /// the `Store`. Called by the interactive editor to refuse a second
    /// instance on the same data root. Read-only tooling (`--export`, `--png`)
    /// does not call this, so they keep working while the editor runs.
    ///
    /// Returns [`io::ErrorKind::WouldBlock`] (with a clear message) if another
    /// wisp editor already holds the lock. Idempotent: a second call on a
    /// store that already holds the lock is a no-op success.
    pub fn acquire_lock(&mut self) -> io::Result<()> {
        if self.lock.is_some() {
            return Ok(());
        }
        let file = acquire_lock(&self.data_root)?;
        self.lock = Some(file);
        Ok(())
    }

    /// The store's data root directory (holds `notes/`, `media/`, `drafts/`,
    /// `trash/`, `aliases`, and `groups`).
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

    /// Path to the session-state file (last-active note id).
    pub fn session_path(&self) -> PathBuf {
        self.config_root.join("session")
    }

    /// Load the last-saved session: the id of the note that was active when
    /// the session was saved. Returns `None` if no session file exists
    /// (first launch) or the id is stale (trashed / deleted since the
    /// session was saved — silently filtered).
    ///
    /// Legacy format note: previous versions persisted a `working=` line
    /// listing the window's Working set. That concept is gone; the line is
    /// ignored when present so old session files migrate cleanly.
    pub fn load_session(&self) -> Option<NoteId> {
        let Ok(text) = fs::read_to_string(self.session_path()) else {
            return None;
        };
        let mut current = None;
        for line in text.lines() {
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            if key.trim() == "current" {
                let val = val.trim();
                if !val.is_empty() {
                    if let Some(id) = NoteId::parse(val) {
                        if self.path_for(id).exists() {
                            current = Some(id);
                        }
                    }
                }
            }
        }
        current
    }

    /// Persist the session atomically: the currently-active note id.
    /// Called whenever the active note changes so a restart always
    /// restores the user's last context.
    pub fn save_session(&self, current: Option<NoteId>) -> io::Result<()> {
        let current_str = current.map(|id| id.encode_base32()).unwrap_or_default();
        let body = format!("current={current_str}\n");
        fsutil::write_atomic(&self.session_path(), body.as_bytes())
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

    /// Path of the groups file at the data root. Holds user-defined note
    /// groups (see [`Groups`]).
    pub fn groups_path(&self) -> PathBuf {
        self.data_root.join("groups")
    }

    /// Load the group map from disk (empty if missing/unreadable).
    pub fn load_groups(&self) -> Groups {
        Groups::load(self.groups_path())
    }

    /// Persist the group map atomically at the data root.
    pub fn save_groups(&self, groups: &Groups) -> io::Result<()> {
        groups.save(self.groups_path())
    }

    /// Add `id` to group `name` (creating the group if absent) and persist the
    /// map. Returns `true` when the membership was newly added.
    pub fn add_to_group(&self, name: &str, id: NoteId, groups: &mut Groups) -> io::Result<bool> {
        let added = groups.add(name, id);
        self.save_groups(groups)?;
        Ok(added)
    }

    /// Remove `id` from group `name` and persist the map. The group is
    /// auto-evicted if it becomes empty. Returns `true` when a membership was
    /// actually removed.
    pub fn remove_from_group(
        &self,
        name: &str,
        id: NoteId,
        groups: &mut Groups,
    ) -> io::Result<bool> {
        let removed = groups.remove(name, id);
        self.save_groups(groups)?;
        Ok(removed)
    }

    /// Create an empty group `name` and persist the map. No-op (returns
    /// `false`) when the group already exists or the name is empty.
    pub fn create_group(&self, name: &str, groups: &mut Groups) -> io::Result<bool> {
        let created = groups.create(name);
        self.save_groups(groups)?;
        Ok(created)
    }

    /// Rename group `old` to `new` and persist the map.
    pub fn rename_group(&self, old: &str, new: &str, groups: &mut Groups) -> io::Result<bool> {
        let renamed = groups.rename(old, new);
        self.save_groups(groups)?;
        Ok(renamed)
    }

    /// Delete group `name` and persist the map. Returns `true` when a group
    /// was actually removed.
    pub fn delete_group(&self, name: &str, groups: &mut Groups) -> io::Result<bool> {
        let deleted = groups.delete(name);
        self.save_groups(groups)?;
        Ok(deleted)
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
        fsutil::write_atomic(&path, body.as_bytes())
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
            fsutil::write_atomic(&path, bytes)?;
        }
        Ok(format!("media/{name}"))
    }

    /// Resolve a note-relative media reference (`media/<name>`) to an absolute
    /// path under the store, or `None` if the reference escapes `media_dir`.
    ///
    /// References are confined to a single path component inside `media_dir`:
    /// `..`, absolute paths, and nested separators are rejected so a note body
    /// containing `![](media/../../etc/passwd)` cannot read files outside the
    /// store. Legitimate references are always `media/<hash>.<ext>`, so a
    /// single normal component is the full valid set.
    pub fn media_path(&self, reference: &str) -> Option<PathBuf> {
        let name = reference.strip_prefix("media/").unwrap_or(reference);
        let mut comps = Path::new(name).components();
        let first = comps.next();
        let is_safe = matches!(first, Some(Component::Normal(_)))
            && comps.next().is_none()
            && !name.is_empty();
        if is_safe {
            Some(self.media_dir.join(name))
        } else {
            None
        }
    }

    /// Read a media blob by its note-relative reference. Returns `NotFound`
    /// for references that would escape `media_dir` (see [`Self::media_path`]).
    pub fn read_media(&self, reference: &str) -> io::Result<Vec<u8>> {
        let path = self.media_path(reference).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "media reference escapes the store's media directory",
            )
        })?;
        fs::read(path)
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
        fsutil::write_atomic(&path, note.body.as_bytes())?;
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

    /// Restore a note from the trash back into the active notes directory.
    /// Missing trashed notes are not an error. The note keeps its original
    /// `<id>.md` filename so aliases and cross-references still match.
    pub fn restore(&self, id: NoteId) -> io::Result<()> {
        let src = self.trash_path_for(id);
        let dst = self.path_for(id);
        match fs::rename(&src, &dst) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Permanently delete a note from the trash. Missing notes are not an
    /// error. Use [`Store::delete`] for active notes; this only removes the
    /// trashed copy.
    pub fn delete_permanently(&self, id: NoteId) -> io::Result<()> {
        match fs::remove_file(self.trash_path_for(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Load a trashed note by id (reads from `trash_dir` instead of
    /// `notes_dir`). Used when the user previews a trashed note before
    /// deciding to restore or permanently delete it.
    pub fn load_trash(&self, id: NoteId) -> io::Result<Note> {
        let path = self.trash_path_for(id);
        let body = fs::read_to_string(&path)?;
        Ok(Note {
            id,
            body,
            created_ms: id.timestamp_ms(),
            modified_ms: file_modified_ms(&path).unwrap_or_else(|| id.timestamp_ms()),
        })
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
            // Fall back to scanning the body, using the cached copy when the
            // note hasn't changed since it was last read.
            if let Some(body) = self.cached_body(meta.id, meta.modified_ms) {
                if body.to_lowercase().contains(&needle) {
                    hits.push(meta);
                }
            }
        }
        Ok(hits)
    }

    /// Return note `id`'s body, reading from disk only when the cached copy
    /// is stale or absent (compared by `modified_ms`). Used by [`Self::search`]
    /// so repeated palette queries don't re-read every note file per keystroke.
    fn cached_body(&self, id: NoteId, modified_ms: u64) -> Option<String> {
        {
            let cache = self.body_cache.borrow();
            if let Some((m, body)) = cache.get(&id) {
                if *m == modified_ms {
                    return Some(body.clone());
                }
            }
        }
        let body = fs::read_to_string(self.path_for(id)).ok()?;
        self.body_cache
            .borrow_mut()
            .insert(id, (modified_ms, body.clone()));
        Some(body)
    }
}

/// First non-empty line of a note file, heading markers stripped — the
/// derived title. Reads only as far as the first non-empty line (and stops),
/// so a megabyte note costs a few bytes of I/O, not the whole file.
fn first_title(path: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let file = fs::File::open(path).ok()?;
    for line in BufReader::new(file).lines() {
        let line = line.ok()?;
        let t = line.trim_start_matches('#').trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

/// Acquire an advisory exclusive lock on the store's `.lock` file. The lock
/// is held for the lifetime of the returned `File` (stored in [`Store`]).
/// Fails with [`io::ErrorKind::WouldBlock`] (and a clear message) if another
/// wisp process already holds the lock, so callers can distinguish "locked"
/// from a genuine I/O failure.
fn acquire_lock(data_root: &Path) -> io::Result<fs::File> {
    use fs2::FileExt;
    let lock_path = data_root.join(".lock");
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    if let Err(e) = file.try_lock_exclusive() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "another wisp instance is already using this note store ({}): {e}",
                data_root.display()
            ),
        ));
    }
    Ok(file)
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
    fn restore_moves_note_back_to_active_list() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "# Hello\nbody".into();
        t.store.save(&mut n).unwrap();

        t.store.trash(n.id).unwrap();
        assert!(t.store.list_trash(&Aliases::new()).unwrap().len() == 1);

        // Restore: trash empties, active list has the note again, and the
        // body survives the round-trip.
        t.store.restore(n.id).unwrap();
        assert!(t.store.list_trash(&Aliases::new()).unwrap().is_empty());
        let loaded = t.store.load(n.id).unwrap();
        assert_eq!(loaded.body, "# Hello\nbody");
    }

    #[test]
    fn restore_is_idempotent_for_missing_trash() {
        let t = TempStore::new();
        let id = NoteId::new();
        // Restoring a note that was never trashed is a no-op.
        t.store.restore(id).unwrap();
    }

    #[test]
    fn delete_permanently_removes_trashed_note() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "x".into();
        t.store.save(&mut n).unwrap();
        t.store.trash(n.id).unwrap();

        // After permanent deletion the note is gone from trash and cannot
        // be loaded as either an active note or a trashed one.
        t.store.delete_permanently(n.id).unwrap();
        assert!(t.store.list_trash(&Aliases::new()).unwrap().is_empty());
        assert!(t.store.load_trash(n.id).is_err());
        assert!(t.store.load(n.id).is_err());
    }

    #[test]
    fn delete_permanently_is_idempotent() {
        let t = TempStore::new();
        let id = NoteId::new();
        t.store.delete_permanently(id).unwrap();
        t.store.delete_permanently(id).unwrap();
    }

    #[test]
    fn load_trash_reads_trashed_body() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "# Preview me\nin trash".into();
        t.store.save(&mut n).unwrap();
        t.store.trash(n.id).unwrap();

        let trashed = t.store.load_trash(n.id).unwrap();
        assert_eq!(trashed.body, "# Preview me\nin trash");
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
    fn groups_round_trip_through_store() {
        let t = TempStore::new();
        let id1 = NoteId::new();
        let id2 = NoteId::new();
        let mut groups = Groups::new();
        assert!(t.store.add_to_group("Project", id1, &mut groups).unwrap());
        assert!(t.store.add_to_group("Project", id2, &mut groups).unwrap());
        assert!(t.store.create_group("Reading List", &mut groups).unwrap());

        // Reload from disk — the file is the source of truth.
        let loaded = t.store.load_groups();
        assert_eq!(loaded.len(), 2);
        assert!(loaded.contains("Project", id1));
        assert!(loaded.contains("Project", id2));
        // Explicitly-created empty group persists.
        assert!(loaded.ids_in("Reading List").is_some());
        assert_eq!(loaded.ids_in("Reading List").map(|s| s.len()), Some(0));
    }

    #[test]
    fn remove_from_group_evicts_empty_group_on_disk() {
        let t = TempStore::new();
        let id = NoteId::new();
        let mut groups = Groups::new();
        t.store.add_to_group("Solo", id, &mut groups).unwrap();
        assert!(t.store.remove_from_group("Solo", id, &mut groups).unwrap());

        let loaded = t.store.load_groups();
        // Empty group is auto-evicted so the file/sidebar stay clean.
        assert!(loaded.ids_in("Solo").is_none());
        assert!(loaded.is_empty());
    }

    #[test]
    fn rename_and_delete_group_persist() {
        let t = TempStore::new();
        let id = NoteId::new();
        let mut groups = Groups::new();
        t.store.add_to_group("Old", id, &mut groups).unwrap();

        assert!(t.store.rename_group("Old", "New", &mut groups).unwrap());
        let loaded = t.store.load_groups();
        assert!(loaded.ids_in("Old").is_none());
        assert!(loaded.contains("New", id));

        assert!(t.store.delete_group("New", &mut groups).unwrap());
        let loaded = t.store.load_groups();
        assert!(loaded.is_empty());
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

    #[test]
    fn media_path_rejects_traversal() {
        let t = TempStore::new();
        // Legitimate content-addressed reference resolves inside media_dir.
        let legit = t.store.media_path("media/0123456789abcdef.png");
        assert_eq!(legit, Some(t.store.media_dir.join("0123456789abcdef.png")));

        // Parent-dir traversal must be rejected, not resolved outside the store.
        assert_eq!(t.store.media_path("media/../../../etc/passwd"), None);
        assert_eq!(t.store.media_path("../../etc/passwd"), None);
        // Absolute paths and nested separators are rejected too.
        assert_eq!(t.store.media_path("/etc/passwd"), None);
        assert_eq!(t.store.media_path("media/sub/dir/x.png"), None);
        assert_eq!(t.store.media_path("media/"), None);
        assert_eq!(t.store.media_path(""), None);

        // read_media surfaces the rejection as NotFound.
        let err = t.store.read_media("media/../../etc/passwd").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn acquire_lock_serialises_second_opener() {
        let mut t = TempStore::new();
        // First open acquires the lock.
        t.store.acquire_lock().unwrap();
        // A second store on the same data root must be refused.
        let mut second = Store::open(&t.root).unwrap();
        let err = second.acquire_lock().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn search_caches_bodies_across_queries() {
        let t = TempStore::new();
        let mut a = t.store.create();
        a.body = "# Todo\nbuy milk".into();
        t.store.save(&mut a).unwrap();

        // Two queries that both miss on title and fall through to the body.
        for q in ["buy", "milk", "buy"] {
            let hits = t.store.search(q, &Aliases::new()).unwrap();
            assert_eq!(hits.len(), 1, "query '{q}' should hit the body");
        }
        // The body cache now holds the note's body (read once, reused).
        let cache = t.store.body_cache.borrow();
        assert!(cache.contains_key(&a.id));
    }

    /// End-to-end crash-recovery at the store layer: a note is saved, unsaved
    /// edits are shadowed by `save_draft`, then the process "crashes" (the
    /// store is dropped without an explicit save). On reopen, the surviving
    /// draft must win over the stale saved body — mirroring what the editor's
    /// startup reconciliation does, without needing a GPU.
    #[test]
    fn crash_recovery_draft_wins_over_saved_body() {
        let root = std::env::temp_dir().join(format!("wisp-recover-{}", NoteId::new()));

        // --- session 1: save, then dirty edits get shadow-drafted ----------
        {
            let store = Store::open(&root).unwrap();
            let mut n = store.create();
            n.body = "# First\nsaved body".into();
            store.save(&mut n).unwrap();
            let id = n.id;
            // User keeps typing; autosave shadows the in-flight body.
            let newer = "# First\nNEWER unsaved edits";
            assert_ne!(newer, n.body);
            store.save_draft(id, newer).unwrap();
            // The saved note on disk still holds the *old* body…
            assert_eq!(store.load(id).unwrap().body, "# First\nsaved body");
            // …but the draft is on disk and survives the (dropped) session.
            assert_eq!(store.load_draft(id).as_deref(), Some(newer));
            // `store` drops here — no explicit save of the newer body.
        }

        // --- session 2: reopen and reconcile ------------------------------
        {
            let store = Store::open(&root).unwrap();
            // A non-empty drafts dir is exactly the "we crashed mid-edit" signal.
            let drafts = store.list_drafts().unwrap();
            assert_eq!(drafts.len(), 1, "the shadow draft survived the crash");
            let id = drafts[0];

            let saved_body = store.load(id).unwrap().body;
            let draft_body = store.load_draft(id).expect("draft present");
            // The reconciliation the editor performs: prefer the draft.
            assert_ne!(saved_body, draft_body);
            let recovered_body = draft_body.clone();
            assert_eq!(recovered_body, "# First\nNEWER unsaved edits");

            // After an explicit save, the draft is reaped and the body sticks.
            let mut n = store.load(id).unwrap();
            n.body = draft_body;
            store.save(&mut n).unwrap();
            store.discard_draft(id).unwrap();
            assert!(store.load_draft(id).is_none());
            assert_eq!(store.load(id).unwrap().body, "# First\nNEWER unsaved edits");
        }

        let _ = fs::remove_dir_all(&root);
    }
}

//! The auto-managed note store.
//!
//! wisp's promise is that the user never files anything. The store owns
//! persistence: it mints ids, writes notes to a SQLite database, moves discarded
//! notes to a trashed state, lists them most-recent-first, and searches them.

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
use wisp_store::Db;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteMeta {
    pub id: NoteId,
    pub title: String,
    pub alias: Option<String>,
    pub created_ms: u64,
    pub modified_ms: u64,
}

impl NoteMeta {
    pub fn display_title(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.title)
    }
}

pub struct Store {
    data_root: PathBuf,
    config_root: PathBuf,
    media_dir: PathBuf,
    drafts_dir: PathBuf,
    #[allow(dead_code)]
    lock: Option<fs::File>,
    db: Db,
}

impl Store {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Store> {
        let root = root.as_ref().to_path_buf();
        Self::open_with_config(&root, &root)
    }

    pub fn open_default() -> io::Result<Store> {
        let (data, config) = default_dirs()?;
        Self::open_with_config(&data, &config)
    }

    pub fn open_with_config(
        data_root: impl AsRef<Path>,
        config_root: impl AsRef<Path>,
    ) -> io::Result<Store> {
        let data_root = data_root.as_ref().to_path_buf();
        let config_root = config_root.as_ref().to_path_buf();
        let media_dir = data_root.join("media");
        let drafts_dir = data_root.join("drafts");
        fs::create_dir_all(&media_dir)?;
        fs::create_dir_all(&drafts_dir)?;
        fs::create_dir_all(&config_root)?;
        
        let db_path = data_root.join("wisp.db");
        let db = Db::open(&db_path).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;

        Ok(Store {
            data_root,
            config_root,
            media_dir,
            drafts_dir,
            lock: None,
            db,
        })
    }

    pub fn acquire_lock(&mut self) -> io::Result<()> {
        if self.lock.is_some() {
            return Ok(());
        }
        let file = acquire_lock(&self.data_root)?;
        self.lock = Some(file);
        Ok(())
    }

    pub fn data_root(&self) -> &Path { &self.data_root }
    pub fn config_root(&self) -> &Path { &self.config_root }
    pub fn settings_path(&self) -> PathBuf { self.config_root.join("settings") }
    fn legacy_settings_path(&self) -> PathBuf { self.data_root.join("settings") }
    pub fn aliases_path(&self) -> PathBuf { self.data_root.join("aliases") }
    pub fn session_path(&self) -> PathBuf { self.config_root.join("session") }

    pub fn load_session(&self) -> Option<NoteId> {
        let Ok(text) = fs::read_to_string(self.session_path()) else { return None; };
        let mut current = None;
        for line in text.lines() {
            let Some((key, val)) = line.split_once('=') else { continue; };
            if key.trim() == "current" {
                let val = val.trim();
                if !val.is_empty() {
                    if let Some(id) = NoteId::parse(val) {
                        if self.db.load_note_body(&id.to_string()).is_ok_and(|b| b.is_some()) {
                            current = Some(id);
                        }
                    }
                }
            }
        }
        current
    }

    pub fn save_session(&self, current: Option<NoteId>) -> io::Result<()> {
        let current_str = current.map(|id| id.encode_base32()).unwrap_or_default();
        let body = format!("current={current_str}
");
        fsutil::write_atomic(&self.session_path(), body.as_bytes())
    }

    pub fn load_settings(&self) -> Settings {
        let path = self.settings_path();
        if path.exists() { return Settings::load(path); }
        Settings::load(self.legacy_settings_path())
    }
    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> { settings.save(self.settings_path()) }
    pub fn load_aliases(&self) -> Aliases { Aliases::load(self.aliases_path()) }
    pub fn save_aliases(&self, aliases: &Aliases) -> io::Result<()> { aliases.save(self.aliases_path()) }
    pub fn set_alias(&self, id: NoteId, alias: &str, aliases: &mut Aliases) -> io::Result<()> { aliases.set(id, alias); self.save_aliases(aliases) }
    pub fn clear_alias(&self, id: NoteId, aliases: &mut Aliases) -> io::Result<()> { aliases.clear(id); self.save_aliases(aliases) }
    pub fn groups_path(&self) -> PathBuf { self.data_root.join("groups") }
    pub fn load_groups(&self) -> Groups { Groups::load(self.groups_path()) }
    pub fn save_groups(&self, groups: &Groups) -> io::Result<()> { groups.save(self.groups_path()) }
    pub fn add_to_group(&self, name: &str, id: NoteId, groups: &mut Groups) -> io::Result<bool> { let added = groups.add(name, id); self.save_groups(groups)?; Ok(added) }
    pub fn remove_from_group(&self, name: &str, id: NoteId, groups: &mut Groups) -> io::Result<bool> { let removed = groups.remove(name, id); self.save_groups(groups)?; Ok(removed) }
    pub fn create_group(&self, name: &str, groups: &mut Groups) -> io::Result<bool> { let created = groups.create(name); self.save_groups(groups)?; Ok(created) }
    pub fn rename_group(&self, old: &str, new: &str, groups: &mut Groups) -> io::Result<bool> { let renamed = groups.rename(old, new); self.save_groups(groups)?; Ok(renamed) }
    pub fn delete_group(&self, name: &str, groups: &mut Groups) -> io::Result<bool> { let deleted = groups.delete(name); self.save_groups(groups)?; Ok(deleted) }

    pub fn notes_dir(&self) -> &Path { &self.data_root }
    pub fn trash_dir(&self) -> &Path { &self.data_root }
    pub fn media_dir(&self) -> &Path { &self.media_dir }
    pub fn drafts_dir(&self) -> &Path { &self.drafts_dir }
    fn draft_path(&self, id: NoteId) -> PathBuf { self.drafts_dir.join(format!("{id}.md")) }

    pub fn save_draft(&self, id: NoteId, body: &str) -> io::Result<()> {
        let path = self.draft_path(id);
        if body.trim().is_empty() { return self.discard_draft(id); }
        fsutil::write_atomic(&path, body.as_bytes())
    }
    pub fn load_draft(&self, id: NoteId) -> Option<String> { fs::read_to_string(self.draft_path(id)).ok() }
    pub fn discard_draft(&self, id: NoteId) -> io::Result<()> {
        match fs::remove_file(self.draft_path(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    pub fn list_drafts(&self) -> io::Result<Vec<NoteId>> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.drafts_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") { continue; }
            if let Some(id) = path.file_stem().and_then(|s| s.to_str()).and_then(NoteId::parse) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub fn add_media(&self, bytes: &[u8], ext: &str) -> io::Result<String> {
        let name = format!("{:016x}.{}", content_hash(bytes), ext);
        let path = self.media_dir.join(&name);
        if !path.exists() { fsutil::write_atomic(&path, bytes)?; }
        Ok(format!("media/{name}"))
    }
    pub fn media_path(&self, reference: &str) -> Option<PathBuf> {
        let name = reference.strip_prefix("media/").unwrap_or(reference);
        let mut comps = Path::new(name).components();
        let first = comps.next();
        let is_safe = matches!(first, Some(Component::Normal(_))) && comps.next().is_none() && !name.is_empty();
        if is_safe { Some(self.media_dir.join(name)) } else { None }
    }
    pub fn read_media(&self, reference: &str) -> io::Result<Vec<u8>> {
        let path = self.media_path(reference).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "escapes media_dir"))?;
        fs::read(path)
    }

    pub fn create(&self) -> Note { Note::new() }

    pub fn save(&self, note: &mut Note) -> io::Result<()> {
        if note.is_empty() {
            self.db.delete_permanently(&note.id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            return Ok(());
        }
        let now = now_ms();
        if note.modified_ms == 0 {
            note.modified_ms = now;
        }
        // Force update to modified ms when saving
        note.modified_ms = now;
        self.db.save_note(&note.id.to_string(), note.created_ms, note.modified_ms, &note.body).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn load(&self, id: NoteId) -> io::Result<Note> {
        let body = self.db.load_note_body(&id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Note not found"))?;
        let modified_ms = self.db.get_modified_ms(&id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?.unwrap_or(id.timestamp_ms());
        Ok(Note {
            id,
            body,
            created_ms: id.timestamp_ms(),
            modified_ms,
        })
    }

    pub fn trash(&self, id: NoteId) -> io::Result<()> {
        self.db.trash_note(&id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn delete(&self, id: NoteId) -> io::Result<()> {
        self.db.delete_permanently(&id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn restore(&self, id: NoteId) -> io::Result<()> {
        self.db.restore_note(&id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn delete_permanently(&self, id: NoteId) -> io::Result<()> {
        self.db.delete_permanently(&id.to_string()).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn load_trash(&self, id: NoteId) -> io::Result<Note> {
        self.load(id)
    }

    fn list_from_db(&self, aliases: &Aliases, trashed: bool) -> io::Result<Vec<NoteMeta>> {
        let mut metas = Vec::new();
        let rows = self.db.list_notes(trashed).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        for (id_str, created_ms, modified_ms, body) in rows {
            if let Some(id) = NoteId::parse(&id_str) {
                let title = first_title_from_string(&body).unwrap_or_else(|| "Untitled".to_string());
                let alias = aliases.get(id).map(|s| s.to_string());
                metas.push(NoteMeta {
                    id,
                    title,
                    alias,
                    created_ms,
                    modified_ms,
                });
            }
        }
        Ok(metas)
    }

    pub fn list(&self, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        self.list_from_db(aliases, false)
    }

    pub fn list_trash(&self, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        self.list_from_db(aliases, true)
    }

    pub fn search(&self, query: &str, aliases: &Aliases) -> io::Result<Vec<NoteMeta>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() { return self.list(aliases); }
        let mut hits = Vec::new();
        for meta in self.list(aliases)? {
            let in_alias = meta.alias.as_deref().map(|a| a.to_lowercase().contains(&needle)).unwrap_or(false);
            if in_alias || meta.title.to_lowercase().contains(&needle) {
                hits.push(meta);
                continue;
            }
            if let Ok(Some(doc)) = self.db.load_doc(&meta.id.to_string()) {
                let mut found = false;
                for &child_id in doc.children(doc.root()) {
                    if doc.get(child_id).text().to_lowercase().contains(&needle) {
                        found = true;
                        break;
                    }
                }
                if found {
                    hits.push(meta);
                }
            }
        }
        Ok(hits)
    }
}

fn first_title_from_string(body: &str) -> Option<String> {
    for line in body.lines() {
        let t = line.trim_start_matches('#').trim();
        if !t.is_empty() { return Some(t.to_string()); }
    }
    None
}

fn acquire_lock(data_root: &Path) -> io::Result<fs::File> {
    use fs2::FileExt;
    let lock_path = data_root.join(".lock");
    let file = fs::OpenOptions::new().write(true).create(true).truncate(false).open(&lock_path)?;
    if let Err(e) = file.try_lock_exclusive() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("another wisp instance is already using this note store ({}): {e}", data_root.display()),
        ));
    }
    Ok(file)
}

fn content_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn default_dirs() -> io::Result<(PathBuf, PathBuf)> {
    let dirs = directories::ProjectDirs::from("", "", "wisp").ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "could not determine platform home directory")
    })?;
    Ok((dirs.data_dir().to_path_buf(), dirs.config_dir().to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        n.body = "# Title
body text".to_string();
        t.store.save(&mut n).unwrap();

        let loaded = t.store.load(n.id).unwrap();
        assert_eq!(loaded.id, n.id);
        assert_eq!(loaded.body, "# Title
body text");
        assert_eq!(loaded.title(), "Title");
    }

    #[test]
    fn saving_empty_note_removes_it() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "scratch".to_string();
        t.store.save(&mut n).unwrap();
        assert!(t.store.load(n.id).is_ok());

        n.body = "   
".to_string();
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

        b.modified_ms = a.modified_ms + 100;
        t.store.save(&mut b).unwrap();

        let list = t.store.list(&Aliases::new()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, b.id);
        assert_eq!(list[1].id, a.id);
    }
}

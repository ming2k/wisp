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

const LEGACY_SIDECARS_IMPORTED: &str = "legacy_sidecars_imported";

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
        if let Err(e) = self.import_legacy_sidecars() {
            self.lock = None;
            return Err(e);
        }
        Ok(())
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }
    pub fn config_root(&self) -> &Path {
        &self.config_root
    }
    pub fn settings_path(&self) -> PathBuf {
        self.config_root.join("settings")
    }
    fn legacy_settings_path(&self) -> PathBuf {
        self.data_root.join("settings")
    }
    pub fn aliases_path(&self) -> PathBuf {
        self.data_root.join("aliases")
    }
    pub fn session_path(&self) -> PathBuf {
        self.config_root.join("session")
    }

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
                        if self
                            .db
                            .note_is_trashed(&id.to_string())
                            .is_ok_and(|trashed| trashed == Some(false))
                        {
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
        let body = format!(
            "current={current_str}
"
        );
        fsutil::write_atomic(&self.session_path(), body.as_bytes())
    }

    pub fn load_settings(&self) -> Settings {
        let path = self.settings_path();
        if path.exists() {
            return Settings::load(path);
        }
        Settings::load(self.legacy_settings_path())
    }
    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        settings.save(self.settings_path())
    }
    pub fn load_aliases(&self) -> Aliases {
        match self.db.load_aliases() {
            Ok(rows) => {
                let mut aliases = Aliases::new();
                for (id_str, alias) in rows {
                    if let Some(id) = NoteId::parse(&id_str) {
                        aliases.set(id, &alias);
                    }
                }
                aliases
            }
            Err(e) => {
                log::warn!("could not load aliases from db: {e}");
                Aliases::new()
            }
        }
    }
    pub fn save_aliases(&self, aliases: &Aliases) -> io::Result<()> {
        let rows: Vec<(String, String)> = aliases
            .iter()
            .map(|(id, alias)| (id.to_string(), alias.to_string()))
            .collect();
        self.db
            .save_aliases(&rows)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }
    pub fn set_alias(&self, id: NoteId, alias: &str, aliases: &mut Aliases) -> io::Result<()> {
        aliases.set(id, alias);
        self.save_aliases(aliases)
    }
    pub fn clear_alias(&self, id: NoteId, aliases: &mut Aliases) -> io::Result<()> {
        aliases.clear(id);
        self.save_aliases(aliases)
    }
    pub fn groups_path(&self) -> PathBuf {
        self.data_root.join("groups")
    }
    pub fn load_groups(&self) -> Groups {
        match self.db.load_groups() {
            Ok(rows) => {
                let mut groups = Groups::new();
                for (name, ids) in rows {
                    groups.create(&name);
                    for id_str in ids {
                        if let Some(id) = NoteId::parse(&id_str) {
                            groups.add(&name, id);
                        }
                    }
                }
                groups
            }
            Err(e) => {
                log::warn!("could not load groups from db: {e}");
                Groups::new()
            }
        }
    }
    pub fn save_groups(&self, groups: &Groups) -> io::Result<()> {
        let rows: Vec<(String, Vec<String>)> = groups
            .iter()
            .map(|(name, ids)| {
                (
                    name.to_string(),
                    ids.iter().map(|id| id.to_string()).collect(),
                )
            })
            .collect();
        self.db
            .save_groups(&rows)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }
    pub fn add_to_group(&self, name: &str, id: NoteId, groups: &mut Groups) -> io::Result<bool> {
        let added = groups.add(name, id);
        self.save_groups(groups)?;
        Ok(added)
    }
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
    pub fn create_group(&self, name: &str, groups: &mut Groups) -> io::Result<bool> {
        let created = groups.create(name);
        self.save_groups(groups)?;
        Ok(created)
    }
    pub fn rename_group(&self, old: &str, new: &str, groups: &mut Groups) -> io::Result<bool> {
        let renamed = groups.rename(old, new);
        self.save_groups(groups)?;
        Ok(renamed)
    }
    pub fn delete_group(&self, name: &str, groups: &mut Groups) -> io::Result<bool> {
        let deleted = groups.delete(name);
        self.save_groups(groups)?;
        Ok(deleted)
    }

    pub fn notes_dir(&self) -> &Path {
        &self.data_root
    }
    pub fn trash_dir(&self) -> &Path {
        &self.data_root
    }
    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }
    pub fn drafts_dir(&self) -> &Path {
        &self.drafts_dir
    }

    fn import_legacy_sidecars(&self) -> io::Result<()> {
        let imported = self
            .db
            .get_meta(LEGACY_SIDECARS_IMPORTED)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        if imported.as_deref() == Some("1") {
            return Ok(());
        }

        let aliases_path = self.aliases_path();
        if aliases_path.exists() {
            let aliases = Aliases::load(&aliases_path);
            self.save_aliases(&aliases)?;
        }

        let groups_path = self.groups_path();
        if groups_path.exists() {
            let groups = Groups::load(&groups_path);
            self.save_groups(&groups)?;
        }

        if self.drafts_dir.exists() {
            for entry in fs::read_dir(&self.drafts_dir)? {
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
                    continue;
                };
                match fs::read_to_string(&path) {
                    Ok(body) if !body.trim().is_empty() => self.save_draft(id, &body)?,
                    Ok(_) => {}
                    Err(e) => log::warn!("could not import legacy draft {}: {e}", path.display()),
                }
            }
        }

        self.db
            .set_meta(LEGACY_SIDECARS_IMPORTED, "1")
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        self.cleanup_legacy_sidecars();
        Ok(())
    }

    fn cleanup_legacy_sidecars(&self) {
        for path in [self.aliases_path(), self.groups_path()] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("could not remove legacy sidecar {}: {e}", path.display()),
            }
        }

        let Ok(entries) = fs::read_dir(&self.drafts_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Err(e) = fs::remove_file(&path) {
                    log::warn!("could not remove legacy draft {}: {e}", path.display());
                }
            }
        }
        match fs::remove_dir(&self.drafts_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(e) => log::warn!(
                "could not remove legacy drafts dir {}: {e}",
                self.drafts_dir.display()
            ),
        }
    }

    pub fn save_draft(&self, id: NoteId, body: &str) -> io::Result<()> {
        if body.trim().is_empty() {
            return self.discard_draft(id);
        }
        self.db
            .save_draft(&id.to_string(), body, now_ms())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }
    pub fn load_draft(&self, id: NoteId) -> Option<String> {
        self.db.load_draft(&id.to_string()).ok().flatten()
    }
    pub fn discard_draft(&self, id: NoteId) -> io::Result<()> {
        self.db
            .discard_draft(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }
    pub fn list_drafts(&self) -> io::Result<Vec<NoteId>> {
        let rows = self
            .db
            .list_drafts()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(rows
            .into_iter()
            .filter_map(|id| NoteId::parse(&id))
            .collect())
    }

    pub fn add_media(&self, bytes: &[u8], ext: &str) -> io::Result<String> {
        let name = format!("{:016x}.{}", content_hash(bytes), ext);
        let path = self.media_dir.join(&name);
        if !path.exists() {
            fsutil::write_atomic(&path, bytes)?;
        }
        Ok(format!("media/{name}"))
    }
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
    pub fn read_media(&self, reference: &str) -> io::Result<Vec<u8>> {
        let path = self
            .media_path(reference)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "escapes media_dir"))?;
        fs::read(path)
    }

    pub fn create(&self) -> Note {
        Note::new()
    }

    pub fn save(&self, note: &mut Note) -> io::Result<()> {
        if note.is_empty() {
            self.db
                .delete_permanently(&note.id.to_string())
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            self.discard_draft(note.id)?;
            return Ok(());
        }
        let now = now_ms();
        if note.modified_ms == 0 {
            note.modified_ms = now;
        }
        // Force update to modified ms when saving
        note.modified_ms = now;
        self.db
            .save_note(
                &note.id.to_string(),
                note.created_ms,
                note.modified_ms,
                &note.body,
            )
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn load(&self, id: NoteId) -> io::Result<Note> {
        let body = self
            .db
            .load_note_body(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Note not found"))?;
        let modified_ms = self
            .db
            .get_modified_ms(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?
            .unwrap_or(id.timestamp_ms());
        Ok(Note {
            id,
            body,
            created_ms: id.timestamp_ms(),
            modified_ms,
        })
    }

    pub fn trash(&self, id: NoteId) -> io::Result<()> {
        self.db
            .trash_note(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn delete(&self, id: NoteId) -> io::Result<()> {
        self.db
            .delete_permanently(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        self.discard_draft(id)?;
        Ok(())
    }

    pub fn restore(&self, id: NoteId) -> io::Result<()> {
        self.db
            .restore_note(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        Ok(())
    }

    pub fn delete_permanently(&self, id: NoteId) -> io::Result<()> {
        self.db
            .delete_permanently(&id.to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        self.discard_draft(id)?;
        Ok(())
    }

    pub fn load_trash(&self, id: NoteId) -> io::Result<Note> {
        self.load(id)
    }

    fn list_from_db(&self, aliases: &Aliases, trashed: bool) -> io::Result<Vec<NoteMeta>> {
        let mut metas = Vec::new();
        let rows = self
            .db
            .list_notes(trashed)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        for (id_str, created_ms, modified_ms, body) in rows {
            if let Some(id) = NoteId::parse(&id_str) {
                let title =
                    first_title_from_string(&body).unwrap_or_else(|| "Untitled".to_string());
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
        if needle.is_empty() {
            return self.list(aliases);
        }
        let mut hits = Vec::new();
        for meta in self.list(aliases)? {
            let in_alias = meta
                .alias
                .as_deref()
                .map(|a| a.to_lowercase().contains(&needle))
                .unwrap_or(false);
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
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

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

fn content_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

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
body text"
            .to_string();
        t.store.save(&mut n).unwrap();

        let loaded = t.store.load(n.id).unwrap();
        assert_eq!(loaded.id, n.id);
        assert_eq!(
            loaded.body,
            "# Title
body text"
        );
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
"
        .to_string();
        t.store.save(&mut n).unwrap();
        assert!(t.store.load(n.id).is_err());
        assert!(t.store.list(&Aliases::new()).unwrap().is_empty());
    }

    #[test]
    fn session_ignores_trashed_current_note() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "# Trashed".to_string();
        t.store.save(&mut n).unwrap();
        t.store.save_session(Some(n.id)).unwrap();

        assert_eq!(t.store.load_session(), Some(n.id));
        t.store.trash(n.id).unwrap();

        assert_eq!(t.store.load_session(), None);
    }

    #[test]
    fn permanent_delete_removes_note_metadata() {
        let t = TempStore::new();
        let mut n = t.store.create();
        n.body = "# Gone".to_string();
        t.store.save(&mut n).unwrap();

        let mut aliases = Aliases::new();
        t.store.set_alias(n.id, "Pinned title", &mut aliases).unwrap();
        let mut groups = Groups::new();
        t.store.add_to_group("Pinned", n.id, &mut groups).unwrap();
        t.store.save_draft(n.id, "draft body").unwrap();

        t.store.delete_permanently(n.id).unwrap();

        assert!(t.store.load(n.id).is_err());
        assert_eq!(t.store.load_aliases().get(n.id), None);
        assert!(!t.store.load_groups().contains("Pinned", n.id));
        assert_eq!(t.store.load_draft(n.id), None);
    }

    #[test]
    fn list_is_most_recently_modified_first() {
        let t = TempStore::new();
        let mut a = t.store.create();
        a.body = "# Alpha".into();
        t.store.save(&mut a).unwrap();
        let mut b = t.store.create();
        b.body = "# Beta".into();
        for _ in 0..16 {
            t.store.save(&mut b).unwrap();
            if b.modified_ms > a.modified_ms {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(b.modified_ms > a.modified_ms);

        let list = t.store.list(&Aliases::new()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, b.id);
        assert_eq!(list[1].id, a.id);
    }

    #[test]
    fn aliases_groups_and_drafts_persist_in_db() {
        let t = TempStore::new();
        let id = NoteId::new();

        let mut aliases = Aliases::new();
        t.store.set_alias(id, "Project", &mut aliases).unwrap();
        assert_eq!(t.store.load_aliases().get(id), Some("Project"));
        assert!(!t.store.aliases_path().exists());

        let mut groups = Groups::new();
        assert!(t.store.create_group("Pinned", &mut groups).unwrap());
        assert!(t.store.add_to_group("Pinned", id, &mut groups).unwrap());
        let loaded_groups = t.store.load_groups();
        assert!(loaded_groups.contains("Pinned", id));
        assert!(!t.store.groups_path().exists());

        t.store.save_draft(id, "unsaved body").unwrap();
        assert_eq!(t.store.load_draft(id), Some("unsaved body".to_string()));
        assert_eq!(t.store.list_drafts().unwrap(), vec![id]);
        assert!(!t.store.drafts_dir().exists());

        t.store.discard_draft(id).unwrap();
        assert_eq!(t.store.load_draft(id), None);
    }

    #[test]
    fn legacy_sidecars_import_once_then_stop_overwriting_db() {
        let root = std::env::temp_dir().join(format!("wisp-legacy-{}", NoteId::new()));
        fs::create_dir_all(root.join("drafts")).unwrap();
        let id = NoteId::new();

        let mut aliases = Aliases::new();
        aliases.set(id, "Legacy Alias");
        aliases.save(root.join("aliases")).unwrap();

        let mut groups = Groups::new();
        groups.add("Legacy Group", id);
        groups.save(root.join("groups")).unwrap();

        fs::write(root.join("drafts").join(format!("{id}.md")), "legacy draft").unwrap();

        let mut store = Store::open(&root).unwrap();
        store.acquire_lock().unwrap();
        assert_eq!(store.load_aliases().get(id), Some("Legacy Alias"));
        assert!(store.load_groups().contains("Legacy Group", id));
        assert_eq!(store.load_draft(id), Some("legacy draft".to_string()));
        assert!(!store.aliases_path().exists());
        assert!(!store.groups_path().exists());
        assert!(!store.drafts_dir().exists());

        let mut aliases = store.load_aliases();
        store.clear_alias(id, &mut aliases).unwrap();
        let mut old_aliases = Aliases::new();
        old_aliases.set(id, "Should Not Return");
        old_aliases.save(root.join("aliases")).unwrap();
        drop(store);

        let mut reopened = Store::open(&root).unwrap();
        reopened.acquire_lock().unwrap();
        assert_eq!(reopened.load_aliases().get(id), None);
        fs::remove_dir_all(&root).ok();
    }
}

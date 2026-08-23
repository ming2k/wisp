use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::time::Duration;
use wisp_doc::Doc;
use wisp_md::doc::parse_md;

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open<P: AsRef<Path>>(path: P) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        configure_connection(&conn)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS notes (
                id TEXT PRIMARY KEY,
                created_ms INTEGER,
                modified_ms INTEGER,
                trashed INTEGER DEFAULT 0,
                body TEXT
            );
            CREATE TABLE IF NOT EXISTS aliases (
                note_id TEXT PRIMARY KEY,
                alias TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS groups (
                name TEXT PRIMARY KEY
            );
            CREATE TABLE IF NOT EXISTS group_notes (
                group_name TEXT NOT NULL,
                note_id TEXT NOT NULL,
                PRIMARY KEY (group_name, note_id)
            );
            CREATE TABLE IF NOT EXISTS drafts (
                note_id TEXT PRIMARY KEY,
                body TEXT NOT NULL,
                updated_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS store_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )?;
        Ok(Self { conn })
    }

    fn transaction(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(&self.conn) {
            Ok(()) => match self.conn.execute_batch("COMMIT") {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = self.conn.execute_batch("ROLLBACK");
                    Err(e)
                }
            },
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn save_note(
        &self,
        id: &str,
        created_ms: u64,
        modified_ms: u64,
        body: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO notes (id, created_ms, modified_ms, trashed, body) 
             VALUES (?1, ?2, ?3, 0, ?4)
             ON CONFLICT(id) DO UPDATE SET modified_ms = ?3, trashed = 0, body = ?4",
            params![id, created_ms, modified_ms, body],
        )?;
        Ok(())
    }

    pub fn trash_note(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("UPDATE notes SET trashed = 1 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn restore_note(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("UPDATE notes SET trashed = 0 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_permanently(&self, id: &str) -> rusqlite::Result<()> {
        self.transaction(|conn| {
            conn.execute("DELETE FROM notes WHERE id = ?1", params![id])?;
            conn.execute("DELETE FROM aliases WHERE note_id = ?1", params![id])?;
            conn.execute("DELETE FROM group_notes WHERE note_id = ?1", params![id])?;
            conn.execute("DELETE FROM drafts WHERE note_id = ?1", params![id])?;
            Ok(())
        })
    }

    pub fn load_note_body(&self, id: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row("SELECT body FROM notes WHERE id = ?1", params![id], |row| {
                row.get(0)
            })
            .optional()
    }

    pub fn get_modified_ms(&self, id: &str) -> rusqlite::Result<Option<u64>> {
        self.conn
            .query_row(
                "SELECT modified_ms FROM notes WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn note_is_trashed(&self, id: &str) -> rusqlite::Result<Option<bool>> {
        self.conn
            .query_row(
                "SELECT trashed FROM notes WHERE id = ?1",
                params![id],
                |row| {
                    let trashed: i64 = row.get(0)?;
                    Ok(trashed != 0)
                },
            )
            .optional()
    }

    pub fn load_doc(&self, id: &str) -> rusqlite::Result<Option<Doc>> {
        let body: Option<String> = self.load_note_body(id)?;
        Ok(body.map(|b| parse_md(&b)))
    }

    pub fn list_notes(&self, trashed: bool) -> rusqlite::Result<Vec<(String, u64, u64, String)>> {
        let t = if trashed { 1 } else { 0 };
        let mut stmt = self.conn.prepare("SELECT id, created_ms, modified_ms, body FROM notes WHERE trashed = ?1 ORDER BY modified_ms DESC")?;
        let rows = stmt.query_map(params![t], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        let mut res = Vec::new();
        for r in rows {
            res.push(r?);
        }
        Ok(res)
    }

    pub fn load_aliases(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT note_id, alias FROM aliases ORDER BY note_id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut res = Vec::new();
        for r in rows {
            res.push(r?);
        }
        Ok(res)
    }

    pub fn save_aliases(&self, aliases: &[(String, String)]) -> rusqlite::Result<()> {
        self.transaction(|conn| {
            conn.execute("DELETE FROM aliases", [])?;
            let mut stmt = conn.prepare("INSERT INTO aliases (note_id, alias) VALUES (?1, ?2)")?;
            for (note_id, alias) in aliases {
                stmt.execute(params![note_id, alias])?;
            }
            Ok(())
        })
    }

    pub fn load_groups(&self) -> rusqlite::Result<Vec<(String, Vec<String>)>> {
        let mut stmt = self.conn.prepare("SELECT name FROM groups ORDER BY name")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut res = Vec::new();
        for row in rows {
            let name = row?;
            let mut note_stmt = self.conn.prepare(
                "SELECT note_id FROM group_notes WHERE group_name = ?1 ORDER BY note_id",
            )?;
            let note_rows = note_stmt.query_map(params![&name], |row| row.get::<_, String>(0))?;
            let mut ids = Vec::new();
            for note_row in note_rows {
                ids.push(note_row?);
            }
            res.push((name, ids));
        }
        Ok(res)
    }

    pub fn save_groups(&self, groups: &[(String, Vec<String>)]) -> rusqlite::Result<()> {
        self.transaction(|conn| {
            conn.execute("DELETE FROM group_notes", [])?;
            conn.execute("DELETE FROM groups", [])?;
            let mut group_stmt = conn.prepare("INSERT INTO groups (name) VALUES (?1)")?;
            let mut note_stmt =
                conn.prepare("INSERT INTO group_notes (group_name, note_id) VALUES (?1, ?2)")?;
            for (name, ids) in groups {
                group_stmt.execute(params![name])?;
                for id in ids {
                    note_stmt.execute(params![name, id])?;
                }
            }
            Ok(())
        })
    }

    pub fn save_draft(&self, note_id: &str, body: &str, updated_ms: u64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO drafts (note_id, body, updated_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(note_id) DO UPDATE SET body = ?2, updated_ms = ?3",
            params![note_id, body, updated_ms],
        )?;
        Ok(())
    }

    pub fn load_draft(&self, note_id: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT body FROM drafts WHERE note_id = ?1",
                params![note_id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn discard_draft(&self, note_id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM drafts WHERE note_id = ?1", params![note_id])?;
        Ok(())
    }

    pub fn list_drafts(&self) -> rusqlite::Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT note_id FROM drafts ORDER BY updated_ms DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut res = Vec::new();
        for r in rows {
            res.push(r?);
        }
        Ok(res)
    }

    pub fn get_meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM store_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO store_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

fn configure_connection(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_uses_explicit_safety_pragmas() {
        let path = std::env::temp_dir().join(format!("wisp-db-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let db = Db::open(&path).unwrap();

        let foreign_keys: i64 = db
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        let synchronous: i64 = db
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .unwrap();
        let busy_timeout_ms: i64 = db
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();

        assert_eq!(foreign_keys, 1);
        assert_eq!(synchronous, 2);
        assert!(busy_timeout_ms >= 5_000);

        drop(db);
        let _ = std::fs::remove_file(path);
    }
}

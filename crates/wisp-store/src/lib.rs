use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use wisp_doc::Doc;
use wisp_md::doc::parse_md;

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open<P: AsRef<Path>>(path: P) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS notes (
                id TEXT PRIMARY KEY,
                created_ms INTEGER,
                modified_ms INTEGER,
                trashed INTEGER DEFAULT 0,
                body TEXT
            )",
            [],
        )?;
        Ok(Self { conn })
    }

    pub fn save_note(&self, id: &str, created_ms: u64, modified_ms: u64, body: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO notes (id, created_ms, modified_ms, trashed, body) 
             VALUES (?1, ?2, ?3, 0, ?4)
             ON CONFLICT(id) DO UPDATE SET modified_ms = ?3, trashed = 0, body = ?4",
            params![id, created_ms, modified_ms, body],
        )?;
        Ok(())
    }

    pub fn trash_note(&self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE notes SET trashed = 1 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn restore_note(&self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE notes SET trashed = 0 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_permanently(&self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM notes WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn load_note_body(&self, id: &str) -> rusqlite::Result<Option<String>> {
        self.conn.query_row(
            "SELECT body FROM notes WHERE id = ?1",
            params![id],
            |row| row.get(0),
        ).optional()
    }

    
    pub fn get_modified_ms(&self, id: &str) -> rusqlite::Result<Option<u64>> {
        self.conn.query_row(
            "SELECT modified_ms FROM notes WHERE id = ?1",
            params![id],
            |row| row.get(0),
        ).optional()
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
}

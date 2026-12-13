//! SQLite persistence: connection lifecycle plus per-aggregate query modules.
//!
//! `Db` is defined here; each table group adds an inherent `impl Db` block in
//! its own module. Child modules may use the private `conn` field because it is
//! declared in this parent module.

mod agents;
mod cloud_sync;
mod mcp;
mod schema;
mod settings;
mod skills;
mod subscriptions;
mod usage;

use crate::paths::db_path;
use rusqlite::Connection;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportCursorRow {
    pub agent_id: String,
    pub source_key: String,
    pub file_size: i64,
    pub mtime_ms: i64,
    pub byte_offset: i64,
    pub state_json: String,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpsertUsageResult {
    pub inserted: usize,
    pub updated: usize,
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open() -> rusqlite::Result<Self> {
        let path = db_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(&path)?;
        let _ = conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;");
        let db = Self { conn };
        db.init()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_from_connection(conn)
    }

    #[cfg(test)]
    pub fn init_from_connection(conn: Connection) -> rusqlite::Result<Self> {
        let db = Self { conn };
        db.init()?;
        Ok(db)
    }
}

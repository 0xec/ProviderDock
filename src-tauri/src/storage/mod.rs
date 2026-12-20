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

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open() -> rusqlite::Result<Self> {
        let path = db_path();
        if let Some(parent) = path.parent() {
            let _ = crate::util::ensure_private_dir(parent);
        }
        let conn = Connection::open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(e) = conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;") {
            crate::logger::warn("providerdock.db", &format!("PRAGMA init failed: {}", e));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for suffix in ["-wal", "-shm"] {
                let side = std::path::PathBuf::from(format!("{}{}", path.display(), suffix));
                if side.exists() {
                    let _ = std::fs::set_permissions(&side, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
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

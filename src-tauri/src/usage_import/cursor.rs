//! Incremental scan cursor storage (SQLite-backed).

use crate::storage::{Db, ImportCursorRow};
use std::sync::Mutex;

/// 增量扫描游标存储抽象。
#[allow(dead_code)]
pub trait CursorStore {
    fn load(&self, agent_id: &str, source_key: &str) -> Option<ImportCursorRow>;
    fn save(&self, row: &ImportCursorRow);
}

/// 基于应用 SQLite 数据库的游标存储：每次读写仅短时间持锁，避免跨文件 I/O 阻塞。
pub struct DbCursorStore<'a> {
    pub db: &'a Mutex<Db>,
}

impl CursorStore for DbCursorStore<'_> {
    fn load(&self, agent_id: &str, source_key: &str) -> Option<ImportCursorRow> {
        let guard = self.db.lock().ok()?;
        guard
            .load_import_cursor(agent_id, source_key)
            .ok()
            .flatten()
    }

    fn save(&self, row: &ImportCursorRow) {
        if let Ok(guard) = self.db.lock() {
            let _ = guard.save_import_cursor(row);
        }
    }
}

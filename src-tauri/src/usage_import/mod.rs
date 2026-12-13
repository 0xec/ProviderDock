//! 本地用量日志采集框架与统一调度入口。
//!
//! 类型在 `types`，游标存储在 `cursor`，数据源接口在 `source`，调度在
//! `runner`；各 Agent 的解析器仍是同级模块。

pub mod antigravity;
pub mod claude_code;
pub mod claude_desktop;
pub mod codex;
pub mod grok_build;
pub mod jsonl;
pub mod omp;
pub mod opencode;
pub mod pi;
pub mod pricing;

mod cursor;
mod runner;
mod source;
mod types;

#[cfg(test)]
mod tests;

use crate::storage::ImportCursorRow;
use std::collections::HashMap;
use std::sync::Mutex;

pub use cursor::{CursorStore, DbCursorStore};
pub use runner::run_all;
pub use source::UsageSource;
pub use types::{AgentImportStats, DedupMode, ImportReport, LocalUsageRecord, ScanBatch};

/// 基于内存的游标存储，主要用于单元测试。
#[allow(dead_code)]
#[derive(Default)]
pub struct MemoryCursorStore {
    rows: Mutex<HashMap<(String, String), ImportCursorRow>>,
}

impl CursorStore for MemoryCursorStore {
    fn load(&self, agent_id: &str, source_key: &str) -> Option<ImportCursorRow> {
        self.rows
            .lock()
            .ok()
            .and_then(|map| map.get(&(agent_id.to_string(), source_key.to_string())).cloned())
    }

    fn save(&self, row: &ImportCursorRow) {
        if let Ok(mut map) = self.rows.lock() {
            map.insert(
                (row.agent_id.clone(), row.source_key.clone()),
                row.clone(),
            );
        }
    }
}

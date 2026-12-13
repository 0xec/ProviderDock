//! The per-Agent local usage source trait.

use super::cursor::CursorStore;
use super::{DedupMode, ScanBatch};

/// 各 Agent 实现的本地用量数据源 trait。
pub trait UsageSource: Send + Sync {
    /// 数据源对应的 Agent ID。
    #[allow(dead_code)]
    fn agent_id(&self) -> &'static str;

    /// 与网关记录的去重策略。
    fn dedup_mode(&self) -> DedupMode;

    /// 扫描并解析本地增量用量记录。
    ///
    /// - `since_ts_ms`: 仅采集该时间之后的记录（默认回溯 30 天）；
    /// - `settle_before_ts_ms`: 仅采集已落稳的记录（`now - 3000ms`），避免在途请求游标提前推进。
    fn scan(
        &self,
        cursors: &dyn CursorStore,
        since_ts_ms: i64,
        settle_before_ts_ms: i64,
    ) -> ScanBatch;
}

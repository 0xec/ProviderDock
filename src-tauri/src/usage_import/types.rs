//! Shared record, batch, and report types for local usage import.

use crate::protocol::ir::Usage;
use serde::Serialize;

/// 本地用量与网关记录的去重策略。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DedupMode {
    /// 不按时间窗与网关记录去重（仅靠 `ext_id` 幂等）。
    None,
    /// 按时间窗匹配同 Agent 网关记录（不校验 Token 数量）。
    TimeWindow { before_ms: i64, after_ms: i64 },
    /// 按时间窗 + Token 近似匹配同 Agent 网关记录。
    TimeWindowWithTokens { before_ms: i64, after_ms: i64 },
}

/// 单个本地用量解析记录（供写库与格式化使用）。
#[derive(Clone, Debug, Default)]
pub struct LocalUsageRecord {
    /// 幂等外部 ID，同一请求多次扫描保持稳定。
    pub ext_id: String,
    /// 所属 Agent ID。
    pub agent_id: String,
    /// 事件时间戳（毫秒）。
    pub ts_ms: i64,
    /// 模型名称。
    pub model: String,
    /// 可选订阅/提供商 hint，用于辅助费率与订阅名匹配。
    pub provider_hint: Option<String>,
    /// 可选显式订阅显示名称。
    pub sub_name: Option<String>,
    /// Token 用量及上游费用。
    pub usage: Usage,
    /// 可选生成总耗时（毫秒）。
    pub duration_ms: Option<i64>,
    /// 可选首 Token 延迟（毫秒）。
    pub ttft_ms: Option<i64>,
    /// 本地记录状态码（正常成功为 0；失败 >= 400）。
    pub status: i64,
    /// 错误信息（成功为空）。
    pub error_body: String,
}

/// 单个数据源一次增量扫描产出的批次。
#[derive(Clone, Debug, Default)]
pub struct ScanBatch {
    pub records: Vec<LocalUsageRecord>,
    pub warnings: Vec<String>,
}

/// 单个 Agent 的本地导入统计结果。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentImportStats {
    pub agent_id: String,
    pub scanned: usize,
    pub inserted: usize,
    pub updated: usize,
    pub skipped_dedup: usize,
    pub warnings: Vec<String>,
}

/// 全量本地导入运行汇总报告。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub skipped_busy: bool,
    pub total_scanned: usize,
    pub total_inserted: usize,
    pub total_updated: usize,
    pub total_skipped_dedup: usize,
    pub agents: Vec<AgentImportStats>,
}

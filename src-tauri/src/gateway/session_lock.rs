use std::collections::HashMap;

/// 会话锁定条目。
#[derive(Clone, Debug)]
struct SessionEntry {
    /// 会话被锁定/最后访问的时间（epoch 秒）。
    last_seen_secs: i64,
    /// 会话锁定的规范化模型名（首见即锁定）。
    locked_model: String,
}

/// 会话级模型锁定表。
///
/// 背景：Antigravity 2.0 / agy CLI 会在用户所选模型之外自行发起后台请求（标题生成、
/// 摘要压缩、内部评审等），且请求体中显式携带列表内真实模型名，无法按模型名区分。
/// 但后台通道运行在独立会话中（会话种子不同），因此按"首见即锁定"的会话维度识别：
/// 会话第一条请求的模型 = 该会话被用户/客户端显式指定的模型；同会话后续请求若模型
/// 不符，则判定为后台征用，由调用方改道到 Agent 默认绑定或直接拒绝。
///
/// 表为纯内存状态，进程重启即清空；条目在 30 分钟未活动后清除，防止长会话堆积。
#[derive(Default)]
pub struct SessionModelLock {
    entries: HashMap<String, SessionEntry>,
}

const SESSION_TTL_SECS: i64 = 30 * 60;

impl SessionModelLock {
    /// 查询会话已锁定的模型。`now_secs` 由调用方传入以保证测试确定性。
    pub fn locked_model(&self, session_seed: &str, now_secs: i64) -> Option<&str> {
        self.entries
            .get(session_seed)
            .filter(|e| now_secs - e.last_seen_secs <= SESSION_TTL_SECS)
            .map(|e| e.locked_model.as_str())
    }

    /// 若会话尚未锁定则记录并返回 `true`（首请求，应放行）；
    /// 已锁定则返回 `false`（调用方需比对模型是否一致）。
    pub fn touch_or_lock(&mut self, session_seed: &str, normalized_model: &str, now_secs: i64) -> bool {
        match self.entries.get(session_seed) {
            Some(e) if now_secs - e.last_seen_secs <= SESSION_TTL_SECS => false,
            _ => {
                self.entries.insert(
                    session_seed.to_string(),
                    SessionEntry {
                        last_seen_secs: now_secs,
                        locked_model: normalized_model.to_string(),
                    },
                );
                true
            }
        }
    }

    /// 会话结束时清除锁定（本轮对话结束，下一轮重新锁定）。当前无调用方，保留给
    /// 未来接入对话生命周期事件时使用。
    #[allow(dead_code)]
    pub fn release(&mut self, session_seed: &str) {
        self.entries.remove(session_seed);
    }

    /// 清理过期条目，防止长期运行内存增长。调用方定期（如每 5 分钟）执行。
    pub fn prune(&mut self, now_secs: i64) {
        self.entries
            .retain(|_, e| now_secs - e.last_seen_secs <= SESSION_TTL_SECS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_request_locks_model() {
        let mut lock = SessionModelLock::default();
        assert!(lock.touch_or_lock("ses_a", "qwen-next", 1000));
        assert_eq!(lock.locked_model("ses_a", 1000), Some("qwen-next"));
    }

    #[test]
    fn same_session_different_model_is_not_locked_again() {
        let mut lock = SessionModelLock::default();
        assert!(lock.touch_or_lock("ses_a", "qwen-next", 1000));
        // 同会话第二条请求携带不同模型：不重新锁定，返回 false 供调用方比对。
        assert!(!lock.touch_or_lock("ses_a", "hy4-flash", 1001));
        assert_eq!(lock.locked_model("ses_a", 1001), Some("qwen-next"));
    }

    #[test]
    fn different_session_locks_independently() {
        let mut lock = SessionModelLock::default();
        assert!(lock.touch_or_lock("ses_a", "qwen-next", 1000));
        // 后台通道是独立会话：首见即各自锁定自己的模型。
        assert!(lock.touch_or_lock("ses_b", "hy4-flash", 1000));
        assert_eq!(lock.locked_model("ses_b", 1000), Some("hy4-flash"));
    }

    #[test]
    fn expired_entry_is_relocked() {
        let mut lock = SessionModelLock::default();
        assert!(lock.touch_or_lock("ses_a", "qwen-next", 1000));
        // 超过 TTL 后视为新会话，重新锁定。
        assert!(lock.touch_or_lock("ses_a", "hy4-flash", 1000 + SESSION_TTL_SECS + 1));
        assert_eq!(lock.locked_model("ses_a", 1000 + SESSION_TTL_SECS + 1), Some("hy4-flash"));
    }

    #[test]
    fn release_allows_relock() {
        let mut lock = SessionModelLock::default();
        assert!(lock.touch_or_lock("ses_a", "qwen-next", 1000));
        lock.release("ses_a");
        assert_eq!(lock.locked_model("ses_a", 1000), None);
        assert!(lock.touch_or_lock("ses_a", "hy4-flash", 1001));
    }

    #[test]
    fn prune_removes_stale_entries() {
        let mut lock = SessionModelLock::default();
        lock.touch_or_lock("old", "a", 100);
        lock.touch_or_lock("new", "b", 2000);
        lock.prune(2000);
        assert_eq!(lock.locked_model("old", 2000), None);
        assert_eq!(lock.locked_model("new", 2000), Some("b"));
    }

    #[test]
    fn locked_model_respects_ttl() {
        let mut lock = SessionModelLock::default();
        lock.touch_or_lock("ses_a", "qwen-next", 1000);
        // 查询时已过期：视为不存在。
        assert_eq!(lock.locked_model("ses_a", 1000 + SESSION_TTL_SECS), Some("qwen-next"));
        assert_eq!(lock.locked_model("ses_a", 1000 + SESSION_TTL_SECS + 1), None);
    }
}
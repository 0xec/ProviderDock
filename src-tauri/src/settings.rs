//! App-level settings KV access.
//!
//! `storage::Db` owns the SQL; this module is the seam every module reads
//! persisted settings through. Reads treat blank as unset; writes are raw —
//! side effects (widget sync, theme broadcast, gateway restarts) live in
//! `ops::settings`, never here.

use crate::state::AppInner;

/// A saved setting or `None` when unset/blank; callers interpret the value.
pub(crate) fn get_setting(app: &AppInner, key: &str) -> Option<String> {
    app.db
        .lock()
        .ok()
        .map(|db| db.get_setting(key, ""))
        .filter(|v| !v.is_empty())
}

/// A saved setting or `default_val` when unset/blank or the DB is locked.
pub(crate) fn get_setting_or(app: &AppInner, key: &str, default_val: &str) -> String {
    get_setting(app, key).unwrap_or_else(|| default_val.to_string())
}

/// Persist a setting raw, without side effects (no event emission).
pub(crate) fn set_setting(app: &AppInner, key: &str, value: &str) -> Result<(), String> {
    let db = app.db.lock().map_err(|_| "数据库锁异常".to_string())?;
    db.set_setting(key, value).map_err(|e| e.to_string())
}

/// The persisted gateway routing port when valid (>= 1024), else the default.
pub(crate) fn gateway_port(app: &AppInner) -> u16 {
    get_setting(app, "gatewayPort")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|p| *p >= 1024)
        .unwrap_or(18080)
}

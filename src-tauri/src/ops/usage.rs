//! Usage-log and analytics operations over the persisted usage logs.

use crate::analytics::compute_analytics_at;
use crate::state::AppState;
use serde_json::{json, Value};

pub fn logs(app: &AppState, limit: i64) -> Vec<Value> {
    app.db
        .lock()
        .ok()
        .and_then(|db| db.load_usage_logs(limit).ok())
        .unwrap_or_default()
}

fn date_range_bounds_at(range: &str, today: chrono::NaiveDate) -> (String, Option<String>) {
    let today_str = today.format("%Y-%m-%d").to_string();
    let days: Option<u64> = match range {
        "today" => Some(1),
        "all" => None,
        other => Some(other.parse::<u64>().unwrap_or(30).clamp(1, 3650)),
    };
    let cutoff_str = days.map(|d| {
        today
            .checked_sub_days(chrono::Days::new(d.saturating_sub(1)))
            .unwrap_or(today)
            .format("%Y-%m-%d")
            .to_string()
    });
    (today_str, cutoff_str)
}

pub fn date_range_bounds(range: &str) -> (String, Option<String>) {
    date_range_bounds_at(range, chrono::Local::now().date_naive())
}

fn resolve_agent_filter_names(agent_filter: &str) -> Vec<String> {
    let mut agent_names: Vec<String> = vec![];
    if !agent_filter.is_empty() && agent_filter != "all" && agent_filter != "全部" {
        let low = agent_filter.to_lowercase();
        agent_names.push(agent_filter.to_string());
        if let Some(desc) = crate::agents::agent_by_id(&low) {
            agent_names.push(desc.id.to_string());
            agent_names.push(desc.display_name.to_string());
        } else if let Some(desc) = crate::agents::builtin_agents()
            .into_iter()
            .find(|a| a.display_name.eq_ignore_ascii_case(agent_filter))
        {
            agent_names.push(desc.id.to_string());
            agent_names.push(desc.display_name.to_string());
        }
    }
    agent_names
}

pub fn logs_page(
    app: &AppState,
    agent_filter: &str,
    range: &str,
    page: i64,
    page_size: i64,
) -> Value {
    let (today_str, cutoff_str) = date_range_bounds(range);
    let agent_names = resolve_agent_filter_names(agent_filter);

    let safe_size = page_size.clamp(1, 200);
    let safe_page = page.max(1);
    let offset = (safe_page - 1).saturating_mul(safe_size);

    let (items, total) = app
        .db
        .lock()
        .ok()
        .and_then(|db| {
            db.load_usage_logs_page(
                &agent_names,
                cutoff_str.as_deref(),
                &today_str,
                safe_size,
                offset,
            )
            .ok()
        })
        .unwrap_or_default();

    json!({
        "items": items,
        "total": total,
    })
}

pub fn analytics(
    app: &AppState,
    agent_filter: &str,
    metric_idx: i32,
    range: &str,
) -> Value {
    let today_date = chrono::Local::now().date_naive();
    let (today_str, cutoff_str) = date_range_bounds_at(range, today_date);
    let agent_names = resolve_agent_filter_names(agent_filter);
    let rows = app
        .db
        .lock()
        .ok()
        .and_then(|db| {
            db.load_usage_logs_filtered(&agent_names, cutoff_str.as_deref(), &today_str, 100_000)
                .ok()
        })
        .unwrap_or_default();
    compute_analytics_at(&rows, agent_filter, metric_idx, range, today_date)
}

pub fn log_detail(app: &AppState, id: i64) -> Result<Value, String> {
    let locale = crate::i18n::resolve_locale(app);
    let db = app
        .db
        .lock()
        .map_err(|_| crate::i18n::t(locale, "common.dbLockError"))?;
    match db
        .load_usage_log_bodies(id)
        .map_err(|e| crate::i18n::tf(locale, "usage.readDetailFailed", &[("error", &e.to_string())]))?
    {
        Some((request_body, error_body)) => Ok(json!({
            "requestBody": request_body,
            "errorBody": error_body,
        })),
        None => Err(crate::i18n::t(locale, "usage.logNotFound")),
    }
}

pub fn clear_logs(app: &AppState) -> String {
    match app.db.lock().map(|db| db.clear_usage_logs()) {
        Ok(Ok(_)) => {
            app.emit_usage_updated(Value::Null);
            crate::i18n::app_t(app, "usage.clearedOk")
        }
        _ => crate::i18n::app_t(app, "usage.clearFailed"),
    }
}
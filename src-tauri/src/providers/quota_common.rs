use crate::quota::*;
use chrono::{Local, TimeZone};
use serde_json::Value;

pub fn js_num(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    }
    None
}

pub fn js_num_or(v: &Value, fallback: f64) -> f64 {
    js_num(v).unwrap_or(fallback)
}

pub fn js_i64(v: &Value, fallback: i64) -> i64 {
    if let Some(n) = v.as_f64() {
        if n.is_finite() {
            return n as i64;
        }
        return fallback;
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if let Ok(parsed) = t.parse::<i64>() {
            return parsed;
        }
        if let Ok(parsed) = t.parse::<f64>() {
            if parsed.is_finite() {
                return parsed as i64;
            }
        }
    }
    fallback
}

pub fn pct_clamp(v: i64) -> i32 {
    v.clamp(0, 100) as i32
}

pub fn epoch_to_ms(raw: i64) -> i64 {
    if raw > 0 && raw < 1_000_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

pub fn parse_reset_str_ms(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp_millis());
    }
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.fZ") {
        return Some(ndt.and_utc().timestamp_millis());
    }
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S") {
        if let Some(local) = Local.from_local_datetime(&ndt).single() {
            return Some(local.timestamp_millis());
        }
    }
    if let Ok(n) = raw.parse::<i64>() {
        if n > 0 {
            return Some(epoch_to_ms(n));
        }
    }
    None
}

pub fn parse_reset_value(v: &Value) -> ResetSchedule {
    if let Some(s) = v.as_str() {
        if let Some(ms) = parse_reset_str_ms(s) {
            return ResetSchedule::AtEpochMs(ms);
        }
    } else if let Some(n) = js_num(v) {
        let raw = n as i64;
        if raw > 0 {
            return ResetSchedule::AtEpochMs(epoch_to_ms(raw));
        }
    }
    ResetSchedule::Unknown
}

pub fn reset_schedule_from_window_obj(obj: &Value, fallback: &Value) -> ResetSchedule {
    fn parse_from(target: &Value) -> Option<ResetSchedule> {
        if !target.is_object() {
            return None;
        }
        for key in [
            "resetInSec",
            "reset_in_sec",
            "resetInSeconds",
            "reset_in_seconds",
            "resetAfterSeconds",
            "reset_after_seconds",
            "resetsIn",
            "resets_in",
            "remainingSeconds",
            "remaining_seconds",
        ] {
            if let Some(v) = target.get(key) {
                if let Some(secs) = js_num(v) {
                    if secs > 0.0 && secs.is_finite() {
                        let ms = Local::now()
                            .timestamp_millis()
                            .saturating_add((secs as i64).saturating_mul(1000));
                        return Some(ResetSchedule::AtEpochMs(ms));
                    }
                }
            }
        }
        for key in ["resetInMs", "reset_in_ms", "remains_time"] {
            if let Some(v) = target.get(key) {
                if let Some(ms) = js_num(v) {
                    if ms > 0.0 && ms.is_finite() {
                        return Some(ResetSchedule::AtEpochMs(
                            Local::now().timestamp_millis().saturating_add(ms as i64),
                        ));
                    }
                }
            }
        }
        for key in [
            "resetsAt",
            "resets_at",
            "resetAt",
            "reset_at",
            "resetTime",
            "reset_time",
            "resets_at_ms",
            "reset_at_ms",
            "expiresAt",
            "expires_at",
            "expire_at",
            "next_reset_time",
            "nextResetTime",
        ] {
            if let Some(v) = target.get(key) {
                let sched = parse_reset_value(v);
                if sched != ResetSchedule::Unknown {
                    return Some(sched);
                }
            }
        }
        None
    }

    parse_from(obj)
        .or_else(|| parse_from(fallback))
        .unwrap_or(ResetSchedule::Rolling)
}

pub fn remaining_percent_from_window_obj(obj: &Value) -> Option<i32> {
    if let Some(v) = obj.get("remaining_percent").and_then(js_num) {
        return Some(pct_clamp(v.round() as i64));
    }
    if let Some(v) = obj.get("remainingPercent").and_then(js_num) {
        return Some(pct_clamp(v.round() as i64));
    }
    for key in [
        "used_percent",
        "usedPercent",
        "usagePercent",
        "percentage",
        "percent",
    ] {
        if let Some(v) = obj.get(key).and_then(js_num) {
            return Some(pct_clamp(100i64.saturating_sub(v.round() as i64)));
        }
    }
    for key in ["rate", "ratio", "fraction"] {
        if let Some(v) = obj.get(key).and_then(js_num) {
            let percent = if v <= 1.0 { v * 100.0 } else { v };
            return Some(pct_clamp(100i64.saturating_sub(percent.round() as i64)));
        }
    }
    let first = |keys: &[&str]| -> Option<f64> {
        for k in keys {
            if let Some(n) = obj.get(*k).and_then(js_num) {
                return Some(n);
            }
        }
        None
    };
    let total = first(&["total", "limit", "max", "quota", "cap"]);
    let used = first(&["used", "usage", "consumed"]);
    let remaining = first(&["remaining", "left", "available"]);
    if let Some(total) = total {
        if total > 0.0 {
            if let Some(r) = remaining {
                if r >= 0.0 {
                    return Some(pct_clamp((r / total * 100.0).round() as i64));
                }
            }
            if let Some(u) = used {
                if u >= 0.0 {
                    return Some(pct_clamp(100 - (u / total * 100.0).round() as i64));
                }
            }
        }
    }
    None
}

pub fn classify_period_str(raw: &str) -> WindowPeriod {
    let lower = raw.trim().to_lowercase();
    if lower.contains("5h") || lower.contains("five") || lower.contains("5小时") {
        WindowPeriod::FiveHour
    } else if lower.contains("day")
        || lower.contains("daily")
        || lower.contains("24h")
        || lower.contains("每日")
    {
        WindowPeriod::Daily
    } else if lower.contains("week") || lower.contains("7d") || lower.contains("本周") {
        WindowPeriod::Weekly
    } else if lower.contains("month")
        || lower.contains("30d")
        || lower.contains("billing")
        || lower.contains("本月")
    {
        WindowPeriod::Monthly
    } else {
        WindowPeriod::Custom(raw.trim().to_string())
    }
}

pub fn quota_data_object(root: &Value) -> &Value {
    if let Some(d) = root.get("data") {
        if d.is_object() {
            return d;
        }
    }
    if let Some(u) = root.get("usage") {
        if u.is_object() {
            return u;
        }
    }
    root
}

fn parse_windowed_object(data: &Value) -> Vec<RateWindow> {
    let mut windows: Vec<RateWindow> = vec![];
    let named: [(&[&str], WindowPeriod); 3] = [
        (
            &[
                "rolling",
                "rollingUsage",
                "fiveHour",
                "five_hour",
                "5h",
                "rolling5h",
                "rolling_5h",
                "hour5",
                "short_term",
            ],
            WindowPeriod::FiveHour,
        ),
        (
            &["weekly", "weeklyUsage", "week", "7d", "rolling_weekly"],
            WindowPeriod::Weekly,
        ),
        (
            &["monthly", "monthlyUsage", "month", "30d", "billing_cycle"],
            WindowPeriod::Monthly,
        ),
    ];

    for (keys, period) in named.iter() {
        for key in keys.iter() {
            if let Some(w) = data.get(*key) {
                if w.is_object() {
                    if let Some(percent) = remaining_percent_from_window_obj(w) {
                        let mut rw = RateWindow::new(
                            period.clone(),
                            percent,
                            reset_schedule_from_window_obj(w, data),
                        );
                        if let Some(status) = w.get("status").and_then(|s| s.as_str()) {
                            let st = status.trim();
                            if !st.is_empty() && !st.eq_ignore_ascii_case("ok") {
                                rw = rw.with_status_note(st);
                            }
                        }
                        windows.push(rw);
                        break;
                    }
                }
            }
        }
    }

    if windows.is_empty() {
        for array_key in ["limits", "windows", "quotas", "items"] {
            if let Some(arr) = data.get(array_key).and_then(|a| a.as_array()) {
                for item in arr {
                    let raw = item
                        .get("window")
                        .and_then(|v| v.as_str())
                        .or_else(|| item.get("period").and_then(|v| v.as_str()))
                        .or_else(|| item.get("name").and_then(|v| v.as_str()))
                        .or_else(|| item.get("type").and_then(|v| v.as_str()))
                        .unwrap_or("额度");
                    if let Some(percent) = remaining_percent_from_window_obj(item) {
                        windows.push(RateWindow::new(
                            classify_period_str(raw),
                            percent,
                            reset_schedule_from_window_obj(item, data),
                        ));
                    }
                }
                if !windows.is_empty() {
                    break;
                }
            }
        }
    }

    if windows.is_empty() {
        if let Some(percent) = remaining_percent_from_window_obj(data) {
            windows.push(RateWindow::new(
                WindowPeriod::Custom("当前额度".into()),
                percent,
                reset_schedule_from_window_obj(data, data),
            ));
        }
    }

    windows
}

/// Generic fallback parser supporting common window-based and balance-based quota JSON formats.
pub fn parse_generic_quota(body: &str) -> Result<QuotaSnapshot, String> {
    let root: Value = serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
    if !root.is_object() {
        return Err("响应不是有效 JSON".into());
    }
    let data = quota_data_object(&root);
    let mut snap = QuotaSnapshot::now();

    let windows = parse_windowed_object(data);
    if !windows.is_empty() {
        snap.windows = windows;
        return Ok(snap);
    }

    for key in ["balance", "credits", "remaining_credits"] {
        if let Some(amount) = data.get(key).and_then(js_num) {
            let mut bucket = BalanceBucket::available(Currency::Usd, amount);
            bucket.label = Some("余额".into());
            snap.balances.push(bucket);
            return Ok(snap);
        }
    }

    if data.get("hard_limit_usd").is_some() || data.get("soft_limit_usd").is_some() {
        let hard = data.get("hard_limit_usd").and_then(js_num).unwrap_or(0.0);
        let soft = data.get("soft_limit_usd").and_then(js_num).unwrap_or(0.0);
        let unlimited = hard >= 10_000_000.0;
        let expires_at_ms = data
            .get("access_until")
            .and_then(js_num)
            .map(|n| n as i64)
            .filter(|n| *n > 0)
            .map(epoch_to_ms);
        snap.balances.push(BalanceBucket {
            label: None,
            currency: Currency::Usd,
            kind: if unlimited {
                BalanceKind::Unlimited
            } else {
                BalanceKind::Limit {
                    hard,
                    soft: if soft > 0.0 { Some(soft) } else { None },
                }
            },
            components: vec![],
            expires_at_ms,
        });
        return Ok(snap);
    }

    if let Some(total_usage) = data.get("total_usage").and_then(js_num) {
        let used = total_usage / 100.0;
        snap.balances.push(BalanceBucket {
            label: None,
            currency: Currency::Usd,
            kind: BalanceKind::UsedOnly { used },
            components: vec![],
            expires_at_ms: None,
        });
        return Ok(snap);
    }

    // NewAPI / OneAPI `/api/usage/token` format
    if data.get("object").and_then(|v| v.as_str()) == Some("token_usage")
        || data.get("unlimited_quota").is_some()
        || (data.get("total_granted").is_some() && data.get("total_used").is_some())
    {
        let unlimited = data
            .get("unlimited_quota")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let expires_at_ms = data
            .get("expires_at")
            .and_then(js_num)
            .map(|n| n as i64)
            .filter(|n| *n > 0)
            .map(epoch_to_ms);
        let total_avail = data.get("total_available").and_then(js_num).unwrap_or(0.0);
        let total_granted = data.get("total_granted").and_then(js_num).unwrap_or(0.0);
        let total_used = data.get("total_used").and_then(js_num).unwrap_or(0.0);

        snap.balances.push(BalanceBucket {
            label: Some(if unlimited {
                "额度".into()
            } else {
                "剩余额度".into()
            }),
            currency: Currency::Credits,
            kind: if unlimited {
                BalanceKind::Unlimited
            } else {
                BalanceKind::Available {
                    amount: total_avail.max(0.0),
                }
            },
            components: vec![],
            expires_at_ms,
        });

        if let Some(token_name) = data.get("name").and_then(|v| v.as_str()) {
            if !token_name.trim().is_empty() {
                snap.extras.push(QuotaExtra {
                    label: "Token 名称".into(),
                    value: token_name.trim().to_string(),
                });
            }
        }
        if total_granted > 0.0 {
            snap.extras.push(QuotaExtra {
                label: "授予额度".into(),
                value: format_compact_number(total_granted),
            });
        }
        if total_used > 0.0 {
            snap.extras.push(QuotaExtra {
                label: "累计已用".into(),
                value: format_compact_number(total_used),
            });
        }
        return Ok(snap);
    }

    Err("未识别的额度响应结构".into())
}

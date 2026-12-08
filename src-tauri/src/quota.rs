use crate::model::*;
use crate::providers::*;
use chrono::{Datelike, Local, TimeZone};
use serde_json::{json, Value};

fn json_double(v: &Value, fallback: f64) -> f64 {
    if let Some(n) = v.as_f64() {
        return n;
    }
    if let Some(s) = v.as_str() {
        if let Ok(parsed) = s.trim().parse::<f64>() {
            return parsed;
        }
    }
    fallback
}

fn json_int64(v: &Value, fallback: i64) -> i64 {
    if let Some(n) = v.as_f64() {
        return n as i64;
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if let Ok(parsed) = t.parse::<i64>() {
            return parsed;
        }
        if let Ok(parsed) = t.parse::<f64>() {
            return parsed as i64;
        }
    }
    fallback
}

fn now_year() -> i32 {
    Local::now().year()
}

fn fmt_local(ms: i64, suffix: &str) -> String {
    let dt = Local.timestamp_millis_opt(ms).single();
    match dt {
        Some(dt) => {
            let fmt = if dt.year() == now_year() {
                "%m-%d %H:%M"
            } else {
                "%Y-%m-%d %H:%M"
            };
            format!("{}{}", dt.format(fmt), suffix)
        }
        None => format!("自动重置{}", ""),
    }
}

fn epoch_to_ms(raw: i64) -> i64 {
    if raw > 0 && raw < 1_000_000_000_000 {
        raw * 1000
    } else {
        raw
    }
}

impl Provider {
    pub fn quota_request(&self, a: &SubscriptionAccount) -> QuotaRequest {
        match self.kind {
            ProviderKind::OpenCode => QuotaRequest::get("https://opencode.ai/zen/go/v1/usage").bearer(&a.api_key),
            ProviderKind::DeepSeek => QuotaRequest::get("https://api.deepseek.com/user/balance").bearer(&a.api_key),
            ProviderKind::StepFun => self.stepfun_quota_request(a),
            ProviderKind::Command => {
                let url = if a.quota_endpoint.trim().is_empty() {
                    "https://api.commandcode.ai/alpha/billing/credits"
                } else {
                    a.quota_endpoint.trim()
                };
                QuotaRequest::get(url).bearer(&a.api_key)
            }
            ProviderKind::Grok => self.grok_quota_request(a),
            ProviderKind::Glm => self.glm_quota_request(a),
            ProviderKind::MiniMax => QuotaRequest::get("https://api.minimaxi.com/v1/token_plan/remains").bearer(&a.api_key),
            ProviderKind::Mimo => self.mimo_quota_request(a),
            ProviderKind::Custom | ProviderKind::Generic => {
                let url = a.quota_endpoint.trim();
                if url.is_empty() {
                    QuotaRequest::get("")
                } else {
                    QuotaRequest::get(url).bearer(&a.api_key)
                }
            }
        }
    }

    fn stepfun_quota_request(&self, a: &SubscriptionAccount) -> QuotaRequest {
        let raw_key = strip_bearer(&a.api_key);
        let oasis = raw_key.starts_with("eyJ") || raw_key.contains("Oasis-Token=");
        let custom = a.quota_endpoint.trim();
        let mut req;
        if a.quota_mode == QuotaMode::Balance {
            let url = if custom.is_empty() { "https://api.stepfun.com/v1/accounts" } else { custom };
            req = QuotaRequest::get(url).bearer(&a.api_key);
        } else if oasis {
            let url = if custom.is_empty() {
                "https://platform.stepfun.com/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit"
            } else {
                custom
            };
            req = QuotaRequest::get(url);
            req.post = true;
            req.body = Some("{}".into());
            req.headers.push(("Content-Type".into(), "application/json".into()));
            let cookie = if raw_key.contains("Oasis-Token=") {
                raw_key.clone()
            } else {
                format!("Oasis-Token={}", raw_key)
            };
            req.headers.push(("Cookie".into(), cookie));
        } else {
            let url = if custom.is_empty() { "https://api.stepfun.com/step_plan/v1/usage" } else { custom };
            req = QuotaRequest::get(url).bearer(&a.api_key);
        }
        req.headers.push(("Accept".into(), "application/json".into()));
        req
    }

    fn grok_quota_request(&self, a: &SubscriptionAccount) -> QuotaRequest {
        let team = a.team_id.trim();
        let mut url = a.quota_endpoint.trim().to_string();
        if url.is_empty() {
            url = if team.is_empty() {
                "https://api.x.ai/v1/api-key".to_string()
            } else {
                format!("https://management-api.x.ai/v1/billing/teams/{}/prepaid/balance", team)
            };
        } else if url.contains("{team_id}") {
            url = url.replace("{team_id}", team);
        }
        QuotaRequest::get(url).bearer(&a.api_key)
    }

    fn glm_quota_request(&self, a: &SubscriptionAccount) -> QuotaRequest {
        let custom = a.quota_endpoint.trim();
        let url = if custom.is_empty() {
            format!(
                "https://open.bigmodel.cn/api/monitor/usage/quota/limit?type={}",
                if a.team_id.trim().is_empty() { 1 } else { 2 }
            )
        } else {
            custom.to_string()
        };
        let mut req = QuotaRequest::get(url);
        req.headers.push(("Authorization".into(), strip_bearer(&a.api_key)));
        if !a.team_id.is_empty() {
            req.headers.push(("bigmodel-organization".into(), a.team_id.clone()));
        }
        if !a.project_id.is_empty() {
            req.headers.push(("bigmodel-project".into(), a.project_id.clone()));
        }
        req
    }

    fn mimo_quota_request(&self, a: &SubscriptionAccount) -> QuotaRequest {
        let raw_key = strip_bearer(&a.api_key);
        let is_token_plan = raw_key.to_lowercase().starts_with("tp-")
            || (raw_key.contains('=') && !raw_key.to_lowercase().starts_with("sk-"));
        let custom = a.quota_endpoint.trim();
        let url = if !custom.is_empty() {
            custom.to_string()
        } else if a.quota_mode == QuotaMode::Balance || !is_token_plan {
            "https://api.xiaomimimo.com/v1/platform/balance".to_string()
        } else {
            "https://token-plan-cn.xiaomimimo.com/v1/platform/token_plan".to_string()
        };
        let mut req = QuotaRequest::get(url);
        if raw_key.contains('=')
            && !raw_key.to_lowercase().starts_with("tp-")
            && !raw_key.to_lowercase().starts_with("sk-")
        {
            req.headers.push(("Cookie".into(), raw_key.clone()));
        } else {
            if !a.api_key.trim().is_empty() {
                req.headers.push(("Authorization".into(), format!("Bearer {}", raw_key)));
            }
            req.headers.push(("api-key".into(), raw_key));
        }
        req.headers.push(("Accept".into(), "application/json".into()));
        req
    }

    pub fn parse_quota(&self, body: &str) -> QuotaFetchResult {
        match self.kind {
            ProviderKind::OpenCode => parse_generic_quota_response(body),
            ProviderKind::DeepSeek => parse_deepseek(body),
            ProviderKind::StepFun => parse_stepfun(body),
            ProviderKind::Command => parse_command(body),
            ProviderKind::Grok => parse_grok(body),
            ProviderKind::Glm => parse_glm(body),
            ProviderKind::MiniMax => parse_minimax(body),
            ProviderKind::Mimo => parse_mimo(body),
            ProviderKind::Custom | ProviderKind::Generic => parse_generic_quota_response(body),
        }
    }

    pub fn card_metrics(&self, a: &SubscriptionAccount) -> Vec<QuotaMetric> {
        if a.quota_mode == QuotaMode::None {
            return vec![];
        }
        match self.kind {
            ProviderKind::DeepSeek => deepseek_card_metrics(a),
            ProviderKind::Glm => glm_card_metrics(a),
            ProviderKind::MiniMax => minimax_card_metrics(a),
            ProviderKind::Mimo => mimo_card_metrics(a),
            ProviderKind::StepFun => stepfun_card_metrics(a),
            ProviderKind::Command => command_card_metrics(a),
            ProviderKind::Grok => {
                if a.quota_mode == QuotaMode::None {
                    vec![]
                } else {
                    default_balance_card_metrics(a)
                }
            }
            _ => {
                if !a.windows.is_empty() {
                    default_window_card_metrics(a)
                } else if !a.balance_text.trim().is_empty() {
                    default_balance_card_metrics(a)
                } else {
                    vec![]
                }
            }
        }
    }
}

fn default_window_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    match primary_window(a) {
        Some(w) => vec![QuotaMetric::percent(w.label.clone(), w.remaining_percent)],
        None => vec![],
    }
}

pub(crate) fn primary_window(a: &SubscriptionAccount) -> Option<&QuotaWindow> {
    a.windows
        .iter()
        .find(|w| w.label.contains('5'))
        .or_else(|| a.windows.first())
}

fn default_balance_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    let bal = a.balance_text.trim();
    if bal.is_empty() {
        return vec![];
    }
    if bal == "不限额度" || bal.starts_with("已用") || bal.starts_with("Key ") {
        return vec![QuotaMetric::text("", bal)];
    }
    vec![QuotaMetric::text("可用余额", bal)]
}

fn find_metric<'a>(a: &'a SubscriptionAccount, label: &str) -> Option<&'a QuotaMetric> {
    a.metrics
        .iter()
        .find(|m| m.label == label && !m.value.trim().is_empty())
}

fn compact(value: &str) -> String {
    if let Some(idx) = value.find(" (余 ") {
        if idx > 0 {
            return value[..idx].trim().to_string();
        }
    }
    value.trim().to_string()
}

// ---------- DeepSeek ----------

fn parse_deepseek(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    let infos = root.get("balance_infos").and_then(|v| v.as_array());
    let infos = match infos {
        Some(i) if !i.is_empty() => i,
        _ => return parse_generic_quota_response(body),
    };
    let mut ordered: Vec<&Value> = vec![];
    for cur in ["CNY", "USD"] {
        for info in infos {
            if info.get("currency").and_then(|c| c.as_str()) == Some(cur) {
                ordered.push(info);
            }
        }
    }
    for info in infos {
        let code = info.get("currency").and_then(|c| c.as_str()).unwrap_or("");
        if code != "CNY" && code != "USD" {
            ordered.push(info);
        }
    }
    let currency_label = |code: &str, kind: &str| -> String {
        if code == "CNY" {
            format!("人民币{}", kind)
        } else if code == "USD" {
            format!("美元{}", kind)
        } else {
            format!("{} ({})", kind, code)
        }
    };
    let has_field = |obj: &Value, key: &str| -> bool { !obj.get(key).map(|v| v.is_null()).unwrap_or(true) };
    let mut result = QuotaFetchResult::default();
    let mut parts = vec![];
    for info in ordered {
        let code = info.get("currency").and_then(|c| c.as_str()).unwrap_or("CNY");
        let symbol = if code == "USD" {
            "$".to_string()
        } else if code == "CNY" {
            "¥".to_string()
        } else {
            format!("{} ", code)
        };
        if has_field(info, "total_balance") {
            let total = json_double(info.get("total_balance").unwrap(), 0.0);
            let text = format!("{}{:.2}", symbol, total);
            parts.push(text.clone());
            result
                .metrics
                .push(QuotaMetric::text(currency_label(code, "余额"), text));
        }
        for (key, kind) in [("topped_up_balance", "充值"), ("granted_balance", "赠送")] {
            if !has_field(info, key) {
                continue;
            }
            let amount = json_double(info.get(key).unwrap(), 0.0);
            if amount <= 0.0 {
                continue;
            }
            result.metrics.push(QuotaMetric::text(
                currency_label(code, kind),
                format!("{}{:.2}", symbol, amount),
            ));
        }
    }
    if root
        .get("is_available")
        .and_then(|v| v.as_bool())
        .map(|b| !b)
        .unwrap_or(false)
    {
        result.metrics.push(QuotaMetric::text("状态", "不可用"));
    }
    result.balance_text = parts.join(" · ");
    result.ok = true;
    result
}

fn deepseek_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if a.quota_mode == QuotaMode::None {
        return vec![];
    }
    let is_zero = |text: &str| -> bool {
        let num: String = text
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        if let Ok(v) = num.parse::<f64>() {
            v.abs() < 0.005
        } else {
            false
        }
    };
    let mut non_zero = vec![];
    let mut first = String::new();
    for m in &a.metrics {
        let val = m.value.trim();
        if !m.label.ends_with("余额") || val.is_empty() {
            continue;
        }
        if first.is_empty() {
            first = val.to_string();
        }
        if !is_zero(val) {
            non_zero.push(val.to_string());
        }
    }
    let mut out = vec![];
    if !non_zero.is_empty() {
        out.push(QuotaMetric::text("可用余额", non_zero.join(" · ")));
    } else if !first.is_empty() {
        out.push(QuotaMetric::text("可用余额", first));
    } else {
        out = default_balance_card_metrics(a);
    }
    if let Some(status) = find_metric(a, "状态") {
        if status.value == "不可用" {
            out.push(status.clone());
        }
    }
    out
}

// ---------- Command ----------

fn command_reset_text(v: &Value) -> String {
    let mut ms: i64 = 0;
    if let Some(n) = v.as_f64() {
        let raw = n as i64;
        ms = if raw > 0 && raw < 1_000_000_000_000 { raw * 1000 } else { raw };
    } else if let Some(s) = v.as_str() {
        let raw = s.trim();
        if !raw.is_empty() {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
                let local = dt.with_timezone(&Local);
                let fmt = if local.year() == now_year() {
                    "%m月%d日 %H:%M 重置"
                } else {
                    "%Y年%m月%d日 %H:%M 重置"
                };
                return local.format(fmt).to_string();
            }
            if let Ok(n) = raw.parse::<i64>() {
                if n > 0 {
                    ms = if n < 1_000_000_000_000 { n * 1000 } else { n };
                }
            }
        }
    }
    if ms > 0 {
        if let Some(local) = Local.timestamp_millis_opt(ms).single() {
            let fmt = if local.year() == now_year() {
                "%m月%d日 %H:%M 重置"
            } else {
                "%Y年%m月%d日 %H:%M 重置"
            };
            return local.format(fmt).to_string();
        }
    }
    "自动重置".to_string()
}

fn parse_command(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    let mut result = QuotaFetchResult::default();
    let windows = [
        ("fiveHour", "5小时"),
        ("weekly", "本周"),
        ("monthly", "本月"),
    ];
    let window_limits = root.get("windowLimits").cloned().unwrap_or(json!({}));
    for (key, label) in windows {
        let value = window_limits.get(key).cloned().unwrap_or(json!({}));
        let cap = json_double(value.get("cap").unwrap_or(&json!(0)), 0.0);
        if cap <= 0.0 {
            continue;
        }
        let used = json_double(value.get("used").unwrap_or(&json!(0)), 0.0);
        let exceeded = value.get("exceeded").and_then(|v| v.as_bool()).unwrap_or(false);
        let percent = (100 - (used / cap * 100.0).round() as i64).clamp(0, 100) as i32;
        let reset = command_reset_text(value.get("resetAt").unwrap_or(&json!(null)));
        result.windows.push(QuotaWindow::new(label, percent, reset));
        result.metrics.push(QuotaMetric::text(
            format!("{}已用", label),
            format!("${:.2} / ${:.2}{}", used, cap, if exceeded { " (已超限)" } else { "" }),
        ));
    }
    if let Some(credits) = root.get("credits").and_then(|c| c.as_object()) {
        if !credits.is_empty() {
            let monthly = json_double(root["credits"].get("monthlyCredits").unwrap_or(&json!(0)), 0.0);
            let purchased = json_double(root["credits"].get("purchasedCredits").unwrap_or(&json!(0)), 0.0);
            let free = json_double(root["credits"].get("freeCredits").unwrap_or(&json!(0)), 0.0);
            if root["credits"].get("monthlyCredits").is_some() {
                result.metrics.insert(0, QuotaMetric::text("月度剩余", format!("${:.2}", monthly)));
            }
            if purchased > 0.0 {
                result.metrics.push(QuotaMetric::text("充值额度", format!("${:.2}", purchased)));
            }
            if free > 0.0 {
                result.metrics.push(QuotaMetric::text("赠送额度", format!("${:.2}", free)));
            }
            if root["credits"].get("belowThreshold").and_then(|v| v.as_bool()).unwrap_or(false) {
                result.metrics.push(QuotaMetric::text("额度预警", "低于阈值"));
            }
            if result.windows.is_empty() && (monthly > 0.0 || purchased > 0.0 || free > 0.0) {
                result.balance_text = format!("${:.2}", monthly + purchased + free);
            }
        }
    }
    let sandbox_access = root.get("sandboxAccess").and_then(|v| v.as_bool()).unwrap_or(false);
    let sandbox_minutes = root.get("sandboxMinutes").cloned().unwrap_or(json!({}));
    if sandbox_minutes.is_object()
        && !sandbox_minutes.as_object().unwrap().is_empty()
        || sandbox_access
    {
        let used_mins = json_double(sandbox_minutes.get("usedMinutes").unwrap_or(&json!(0)), 0.0) as i64;
        let limit_mins = json_double(sandbox_minutes.get("limitMinutes").unwrap_or(&json!(0)), 0.0) as i64;
        let overage = json_double(sandbox_minutes.get("overageUsd").unwrap_or(&json!(0)), 0.0);
        if limit_mins > 0 || used_mins > 0 || overage > 0.0 {
            let mut text = format!("{} / {} 分钟", used_mins, limit_mins);
            if overage > 0.0 {
                text.push_str(&format!(" (超额 ${:.2})", overage));
            }
            result.metrics.push(QuotaMetric::text("沙盒时长", text));
        } else if sandbox_access {
            result.metrics.push(QuotaMetric::text("沙盒权限", "已开通"));
        }
    }
    if !result.windows.is_empty() || !result.balance_text.is_empty() {
        result.ok = true;
        return result;
    }
    parse_generic_quota_response(body)
}

fn command_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if a.quota_mode == QuotaMode::None {
        return vec![];
    }
    let mut out = vec![];
    if let Some(m) = find_metric(a, "月度剩余") {
        out.push(m.clone());
    }
    if let Some(m) = find_metric(a, "5小时已用") {
        out.push(m.clone());
    }
    if !out.is_empty() {
        return out;
    }
    if !a.windows.is_empty() {
        default_window_card_metrics(a)
    } else if !a.balance_text.trim().is_empty() {
        default_balance_card_metrics(a)
    } else {
        vec![]
    }
}

// ---------- Grok ----------

fn parse_grok(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    let data = if root.get("data").map(|d| d.is_object()).unwrap_or(false) {
        root["data"].clone()
    } else {
        root.clone()
    };
    let mut result = QuotaFetchResult::default();
    if data.get("total").is_some() || data.get("remaining_balance").is_some() || data.get("val").is_some() {
        let mut usd = 0.0;
        let total_val = data.get("total").cloned().unwrap_or(json!(null));
        if total_val.is_object() {
            let inverted = json_double(total_val.get("val").unwrap_or(&json!(0)), 0.0);
            usd = -inverted / 100.0;
        } else if data.get("total").is_some() {
            usd = json_double(&total_val, 0.0) / 100.0;
        } else if data.get("remaining_balance").is_some() {
            usd = json_double(data.get("remaining_balance").unwrap(), 0.0) / 100.0;
        } else {
            let cents = json_double(data.get("val").unwrap(), 0.0);
            usd = cents.abs() / 100.0;
        }
        if usd.abs() < 0.005 {
            usd = 0.0;
        }
        result.balance_text = format!("${:.2}", usd);
        result.metrics.push(QuotaMetric::text("预付余额", result.balance_text.clone()));
        if let Some(changes) = data.get("changes").and_then(|c| c.as_array()) {
            if let Some(latest) = changes.first() {
                let origin = latest.get("change_origin").and_then(|v| v.as_str()).unwrap_or("").trim();
                let cents = json_double(
                    latest.get("amount").and_then(|a| a.get("val")).unwrap_or(&json!(0)),
                    0.0,
                );
                let amount_usd = -cents / 100.0;
                let mut summary = format!(
                    "{}{:.2}",
                    if amount_usd >= 0.0 { "+$" } else { "-$" },
                    amount_usd.abs()
                );
                if !origin.is_empty() {
                    summary.push_str(&format!(" ({})", origin));
                }
                result.metrics.push(QuotaMetric::text("最近变动", summary));
            }
        }
        result.ok = true;
        return result;
    }
    if data.get("api_key_id").is_some() || data.get("team_id").is_some() {
        let blocked = data.get("api_key_blocked").and_then(|v| v.as_bool()).unwrap_or(false)
            || data.get("team_blocked").and_then(|v| v.as_bool()).unwrap_or(false)
            || data.get("api_key_disabled").and_then(|v| v.as_bool()).unwrap_or(false);
        result.balance_text = if blocked { "Key 受限" } else { "Key 有效" }.to_string();
        if let Some(name) = data.get("name").and_then(|v| v.as_str()) {
            if !name.trim().is_empty() {
                result.metrics.push(QuotaMetric::text("Key 名称", name.trim()));
            }
        }
        if let Some(team) = data.get("team_id").and_then(|v| v.as_str()) {
            if !team.trim().is_empty() {
                result.metrics.push(QuotaMetric::text("Team ID", team.trim()));
            }
        }
        result.metrics.push(QuotaMetric::text(
            "状态",
            if blocked { "已禁用/受限" } else { "正常可用" },
        ));
        if let Some(acls) = data.get("acls").and_then(|v| v.as_array()) {
            let list: Vec<String> = acls
                .iter()
                .filter_map(|a| a.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
            if !list.is_empty() {
                result.metrics.push(QuotaMetric::text("权限", list.join(", ")));
            }
        }
        result
            .metrics
            .push(QuotaMetric::text("余额提示", "需配置 Team ID + Management Key 查询余额"));
        result.ok = true;
        return result;
    }
    parse_generic_quota_response(body)
}

// ---------- GLM ----------

fn format_glm_reset_text(v: &Value) -> String {
    let mut ms: i64 = 0;
    if let Some(n) = v.as_f64() {
        let raw = n as i64;
        ms = if raw > 0 && raw < 1_000_000_000_000 { raw * 1000 } else { raw };
    } else if let Some(s) = v.as_str() {
        if let Ok(raw) = s.trim().parse::<i64>() {
            if raw > 0 {
                ms = if raw < 1_000_000_000_000 { raw * 1000 } else { raw };
            }
        }
    }
    if ms <= 0 {
        return "自动重置".to_string();
    }
    fmt_local(ms, " 重置")
}

fn glm_window_label(limit: &Value) -> String {
    let unit = limit.get("unit").and_then(|v| v.as_i64()).unwrap_or(0);
    let number = limit.get("number").and_then(|v| v.as_i64()).unwrap_or(0);
    match unit {
        3 => {
            if number > 0 {
                format!("{}小时", number)
            } else {
                "5小时".to_string()
            }
        }
        6 => {
            if number <= 1 {
                "本周".to_string()
            } else {
                format!("{}周", number)
            }
        }
        5 => {
            if number <= 1 {
                "本月".to_string()
            } else {
                format!("{}月", number)
            }
        }
        4 => {
            if number == 7 {
                "本周".to_string()
            } else if number > 0 {
                format!("{}天", number)
            } else {
                "每日".to_string()
            }
        }
        _ => {
            let t = limit.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if t == "TOKENS_LIMIT" {
                "5小时".to_string()
            } else if t == "TIME_LIMIT" {
                "本周".to_string()
            } else if t.is_empty() {
                "额度".to_string()
            } else {
                t.to_string()
            }
        }
    }
}

fn parse_glm(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
        root["data"].clone()
    } else {
        root.clone()
    };
    let mut result = QuotaFetchResult::default();
    if let Some(level) = data.get("level").and_then(|v| v.as_str()) {
        if !level.trim().is_empty() {
            result.metrics.push(QuotaMetric::text("套餐等级", level.trim()));
        }
    }
    if let Some(limits) = data.get("limits").and_then(|v| v.as_array()) {
        for value in limits {
            let limit = value;
            let ty = limit.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let supported = ty == "TOKENS_LIMIT"
                || ty == "TIME_LIMIT"
                || ty == "CREDIT_LIMIT"
                || limit.get("percentage").is_some();
            if !supported {
                continue;
            }
            let mut remaining: i32 = -1;
            if let Some(p) = limit.get("percentage").and_then(|v| v.as_f64()) {
                remaining = (100 - p.round() as i64).clamp(0, 100) as i32;
            } else if let Some(usage) = limit.get("usage").and_then(|v| v.as_f64()) {
                if usage > 0.0 {
                    let current = limit.get("currentValue").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    remaining = (100 - (current / usage * 100.0).round() as i64).clamp(0, 100) as i32;
                }
            }
            if remaining < 0 {
                continue;
            }
            let label = glm_window_label(limit);
            let reset = format_glm_reset_text(limit.get("nextResetTime").unwrap_or(&json!(null)));
            result.windows.push(QuotaWindow::new(label.clone(), remaining, reset));
            if limit.get("usage").is_some() && limit.get("currentValue").is_some() {
                let usage_cap = limit.get("usage").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i64;
                let current = limit.get("currentValue").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i64;
                let rem = if let Some(r) = limit.get("remaining").and_then(|v| v.as_f64()) {
                    r.round() as i64
                } else {
                    (usage_cap - current).max(0)
                };
                result.metrics.push(QuotaMetric::text(
                    format!("{}用量", label),
                    format!("{} / {} (余 {})", current, usage_cap, rem),
                ));
            }
        }
    }
    if !result.windows.is_empty() {
        result.ok = true;
        return result;
    }
    let explicit_failure = root.get("success").and_then(|v| v.as_bool()).map(|b| !b).unwrap_or(false)
        || root.get("code").and_then(|v| v.as_i64()).map(|c| c != 200).unwrap_or(false);
    let msg = root.get("msg").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if explicit_failure && !msg.is_empty() {
        return QuotaFetchResult::failure(msg);
    }
    parse_generic_quota_response(body)
}

fn glm_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if let Some(primary) = primary_window(a) {
        if let Some(usage) = find_metric(a, &format!("{}用量", primary.label)) {
            return vec![QuotaMetric::text(
                format!("{}已用", primary.label),
                compact(&usage.value),
            )];
        }
        return default_window_card_metrics(a);
    }
    if !a.balance_text.trim().is_empty() {
        default_balance_card_metrics(a)
    } else {
        vec![]
    }
}

// ---------- MiniMax ----------

fn format_minimax_reset(obj: &Value, end_key: &str, remains_key: &str) -> String {
    let end_raw = obj.get(end_key).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    if end_raw > 0 {
        let ms = if end_raw < 1_000_000_000_000 { end_raw * 1000 } else { end_raw };
        return fmt_local(ms, " 重置");
    }
    let remains_ms = obj.get(remains_key).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    if remains_ms > 0 {
        return fmt_local(Local::now().timestamp_millis() + remains_ms, " 重置");
    }
    "自动重置".to_string()
}

fn minimax_interval_percent(m: &Value) -> i32 {
    if let Some(p) = m.get("current_interval_remaining_percent").and_then(|v| v.as_f64()) {
        return p.round().clamp(0.0, 100.0) as i32;
    }
    let total = m.get("current_interval_total_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let used = m.get("current_interval_usage_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if total > 0.0 {
        (100 - (used / total * 100.0).round() as i64).clamp(0, 100) as i32
    } else {
        100
    }
}

fn minimax_weekly_percent(m: &Value) -> i32 {
    if let Some(p) = m.get("current_weekly_remaining_percent").and_then(|v| v.as_f64()) {
        return p.round().clamp(0.0, 100.0) as i32;
    }
    let total = m.get("current_weekly_total_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let used = m.get("current_weekly_usage_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if total > 0.0 {
        (100 - (used / total * 100.0).round() as i64).clamp(0, 100) as i32
    } else {
        100
    }
}

fn parse_minimax(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    let models = match root.get("model_remains").and_then(|v| v.as_array()) {
        Some(m) if !m.is_empty() => m.clone(),
        _ => {
            let base = root.get("base_resp").cloned().unwrap_or(json!({}));
            let code = base.get("status_code").and_then(|v| v.as_i64()).unwrap_or(0);
            let msg = base.get("status_msg").and_then(|v| v.as_str()).unwrap_or("").trim();
            if code != 0 && !msg.is_empty() {
                return QuotaFetchResult::failure(msg);
            }
            return parse_generic_quota_response(body);
        }
    };
    let mut primary_index = 0usize;
    for (i, m) in models.iter().enumerate() {
        if m.get("model_name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_lowercase() == "general")
            .unwrap_or(false)
        {
            primary_index = i;
            break;
        }
    }
    let primary = &models[primary_index];
    let span_ms = primary.get("end_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64
        - primary.get("start_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    let interval_label = if span_ms >= 80_000_000 { "每日" } else { "5小时" };
    let percent_5h = minimax_interval_percent(primary);
    let reset_5h = format_minimax_reset(primary, "end_time", "remains_time");
    let mut result = QuotaFetchResult::default();
    result
        .windows
        .push(QuotaWindow::new(interval_label, percent_5h, reset_5h));
    let total_5h = primary.get("current_interval_total_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let used_5h = primary.get("current_interval_usage_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if total_5h > 0.0 {
        let rem = (total_5h - used_5h).max(0.0) as i64;
        result.metrics.push(QuotaMetric::text(
            format!("{}次数", interval_label),
            format!("{} / {} (余 {})", used_5h.round() as i64, total_5h.round() as i64, rem),
        ));
    }
    if primary.get("current_weekly_total_count").is_some()
        || primary.get("current_weekly_remaining_percent").is_some()
    {
        let pct = minimax_weekly_percent(primary);
        let reset = format_minimax_reset(primary, "weekly_end_time", "weekly_remains_time");
        result.windows.push(QuotaWindow::new("本周", pct, reset));
        let total = primary.get("current_weekly_total_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let used = primary.get("current_weekly_usage_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if total > 0.0 {
            let rem = (total - used).max(0.0) as i64;
            result.metrics.push(QuotaMetric::text(
                "本周次数",
                format!("{} / {} (余 {})", used.round() as i64, total.round() as i64, rem),
            ));
        }
    }
    let primary_name = primary.get("model_name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if !primary_name.is_empty() && primary_name != "general" {
        result.metrics.insert(0, QuotaMetric::text("模型", primary_name));
    }
    for (i, item) in models.iter().enumerate() {
        if i == primary_index {
            continue;
        }
        let raw_name = item.get("model_name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let label = if raw_name == "video" {
            "视频额度"
        } else if raw_name.is_empty() {
            "其他额度"
        } else {
            raw_name
        };
        let span = item.get("end_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64
            - item.get("start_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
        let period = if span >= 80_000_000 { "每日" } else { "5小时" };
        let pct = minimax_interval_percent(item);
        let reset = format_minimax_reset(item, "end_time", "remains_time");
        let mut parts = vec![format!("{}余 {}% ({})", period, pct, reset)];
        if item.get("current_weekly_total_count").is_some()
            || item.get("current_weekly_remaining_percent").is_some()
        {
            parts.push(format!("本周余 {}%", minimax_weekly_percent(item)));
        }
        let total = item.get("current_interval_total_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let used = item.get("current_interval_usage_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if total > 0.0 {
            parts.push(format!("次数 {}/{}", used.round() as i64, total.round() as i64));
        }
        result.metrics.push(QuotaMetric::text(label, parts.join(" · ")));
    }
    result.ok = true;
    result
}

fn minimax_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if let Some(primary) = primary_window(a) {
        if let Some(count) = find_metric(a, &format!("{}次数", primary.label)) {
            return vec![QuotaMetric::text(
                format!("{}已用", primary.label),
                compact(&count.value),
            )];
        }
        return default_window_card_metrics(a);
    }
    if !a.balance_text.trim().is_empty() {
        default_balance_card_metrics(a)
    } else {
        vec![]
    }
}

// ---------- MiMo ----------

fn parse_mimo(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    let mut result = QuotaFetchResult::default();
    if let Some(infos) = root.get("balance_infos").and_then(|v| v.as_array()) {
        if !infos.is_empty() {
            let currency_label = |code: &str, kind: &str| -> String {
                if code == "CNY" {
                    format!("人民币{}", kind)
                } else if code == "USD" {
                    format!("美元{}", kind)
                } else {
                    format!("{} ({})", kind, code)
                }
            };
            let mut parts = vec![];
            for info in infos {
                let code = info.get("currency").and_then(|v| v.as_str()).unwrap_or("CNY");
                let symbol = if code == "USD" {
                    "$"
                } else if code == "CNY" {
                    "¥"
                } else {
                    ""
                };
                let prefix = if symbol.is_empty() { format!("{} ", code) } else { symbol.to_string() };
                let has_total = info.get("total_available").is_some();
                let total_avail = if has_total {
                    json_double(info.get("total_available").unwrap(), 0.0)
                } else {
                    json_double(info.get("cash_balance").unwrap_or(&json!(0)), 0.0)
                        + json_double(info.get("gift_balance").unwrap_or(&json!(0)), 0.0)
                        + json_double(info.get("credit_available").unwrap_or(&json!(0)), 0.0)
                };
                let total_text = format!("{}{:.2}", prefix, total_avail);
                parts.push(total_text.clone());
                result
                    .metrics
                    .push(QuotaMetric::text(currency_label(code, "可用"), total_text));
                for (key, label, show_if_zero) in [
                    ("cash_balance", "现金", true),
                    ("gift_balance", "赠送", false),
                    ("frozen_balance", "冻结", false),
                    ("credit_available", "授信可用", false),
                    ("credit_limit", "授信总额", false),
                ] {
                    if info.get(key).is_none() {
                        continue;
                    }
                    let val = json_double(info.get(key).unwrap(), 0.0);
                    if !show_if_zero && val <= 0.0 {
                        continue;
                    }
                    result.metrics.push(QuotaMetric::text(
                        currency_label(code, label),
                        format!("{}{:.2}", prefix, val),
                    ));
                }
            }
            if root
                .get("is_available")
                .and_then(|v| v.as_bool())
                .map(|b| !b)
                .unwrap_or(false)
            {
                result.metrics.push(QuotaMetric::text("状态", "不可用"));
            }
            result.balance_text = parts.join(" · ");
            result.ok = !parts.is_empty();
            return result;
        }
    }
    let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
        root["data"].clone()
    } else {
        root.clone()
    };
    let quota = match data.get("quota").filter(|q| q.is_object()) {
        Some(q) => q.clone(),
        None => return parse_generic_quota_response(body),
    };
    let total = json_double(quota.get("total_credits").unwrap_or(&json!(0)), 0.0);
    let used = json_double(quota.get("used_credits").unwrap_or(&json!(0)), 0.0);
    let remaining = if quota.get("remaining_credits").is_some() {
        json_double(quota.get("remaining_credits").unwrap(), 0.0)
    } else {
        (total - used).max(0.0)
    };
    let computed_used = if quota.get("used_credits").is_some() {
        used
    } else {
        (total - remaining).max(0.0)
    };
    let percent = if total > 0.0 {
        (remaining / total * 100.0).round().clamp(0.0, 100.0) as i32
    } else {
        100
    };
    result.windows.push(QuotaWindow::new("本月", percent, "月底重置"));
    if total > 0.0 {
        result.metrics.push(QuotaMetric::text(
            "额度明细",
            format!("{:.2} / {:.2} (余 {:.2})", computed_used, total, remaining),
        ));
    }
    result.ok = true;
    result
}

fn mimo_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if a.quota_mode == QuotaMode::None {
        return vec![];
    }
    if !a.windows.is_empty() {
        if let Some(detail) = find_metric(a, "额度明细") {
            return vec![QuotaMetric::text("已用", compact(&detail.value))];
        }
        return default_window_card_metrics(a);
    }
    let mut out = default_balance_card_metrics(a);
    if let Some(status) = find_metric(a, "状态") {
        if status.value == "不可用" {
            out.push(status.clone());
        }
    }
    out
}

// ---------- StepFun ----------

fn format_compact_number(val: f64) -> String {
    if val >= 1e9 {
        format!("{:.2}B", val / 1e9)
    } else if val >= 1e6 {
        format!("{:.2}M", val / 1e6)
    } else if val >= 1e3 {
        format!("{:.1}K", val / 1e3)
    } else {
        format!("{}", val.round() as i64)
    }
}

fn stepfun_reset_from_keys(obj: &Value, keys: &[&str]) -> String {
    for key in keys {
        let v = match obj.get(*key) {
            Some(v) => v,
            None => continue,
        };
        let n = json_int64(v, 0);
        if n <= 0 {
            continue;
        }
        let ms = if n > 1_000_000_000_000 { n } else { n * 1000 };
        if let Some(dt) = Local.timestamp_millis_opt(ms).single() {
            let fmt = if dt.year() == now_year() {
                "%m-%d %H:%M"
            } else {
                "%Y-%m-%d %H:%M"
            };
            return format!("{} 重置", dt.format(fmt));
        }
    }
    "自动重置".to_string()
}

fn stepfun_window_label(obj: &Value) -> String {
    let raw = obj
        .get("type")
        .and_then(|v| v.as_str())
        .or_else(|| obj.get("name").and_then(|v| v.as_str()))
        .or_else(|| obj.get("window").and_then(|v| v.as_str()))
        .unwrap_or("");
    let lower = raw.to_lowercase();
    if lower.contains("5h") || lower.contains("five") {
        "5h".to_string()
    } else if lower.contains("week") || lower.contains("7d") {
        "本周".to_string()
    } else if lower.contains("month") || lower.contains("30d") {
        "本月".to_string()
    } else if raw.is_empty() {
        "额度".to_string()
    } else {
        raw.to_string()
    }
}

fn parse_step_plan_usage(root: &Value) -> QuotaFetchResult {
    let mut result = QuotaFetchResult::default();
    let plan = root.get("plan").cloned().unwrap_or(json!({}));
    if let Some(name) = plan.get("name").and_then(|v| v.as_str()) {
        if !name.trim().is_empty() {
            result.metrics.push(QuotaMetric::text("套餐", name.trim()));
        }
    }
    let subscription = plan.get("subscription").cloned().unwrap_or(json!({}));
    let expiry = stepfun_reset_from_keys(
        &subscription,
        &["expires_at_ms", "expire_at_ms", "expires_at", "expire_at"],
    );
    if expiry != "自动重置" {
        result
            .metrics
            .push(QuotaMetric::text("套餐到期", expiry.trim_end_matches(" 重置").to_string()));
    }
    let quota = root.get("quota").cloned().unwrap_or(json!({}));
    let has_allowed = quota.get("allowed").is_some();
    let allowed = quota.get("allowed").and_then(|v| v.as_bool()).unwrap_or(true);
    let reason = quota.get("reason").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if (has_allowed && !allowed) || !reason.is_empty() {
        let status = if !allowed {
            if reason.is_empty() {
                "已受限".to_string()
            } else {
                format!("受限: {}", reason)
            }
        } else {
            reason.clone()
        };
        result.metrics.push(QuotaMetric::text("额度状态", status));
    }
    if let Some(windows) = quota.get("windows").and_then(|v| v.as_array()) {
        for window in windows {
            let mut remaining: i32 = -1;
            if let Some(up) = window
                .get("used_percent")
                .and_then(|v| v.as_f64())
                .or_else(|| window.get("usedPercent").and_then(|v| v.as_f64()))
            {
                remaining = (100 - up.round() as i64).clamp(0, 100) as i32;
            } else if let Some(lr) = window.get("left_rate").and_then(|v| v.as_f64()) {
                remaining = (lr * 100.0).round().clamp(0.0, 100.0) as i32;
            }
            if remaining < 0 {
                continue;
            }
            result.windows.push(QuotaWindow::new(
                stepfun_window_label(window),
                remaining,
                stepfun_reset_from_keys(
                    window,
                    &["resets_at_ms", "reset_at_ms", "resets_at", "reset_at", "expires_at_ms", "expire_at_ms"],
                ),
            ));
        }
    }
    let mut total = 0.0;
    let mut remaining_credits = 0.0;
    let mut weighted_used: f64 = -1.0;
    let mut earliest_reset: i64 = 0;
    if let Some(buckets) = quota.get("credit_buckets").and_then(|v| v.as_array()) {
        for bucket in buckets {
            let b_total = json_double(bucket.get("total").unwrap_or(&json!(0)), 0.0);
            let b_remaining = json_double(bucket.get("remaining").unwrap_or(&json!(0)), 0.0);
            total += b_total;
            remaining_credits += b_remaining;
            if weighted_used < 0.0 {
                if let Some(up) = bucket
                    .get("used_percent")
                    .and_then(|v| v.as_f64())
                    .or_else(|| bucket.get("usedPercent").and_then(|v| v.as_f64()))
                {
                    weighted_used = up;
                }
            }
            let mut reset = json_int64(bucket.get("resets_at_ms").unwrap_or(&json!(0)), 0);
            if reset <= 0 {
                reset = json_int64(bucket.get("reset_at_ms").unwrap_or(&json!(0)), 0);
            }
            if reset <= 0 {
                reset = json_int64(bucket.get("expires_at_ms").unwrap_or(&json!(0)), 0);
            }
            if reset <= 0 {
                reset = json_int64(bucket.get("expire_at_ms").unwrap_or(&json!(0)), 0);
            }
            if reset > 0 && (earliest_reset == 0 || reset < earliest_reset) {
                earliest_reset = reset;
            }
            if b_total > 0.0 {
                let b_used = (b_total - b_remaining).max(0.0);
                let b_type = bucket.get("type").and_then(|v| v.as_str()).unwrap_or("").trim();
                let label = if b_type == "subscription" {
                    "订阅额度"
                } else if b_type == "topup" {
                    "加油包"
                } else if b_type.is_empty() {
                    "额度明细"
                } else {
                    b_type
                };
                result.metrics.push(QuotaMetric::text(
                    label,
                    format!(
                        "{} / {} (余 {})",
                        format_compact_number(b_used),
                        format_compact_number(b_total),
                        format_compact_number(b_remaining)
                    ),
                ));
            }
        }
        if !buckets.is_empty() {
            let mut remaining = 100i32;
            if total > 0.0 {
                remaining = (remaining_credits / total * 100.0).round().clamp(0.0, 100.0) as i32;
            } else if weighted_used >= 0.0 {
                remaining = (100 - weighted_used.round() as i64).clamp(0, 100) as i32;
            }
            let reset_obj = if earliest_reset > 0 {
                json!({"resets_at_ms": earliest_reset})
            } else {
                json!({})
            };
            result.windows.push(QuotaWindow::new(
                "本月",
                remaining,
                stepfun_reset_from_keys(&reset_obj, &["resets_at_ms"]),
            ));
        }
    }
    result.ok = !result.windows.is_empty();
    if !result.ok {
        result.error = "StepFun 未返回可用额度窗口".to_string();
    }
    result
}

fn parse_stepfun_dashboard(root: &Value) -> QuotaFetchResult {
    let mut result = QuotaFetchResult::default();
    let five = json_double(root.get("five_hour_usage_left_rate").unwrap_or(&json!(-1)), -1.0);
    if five >= 0.0 {
        result.windows.push(QuotaWindow::new(
            "5h",
            (five * 100.0).round().clamp(0.0, 100.0) as i32,
            stepfun_reset_from_keys(root, &["five_hour_usage_reset_time"]),
        ));
    }
    let weekly = json_double(root.get("weekly_usage_left_rate").unwrap_or(&json!(-1)), -1.0);
    if weekly >= 0.0 {
        result.windows.push(QuotaWindow::new(
            "本周",
            (weekly * 100.0).round().clamp(0.0, 100.0) as i32,
            stepfun_reset_from_keys(root, &["weekly_usage_reset_time"]),
        ));
    }
    let credit = root.get("plan_credit_rate_limit").cloned().unwrap_or(json!({}));
    let mut credit_left = json_double(
        credit.get("subscription_credit_left_rate").unwrap_or(&json!(-1)),
        -1.0,
    );
    if credit_left < 0.0 {
        credit_left = json_double(credit.get("topup_credit_left_rate").unwrap_or(&json!(-1)), -1.0);
    }
    let mut total = 0.0;
    let mut residual = 0.0;
    if let Some(buckets) = credit.get("credit_buckets").and_then(|v| v.as_array()) {
        for b in buckets {
            total += json_double(b.get("credit_total").unwrap_or(&json!(0)), 0.0);
            residual += json_double(b.get("credit_residual").unwrap_or(&json!(0)), 0.0);
        }
    }
    if total > 0.0 {
        credit_left = residual / total;
    }
    if credit_left >= 0.0 {
        result.windows.push(QuotaWindow::new(
            "本月",
            (credit_left * 100.0).round().clamp(0.0, 100.0) as i32,
            stepfun_reset_from_keys(&credit, &["subscription_credit_reset_time"]),
        ));
    }
    result.ok = !result.windows.is_empty();
    if !result.ok {
        result.error = "StepFun 未返回可用额度窗口".to_string();
    }
    result
}

fn parse_stepfun_balance(root: &Value) -> QuotaFetchResult {
    let mut result = QuotaFetchResult::default();
    let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
        root["data"].clone()
    } else {
        root.clone()
    };
    let cash = json_double(data.get("total_cash_balance").unwrap_or(&json!(0)), 0.0);
    let voucher = json_double(data.get("total_voucher_balance").unwrap_or(&json!(0)), 0.0);
    let mut total = if data.get("balance").is_some() {
        json_double(data.get("balance").unwrap(), 0.0)
    } else {
        cash + voucher
    };
    if total <= 0.0 && (cash > 0.0 || voucher > 0.0) {
        total = cash + voucher;
    }
    result.balance_text = format!("¥{:.2}", total);
    result
        .metrics
        .push(QuotaMetric::text("余额", result.balance_text.clone()));
    if data.get("total_cash_balance").is_some() {
        result
            .metrics
            .push(QuotaMetric::text("现金", format!("¥{:.2}", cash)));
    }
    if data.get("total_voucher_balance").is_some() {
        result
            .metrics
            .push(QuotaMetric::text("代金券", format!("¥{:.2}", voucher)));
    }
    result.ok = true;
    result
}

fn parse_stepfun(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    if !root.is_object() {
        return QuotaFetchResult::failure("响应不是有效 JSON");
    }
    if root.get("quota").map(|q| q.is_object()).unwrap_or(false)
        && (root.get("schema_version").is_some()
            || root["quota"].get("credit_buckets").is_some()
            || root["quota"].get("windows").is_some())
    {
        return parse_step_plan_usage(&root);
    }
    if root.get("five_hour_usage_left_rate").is_some()
        || root.get("weekly_usage_left_rate").is_some()
        || root.get("plan_credit_rate_limit").is_some()
    {
        return parse_stepfun_dashboard(&root);
    }
    let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
        root["data"].clone()
    } else {
        root.clone()
    };
    if data.get("balance").is_some()
        || data.get("total_cash_balance").is_some()
        || data.get("total_voucher_balance").is_some()
    {
        return parse_stepfun_balance(&root);
    }
    let mut total = json_double(data.get("total_credits").unwrap_or(&json!(-1)), -1.0);
    if total < 0.0 {
        total = json_double(data.get("total_quota").unwrap_or(&json!(-1)), -1.0);
    }
    if total < 0.0 {
        total = json_double(data.get("limit").unwrap_or(&json!(-1)), -1.0);
    }
    let mut remaining = json_double(data.get("remaining_credits").unwrap_or(&json!(-1)), -1.0);
    if remaining < 0.0 {
        remaining = json_double(data.get("remaining_quota").unwrap_or(&json!(-1)), -1.0);
    }
    if remaining < 0.0 {
        remaining = json_double(data.get("remaining").unwrap_or(&json!(-1)), -1.0);
    }
    let mut used = json_double(data.get("used_credits").unwrap_or(&json!(-1)), -1.0);
    if used < 0.0 {
        used = json_double(data.get("used_quota").unwrap_or(&json!(-1)), -1.0);
    }
    if used < 0.0 {
        used = json_double(data.get("used").unwrap_or(&json!(-1)), -1.0);
    }
    if used < 0.0 && total > 0.0 && remaining >= 0.0 {
        used = total - remaining;
    }
    let percent: i32;
    if total > 0.0 && remaining >= 0.0 {
        percent = (remaining / total * 100.0).round().clamp(0.0, 100.0) as i32;
    } else if total > 0.0 && used >= 0.0 {
        percent = (100.0 - (used / total * 100.0).round()).clamp(0.0, 100.0) as i32;
    } else if remaining > 0.0 {
        percent = 100;
    } else {
        return parse_generic_quota_response(body);
    }
    let mut result = QuotaFetchResult::default();
    result.windows.push(QuotaWindow::new(
        "本月",
        percent,
        stepfun_reset_from_keys(&data, &["expire_at", "reset_at", "next_reset_time"]),
    ));
    result.ok = true;
    result
}

fn stepfun_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if a.quota_mode == QuotaMode::None {
        return vec![];
    }
    if !a.windows.is_empty() {
        if let Some(primary) = primary_window(a) {
            if primary.label.contains('5') {
                return default_window_card_metrics(a);
            }
        }
        if let Some(sub_quota) = find_metric(a, "订阅额度") {
            let mut out = vec![QuotaMetric::text("订阅额度", compact(&sub_quota.value))];
            if let Some(status) = find_metric(a, "额度状态") {
                out.push(status.clone());
            }
            return out;
        }
        return default_window_card_metrics(a);
    }
    default_balance_card_metrics(a)
}

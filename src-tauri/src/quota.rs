use crate::model::{QuotaMetric, QuotaMode, QuotaWindow, SubscriptionAccount};
use chrono::{Local, TimeZone};

pub use crate::quota_types::*;

// ---------- Shared presentation / projection layer ----------

/// Pure projection from a structured `QuotaSnapshot` to UI / WidgetKit-compatible view fields.
pub struct QuotaProjection {
    pub windows: Vec<QuotaWindow>,
    pub balance_text: String,
    pub status_metrics: Vec<QuotaMetric>,
    pub card_metrics: Vec<QuotaMetric>,
}

pub fn project_snapshot(snapshot: &QuotaSnapshot, quota_mode: QuotaMode) -> QuotaProjection {
    let primary_wins = snapshot.primary_windows();

    // 1. Project windows (carrying both legacy formatted text and structured period/resetAtMs).
    let windows: Vec<QuotaWindow> = primary_wins
        .iter()
        .map(|w| {
            QuotaWindow::new(w.display_label(), w.remaining_percent, w.reset.format_zh())
                .with_metadata(w.period.period_key(), w.reset.epoch_ms())
        })
        .collect();

    // 2. Project balance headline text.
    let balance_text = build_balance_text(&snapshot.balances);

    // 3. Project detailed status metrics.
    let mut status_metrics: Vec<QuotaMetric> = vec![];

    if let Some(plan) = &snapshot.plan {
        if !plan.name.trim().is_empty() {
            status_metrics.push(QuotaMetric::text("套餐", plan.name.trim()));
        }
        if let Some(ms) = plan.expires_at_ms {
            if ms > 0 {
                status_metrics.push(QuotaMetric::text("套餐到期", format_epoch_ms_zh(ms, "")));
            }
        }
    }

    for b in &snapshot.balances {
        match &b.kind {
            BalanceKind::Available { .. } => {
                let lbl = b
                    .label
                    .clone()
                    .unwrap_or_else(|| b.currency.zh_label("余额"));
                status_metrics.push(QuotaMetric::text(lbl, b.primary_text()));
            }
            BalanceKind::Unlimited => {
                status_metrics.push(QuotaMetric::text("硬性上限", "不限额度"));
            }
            BalanceKind::UsedOnly { used } => {
                status_metrics.push(QuotaMetric::text(
                    "累计已用",
                    b.currency.format_amount(*used),
                ));
            }
            BalanceKind::Limit { hard, soft } => {
                status_metrics.push(QuotaMetric::text(
                    "硬性上限",
                    b.currency.format_amount(*hard),
                ));
                if let Some(s) = soft {
                    if *s > 0.0 {
                        status_metrics
                            .push(QuotaMetric::text("软性上限", b.currency.format_amount(*s)));
                    }
                }
            }
            BalanceKind::KeyStatus { .. } => {}
        }
        for comp in &b.components {
            status_metrics.push(QuotaMetric::text(
                comp.label.clone(),
                comp.currency.format_amount(comp.amount),
            ));
        }
        if let Some(ms) = b.expires_at_ms {
            if ms > 0 {
                status_metrics.push(QuotaMetric::text("有效期至", format_epoch_ms_full(ms)));
            }
        }
    }

    for w in &primary_wins {
        let lbl = w.display_label();
        if let Some(q) = &w.quantity {
            let mut val = q.format_detail();
            if w.exceeded {
                val.push_str(" (已超限)");
            }
            status_metrics.push(QuotaMetric::text(format!("{}用量", lbl), val));
        }
        if let Some(note) = &w.status_note {
            status_metrics.push(QuotaMetric::text(format!("{}状态", lbl), note.clone()));
        }
    }

    // Group scoped windows by scope label for concise status rows.
    let mut seen_scopes: Vec<String> = vec![];
    for w in snapshot.scoped_windows() {
        let scope = w.scope.clone().unwrap_or_else(|| "其他额度".into());
        if !seen_scopes.contains(&scope) {
            seen_scopes.push(scope);
        }
    }
    for scope in seen_scopes {
        let scoped: Vec<&RateWindow> = snapshot
            .scoped_windows()
            .into_iter()
            .filter(|w| w.scope.as_deref() == Some(scope.as_str()))
            .collect();
        let mut parts = vec![];
        for w in scoped {
            let mut part = format!("{}余 {}%", w.display_label(), w.remaining_percent);
            if let Some(ms) = w.reset.epoch_ms() {
                part.push_str(&format!(" ({})", format_epoch_ms_zh(ms, " 重置")));
            }
            if let Some(q) = &w.quantity {
                part.push_str(&format!(" · {}", q.format_used_limit()));
            }
            parts.push(part);
        }
        if !parts.is_empty() {
            status_metrics.push(QuotaMetric::text(scope, parts.join(" · ")));
        }
    }

    for extra in &snapshot.extras {
        status_metrics.push(QuotaMetric::text(extra.label.clone(), extra.value.clone()));
    }

    match &snapshot.status {
        AccountQuotaStatus::Available | AccountQuotaStatus::Unknown => {}
        AccountQuotaStatus::Limited { reason } => {
            let txt = if reason.trim().is_empty() {
                "已受限".into()
            } else {
                format!("受限: {}", reason.trim())
            };
            status_metrics.push(QuotaMetric::text("额度状态", txt));
        }
        AccountQuotaStatus::Disabled { reason } => {
            let txt = if reason.trim().is_empty() {
                "不可用".into()
            } else {
                reason.trim().to_string()
            };
            status_metrics.push(QuotaMetric::text("状态", txt));
        }
    }

    // 4. Project concise card metrics (used by PoolPage cards, FloatingWidget, WidgetKit).
    let card_metrics = if quota_mode == QuotaMode::None {
        vec![]
    } else {
        build_card_metrics(snapshot, &primary_wins)
    };

    QuotaProjection {
        windows,
        balance_text,
        status_metrics,
        card_metrics,
    }
}

fn build_balance_text(balances: &[BalanceBucket]) -> String {
    if balances.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = balances
        .iter()
        .map(|b| b.primary_text())
        .filter(|s| !s.trim().is_empty())
        .collect();
    parts.join(" · ")
}

fn build_card_metrics(snapshot: &QuotaSnapshot, primary_wins: &[&RateWindow]) -> Vec<QuotaMetric> {
    let mut out = vec![];

    // If the snapshot has both balances and windows (hybrid plan like Command Code), show
    // primary balance + primary window concisely; otherwise pick whichever is present.
    if !primary_wins.is_empty() {
        let primary = primary_wins[0];
        if !snapshot.balances.is_empty() {
            if let Some(first_bal) = snapshot.balances.first() {
                let lbl = first_bal.label.clone().unwrap_or_else(|| "可用余额".into());
                out.push(QuotaMetric::text(lbl, first_bal.primary_text()));
            }
        }
        if let Some(q) = &primary.quantity {
            out.push(QuotaMetric::text(
                format!("{}已用", primary.display_label()),
                q.format_used_limit(),
            ));
        } else {
            out.push(QuotaMetric::percent(
                primary.display_label(),
                primary.remaining_percent,
            ));
        }
    } else if !snapshot.balances.is_empty() {
        // Prefer non-zero balances when multiple currencies exist (e.g. DeepSeek CNY + USD).
        let non_zero: Vec<String> = snapshot
            .balances
            .iter()
            .filter(|b| !b.is_zero_available())
            .map(|b| b.primary_text())
            .collect();
        if !non_zero.is_empty() {
            let first = snapshot
                .balances
                .iter()
                .find(|b| !b.is_zero_available())
                .unwrap_or(&snapshot.balances[0]);
            match &first.kind {
                BalanceKind::Unlimited
                | BalanceKind::UsedOnly { .. }
                | BalanceKind::KeyStatus { .. } => {
                    out.push(QuotaMetric::text("", non_zero.join(" · ")));
                }
                _ => {
                    out.push(QuotaMetric::text("可用余额", non_zero.join(" · ")));
                }
            }
        } else {
            out.push(QuotaMetric::text(
                "可用余额",
                snapshot.balances[0].primary_text(),
            ));
        }
    }

    match &snapshot.status {
        AccountQuotaStatus::Disabled { reason } => {
            out.push(QuotaMetric::text(
                "状态",
                if reason.trim().is_empty() {
                    "不可用"
                } else {
                    reason.trim()
                },
            ));
        }
        AccountQuotaStatus::Limited { reason } => {
            out.push(QuotaMetric::text(
                "额度状态",
                if reason.trim().is_empty() {
                    "已受限".to_string()
                } else {
                    format!("受限: {}", reason.trim())
                },
            ));
        }
        _ => {}
    }

    out
}

/// Fallback card metrics for legacy persisted subscriptions loaded from SQLite before a
/// structured `QuotaSnapshot` has been fetched.
pub fn fallback_legacy_card_metrics(sub: &SubscriptionAccount) -> Vec<QuotaMetric> {
    if sub.quota_mode == QuotaMode::None {
        return vec![];
    }
    if let Some(w) = sub
        .windows
        .iter()
        .find(|w| w.period_key.as_deref() == Some("5h") || w.label.contains('5'))
        .or_else(|| sub.windows.first())
    {
        return vec![QuotaMetric::percent(w.label.clone(), w.remaining_percent)];
    }
    let bal = sub.balance_text.trim();
    if bal.is_empty() {
        return vec![];
    }
    if bal == "不限额度" || bal.starts_with("已用") || bal.starts_with("Key ") {
        vec![QuotaMetric::text("", bal)]
    } else {
        vec![QuotaMetric::text("可用余额", bal)]
    }
}

// ---------- Formatting helpers ----------

pub fn format_epoch_ms_full(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => String::new(),
    }
}

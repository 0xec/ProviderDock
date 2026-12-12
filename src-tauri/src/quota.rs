use crate::model::{QuotaMetric, QuotaMode, QuotaWindow, SubscriptionAccount};
use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};

/// Canonical reset period for a rate-limited quota window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum WindowPeriod {
    FiveHour,
    Daily,
    Weekly,
    Monthly,
    RollingHours(u32),
    RollingDays(u32),
    Custom(String),
}

impl WindowPeriod {
    pub fn default_label(&self) -> String {
        match self {
            WindowPeriod::FiveHour => "5小时".into(),
            WindowPeriod::Daily => "每日".into(),
            WindowPeriod::Weekly => "本周".into(),
            WindowPeriod::Monthly => "本月".into(),
            WindowPeriod::RollingHours(5) => "5小时".into(),
            WindowPeriod::RollingHours(h) => format!("{}小时", h),
            WindowPeriod::RollingDays(1) => "每日".into(),
            WindowPeriod::RollingDays(7) => "本周".into(),
            WindowPeriod::RollingDays(d) => format!("{}天", d),
            WindowPeriod::Custom(s) => {
                if s.trim().is_empty() {
                    "额度".into()
                } else {
                    s.trim().to_string()
                }
            }
        }
    }

    pub fn period_key(&self) -> String {
        match self {
            WindowPeriod::FiveHour => "5h".into(),
            WindowPeriod::Daily => "daily".into(),
            WindowPeriod::Weekly => "weekly".into(),
            WindowPeriod::Monthly => "monthly".into(),
            WindowPeriod::RollingHours(h) => format!("{}h", h),
            WindowPeriod::RollingDays(d) => format!("{}d", d),
            WindowPeriod::Custom(s) => format!("custom:{}", s),
        }
    }

    pub fn sort_rank(&self) -> u8 {
        match self {
            WindowPeriod::FiveHour => 0,
            WindowPeriod::RollingHours(_) => 1,
            WindowPeriod::Daily => 2,
            WindowPeriod::Weekly => 3,
            WindowPeriod::RollingDays(_) => 4,
            WindowPeriod::Monthly => 5,
            WindowPeriod::Custom(_) => 6,
        }
    }
}

/// Canonical reset time representation — keeps exact Unix ms when available.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum ResetSchedule {
    AtEpochMs(i64),
    EndOfMonth,
    Rolling,
    Unknown,
}

impl ResetSchedule {
    pub fn epoch_ms(&self) -> Option<i64> {
        match self {
            ResetSchedule::AtEpochMs(ms) if *ms > 0 => Some(*ms),
            _ => None,
        }
    }

    pub fn format_zh(&self) -> String {
        match self {
            ResetSchedule::AtEpochMs(ms) if *ms > 0 => format_epoch_ms_zh(*ms, " 重置"),
            ResetSchedule::EndOfMonth => "月底重置".into(),
            ResetSchedule::Rolling | ResetSchedule::Unknown | ResetSchedule::AtEpochMs(_) => {
                "自动重置".into()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaUnit {
    Usd,
    Cny,
    Credits,
    Tokens,
    Requests,
    Minutes,
    Custom(String),
}

impl QuotaUnit {
    pub fn format_amount(&self, v: f64) -> String {
        match self {
            QuotaUnit::Usd => format!("${:.2}", v),
            QuotaUnit::Cny => format!("¥{:.2}", v),
            QuotaUnit::Credits => {
                if v >= 1000.0 {
                    format_compact_number(v)
                } else if (v - v.round()).abs() < 1e-4 {
                    format!("{}", v.round() as i64)
                } else {
                    format!("{:.2}", v)
                }
            }
            QuotaUnit::Tokens => format_compact_number(v),
            QuotaUnit::Requests => format!("{}", v.round() as i64),
            QuotaUnit::Minutes => format!("{} 分钟", v.round() as i64),
            QuotaUnit::Custom(u) => format!("{:.2} {}", v, u),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaQuantity {
    pub used: f64,
    pub limit: f64,
    pub remaining: f64,
    pub unit: QuotaUnit,
}

impl QuotaQuantity {
    pub fn new(used: f64, limit: f64, remaining: f64, unit: QuotaUnit) -> Self {
        Self {
            used: used.max(0.0),
            limit: limit.max(0.0),
            remaining: remaining.max(0.0),
            unit,
        }
    }

    pub fn format_used_limit(&self) -> String {
        format!(
            "{} / {}",
            self.unit.format_amount(self.used),
            self.unit.format_amount(self.limit)
        )
    }

    pub fn format_detail(&self) -> String {
        format!(
            "{} / {} (余 {})",
            self.unit.format_amount(self.used),
            self.unit.format_amount(self.limit),
            self.unit.format_amount(self.remaining)
        )
    }
}

/// A single time-resetting quota window (e.g., 5-hour rolling, weekly, monthly).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateWindow {
    pub period: WindowPeriod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional scope when a provider reports separate windows per model/modality (e.g. "video").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub remaining_percent: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<QuotaQuantity>,
    pub reset: ResetSchedule,
    #[serde(default)]
    pub exceeded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_note: Option<String>,
}

impl RateWindow {
    pub fn new(period: WindowPeriod, remaining_percent: i32, reset: ResetSchedule) -> Self {
        Self {
            period,
            label: None,
            scope: None,
            remaining_percent: remaining_percent.clamp(0, 100),
            quantity: None,
            reset,
            exceeded: false,
            status_note: None,
        }
    }

    pub fn with_quantity(mut self, quantity: QuotaQuantity) -> Self {
        self.quantity = Some(quantity);
        self
    }

    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        self.scope = Some(scope.into());
        self
    }

    pub fn with_exceeded(mut self, exceeded: bool) -> Self {
        self.exceeded = exceeded;
        self
    }

    pub fn with_status_note(mut self, note: impl Into<String>) -> Self {
        let s = note.into();
        if !s.trim().is_empty() {
            self.status_note = Some(s);
        }
        self
    }

    pub fn display_label(&self) -> String {
        self.label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.period.default_label())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Currency {
    Cny,
    Usd,
    Credits,
    Other(String),
}

impl Currency {
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_uppercase().as_str() {
            "CNY" | "RMB" => Currency::Cny,
            "USD" => Currency::Usd,
            "CREDITS" => Currency::Credits,
            other => Currency::Other(other.to_string()),
        }
    }

    pub fn format_amount(&self, v: f64) -> String {
        let sign = if v < 0.0 { "-" } else { "" };
        let abs = v.abs();
        match self {
            Currency::Cny => format!("{}¥{:.2}", sign, abs),
            Currency::Usd => format!("{}${:.2}", sign, abs),
            Currency::Credits => format!("{}{:.2}", sign, abs),
            Currency::Other(code) => format!("{}{} {:.2}", sign, code, abs),
        }
    }

    pub fn zh_label(&self, kind: &str) -> String {
        match self {
            Currency::Cny => format!("人民币{}", kind),
            Currency::Usd => format!("美元{}", kind),
            Currency::Credits => kind.to_string(),
            Currency::Other(code) => format!("{} ({})", kind, code),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BalanceKind {
    Available { amount: f64 },
    Unlimited,
    UsedOnly { used: f64 },
    Limit { hard: f64, soft: Option<f64> },
    KeyStatus { active: bool, text: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceComponent {
    pub label: String,
    pub amount: f64,
    pub currency: Currency,
}

/// Monetary / credit balance bucket (supports multi-currency, breakdowns, limits, key status).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceBucket {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub currency: Currency,
    pub kind: BalanceKind,
    #[serde(default)]
    pub components: Vec<BalanceComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

impl BalanceBucket {
    pub fn available(currency: Currency, amount: f64) -> Self {
        Self {
            label: None,
            currency,
            kind: BalanceKind::Available { amount },
            components: vec![],
            expires_at_ms: None,
        }
    }

    pub fn primary_text(&self) -> String {
        match &self.kind {
            BalanceKind::Available { amount } => self.currency.format_amount(*amount),
            BalanceKind::Unlimited => "不限额度".into(),
            BalanceKind::UsedOnly { used } => {
                format!("已用 {}", self.currency.format_amount(*used))
            }
            BalanceKind::Limit { hard, .. } => self.currency.format_amount(*hard),
            BalanceKind::KeyStatus { text, .. } => text.clone(),
        }
    }

    pub fn is_zero_available(&self) -> bool {
        match &self.kind {
            BalanceKind::Available { amount } => amount.abs() < 0.005,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AccountQuotaStatus {
    #[default]
    Available,
    Limited {
        reason: String,
    },
    Disabled {
        reason: String,
    },
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaExtra {
    pub label: String,
    pub value: String,
}

/// Unified, strongly-typed quota snapshot returned by every Provider implementation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub fetched_at_ms: i64,
    #[serde(default)]
    pub status: AccountQuotaStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanInfo>,
    #[serde(default)]
    pub windows: Vec<RateWindow>,
    #[serde(default)]
    pub balances: Vec<BalanceBucket>,
    #[serde(default)]
    pub extras: Vec<QuotaExtra>,
}

impl QuotaSnapshot {
    pub fn now() -> Self {
        Self {
            fetched_at_ms: Local::now().timestamp_millis(),
            ..Default::default()
        }
    }

    pub fn has_data(&self) -> bool {
        !self.windows.is_empty() || !self.balances.is_empty() || !self.extras.is_empty()
    }

    /// Primary windows (those without a secondary model/modality scope), ordered canonically.
    pub fn primary_windows(&self) -> Vec<&RateWindow> {
        let mut list: Vec<&RateWindow> =
            self.windows.iter().filter(|w| w.scope.is_none()).collect();
        list.sort_by_key(|w| w.period.sort_rank());
        list
    }

    /// Secondary scoped windows (e.g. MiniMax video model quotas).
    pub fn scoped_windows(&self) -> Vec<&RateWindow> {
        self.windows.iter().filter(|w| w.scope.is_some()).collect()
    }
}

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
            let first = &snapshot.balances[0];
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

pub fn format_compact_number(val: f64) -> String {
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

pub fn format_epoch_ms_zh(ms: i64, suffix: &str) -> String {
    if ms <= 0 {
        return "自动重置".into();
    }
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => {
            let fmt = if dt.year() == Local::now().year() {
                "%m-%d %H:%M"
            } else {
                "%Y-%m-%d %H:%M"
            };
            format!("{}{}", dt.format(fmt), suffix)
        }
        None => "自动重置".into(),
    }
}

pub fn format_epoch_ms_full(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => String::new(),
    }
}

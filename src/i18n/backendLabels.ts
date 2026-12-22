import type { TFunction } from "i18next";
import type { QuotaMetric } from "../api";

export function localizeProviderName(
  providerId: string,
  fallbackName: string,
  t: TFunction
): string {
  switch (providerId) {
    case "stepfun":
      return t("providers.stepfun");
    case "glm":
      return t("providers.glm");
    case "mimo":
      return t("providers.mimo");
    case "custom":
      return t("providers.custom");
    default:
      return fallbackName;
  }
}

export function localizeQuotaWindowLabel(
  w: { label: string; period?: string },
  t: TFunction
): string {
  const period = (w.period ?? "").trim().toLowerCase();
  if (period === "5h") return t("quota.window.5h");
  if (period === "daily") return t("quota.window.daily");
  if (period === "weekly") return t("quota.window.weekly");
  if (period === "monthly") return t("quota.window.monthly");
  const rollingHours = /^(\d+)h$/.exec(period);
  if (rollingHours) {
    const h = Number(rollingHours[1]);
    return h === 5 ? t("quota.window.5h") : t("quota.window.hours", { count: h });
  }
  const rollingDays = /^(\d+)d$/.exec(period);
  if (rollingDays) {
    const d = Number(rollingDays[1]);
    if (d === 1) return t("quota.window.daily");
    if (d === 7) return t("quota.window.weekly");
    return t("quota.window.days", { count: d });
  }

  const raw = w.label.trim();
  if (raw === "5小时" || raw === "5小时窗口") return t("quota.window.5h");
  if (raw === "每日") return t("quota.window.daily");
  if (raw === "本周") return t("quota.window.weekly");
  if (raw === "本月") return t("quota.window.monthly");
  if (raw === "本周 / 月窗口") return t("quota.window.weekMonth");
  if (raw === "额度") return t("quota.window.quota");
  const zhHours = /^(\d+)小时$/.exec(raw);
  if (zhHours) return t("quota.window.hours", { count: Number(zhHours[1]) });
  const zhDays = /^(\d+)天$/.exec(raw);
  if (zhDays) return t("quota.window.days", { count: Number(zhDays[1]) });
  return raw;
}

export function localizeQuotaShortTag(
  w: { label: string; period?: string },
  t: TFunction
): string {
  const period = (w.period ?? "").trim().toLowerCase();
  if (period === "5h") return "5h";
  if (period === "daily") return t("quota.short.day");
  if (period === "weekly") return t("quota.short.week");
  if (period === "monthly") return t("quota.short.month");
  const s = w.label.trim().toLowerCase();
  if (s === "5h" || s.includes("5小时") || s.includes("5 hour")) return "5h";
  if (s === "daily" || s === "每日" || s === "1d") return t("quota.short.day");
  if (s === "week" || s === "weekly" || s === "7d" || s.includes("周")) return t("quota.short.week");
  if (s === "month" || s === "monthly" || s === "30d" || s.includes("月")) return t("quota.short.month");
  return localizeQuotaWindowLabel(w, t);
}

function localizeMetricLabel(raw: string, t: TFunction): string {
  const s = raw.trim();
  switch (s) {
    case "余额":
      return t("quota.metric.balance");
    case "可用余额":
      return t("quota.metric.availableBalance");
    case "套餐":
      return t("quota.metric.plan");
    case "套餐到期":
      return t("quota.metric.planExpires");
    case "硬性上限":
      return t("quota.metric.hardLimit");
    case "软性上限":
      return t("quota.metric.softLimit");
    case "累计已用":
      return t("quota.metric.totalUsed");
    case "有效期至":
      return t("quota.metric.validUntil");
    case "状态":
      return t("quota.metric.status");
    case "额度状态":
      return t("quota.metric.quotaStatus");
    case "其他额度":
      return t("quota.metric.otherQuota");
    case "视频额度":
      return t("quota.metric.videoQuota");
    case "充值":
    case "充值余额":
      return t("quota.metric.topUp");
    case "赠送":
    case "赠送余额":
      return t("quota.metric.bonus");
    case "月度剩余":
      return t("quota.metric.monthlyRemaining");
    case "5小时":
    case "每日":
    case "本周":
    case "本月":
      return localizeQuotaWindowLabel({ label: s }, t);
    default:
      break;
  }
  if (s.endsWith("已用")) {
    const base = localizeQuotaWindowLabel({ label: s.slice(0, -2) }, t);
    return t("quota.metric.windowUsed", { label: base });
  }
  if (s.endsWith("用量")) {
    const base = localizeQuotaWindowLabel({ label: s.slice(0, -2) }, t);
    return t("quota.metric.windowUsage", { label: base });
  }
  if (s.endsWith("状态")) {
    const base = localizeQuotaWindowLabel({ label: s.slice(0, -2) }, t);
    return t("quota.metric.windowStatus", { label: base });
  }
  return raw;
}

function localizeMetricValue(raw: string, t: TFunction): string {
  let out = raw.trim();
  if (out === "不限额度") return t("quota.value.unlimited");
  if (out === "不可用") return t("quota.value.unavailable");
  if (out === "已受限") return t("quota.value.limited");
  if (out === "待查询") return t("quota.value.pending");
  if (out === "自动重置") return t("quota.reset.auto");
  if (out === "月底重置") return t("quota.reset.endOfMonth");
  if (out.startsWith("受限:")) {
    return t("quota.value.limitedReason", { reason: out.slice(3).trim() });
  }
  if (out.includes("(已超限)")) {
    out = out.replace("(已超限)", `(${t("quota.value.exceeded")})`);
  }
  out = out.replace(/\(余\s*([^)]+)\)/g, (_m, amt: string) =>
    `(${t("quota.value.remainingInline", { amount: amt.trim() })})`
  );
  out = out.replace(/(\d+)\s*分钟/g, (_m, n: string) =>
    t("quota.value.minutes", { count: Number(n) })
  );
  return out;
}

export function localizeQuotaMetric(m: QuotaMetric, t: TFunction): QuotaMetric {
  return {
    ...m,
    label: localizeMetricLabel(m.label, t),
    value: m.kind === "text" ? localizeMetricValue(m.value, t) : m.value,
  };
}

export function localizeMcpDesc(desc: string, t: TFunction): string {
  const trimmed = desc.trim();
  if (trimmed.startsWith("扫描自 ")) {
    const source = trimmed.slice("扫描自 ".length).trim();
    return t("mcp.scannedFrom", { source });
  }
  return desc;
}

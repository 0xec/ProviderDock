import type { TFunction } from "i18next";

export function parseResetDate(raw: string): Date | null {
  const text = raw.trim();
  if (!text) return null;
  const now = new Date();
  if (text.includes("月底")) {
    return new Date(now.getFullYear(), now.getMonth() + 1, 1, 0, 0, 0);
  }
  const full = text.match(/(\d{4})[-年](\d{1,2})[-月](\d{1,2})日?\s+(\d{1,2}):(\d{2})/);
  if (full) {
    return new Date(Number(full[1]), Number(full[2]) - 1, Number(full[3]), Number(full[4]), Number(full[5]), 0);
  }
  const short = text.match(/(\d{1,2})[-月](\d{1,2})日?\s+(\d{1,2}):(\d{2})/);
  if (short) {
    let d = new Date(now.getFullYear(), Number(short[1]) - 1, Number(short[2]), Number(short[3]), Number(short[4]), 0);
    if (d.getTime() < now.getTime() - 30 * 86400 * 1000) {
      d = new Date(now.getFullYear() + 1, Number(short[1]) - 1, Number(short[2]), Number(short[3]), Number(short[4]), 0);
    }
    return d;
  }
  return null;
}

export function formatResetCountdown(
  raw: string,
  t: TFunction,
  resetAtMs?: number,
): string {
  if (raw.trim() === "自动重置") return t("quota.reset.auto");
  if (raw.trim() === "月底重置" && (!resetAtMs || resetAtMs <= 0)) {
    const target = parseResetDate(raw);
    if (!target) return t("quota.reset.endOfMonth");
    const diff = Math.floor((target.getTime() - Date.now()) / 1000);
    if (diff <= 0) return t("quota.reset.soon");
    const hours = Math.floor(diff / 3600);
    const mins = Math.floor((diff % 3600) / 60);
    if (hours >= 24) {
      const days = Math.floor(hours / 24);
      const remHours = hours % 24;
      return remHours > 0
        ? t("quota.reset.daysHours", { days, hours: remHours })
        : t("quota.reset.days", { days });
    }
    if (hours > 0) return t("quota.reset.hoursMins", { hours, mins });
    return t("quota.reset.mins", { mins: Math.max(1, mins) });
  }
  const target =
    resetAtMs && Number.isFinite(resetAtMs) && resetAtMs > 0
      ? new Date(resetAtMs)
      : parseResetDate(raw);
  if (!target) return raw;
  const diff = Math.floor((target.getTime() - Date.now()) / 1000);
  if (diff <= 0) return t("quota.reset.soon");
  const hours = Math.floor(diff / 3600);
  const mins = Math.floor((diff % 3600) / 60);
  if (hours >= 24) {
    const days = Math.floor(hours / 24);
    const remHours = hours % 24;
    return remHours > 0
      ? t("quota.reset.daysHours", { days, hours: remHours })
      : t("quota.reset.days", { days });
  }
  if (hours > 0) {
    return t("quota.reset.hoursMins", { hours, mins });
  }
  return t("quota.reset.mins", { mins: Math.max(1, mins) });
}

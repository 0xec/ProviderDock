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

export function formatResetCountdown(raw: string): string {
  const target = parseResetDate(raw);
  if (!target) return raw;
  const diff = Math.floor((target.getTime() - Date.now()) / 1000);
  if (diff <= 0) return "即将重置";
  const hours = Math.floor(diff / 3600);
  const mins = Math.floor((diff % 3600) / 60);
  if (hours >= 24) {
    const days = Math.floor(hours / 24);
    const remHours = hours % 24;
    return remHours > 0 ? `${days}天${remHours}h后重置` : `${days}天后重置`;
  }
  if (hours > 0) {
    return `${hours}h${mins}m后重置`;
  }
  return `${Math.max(1, mins)}m后重置`;
}

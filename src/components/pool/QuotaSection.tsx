import { Flex, Progress, Typography } from "antd";
import { useTranslation } from "react-i18next";
import { useQuotaView } from "../../store";
import { formatResetCountdown } from "../../utils/format";
import { localizeQuotaMetric, localizeQuotaWindowLabel } from "../../i18n/backendLabels";
import type { Subscription } from "../../api";
import { useMacSurface } from "./surface";

const { Text } = Typography;

export function quotaColor(percent: number, remaining: boolean) {
  return remaining
    ? percent >= 60 ? "#30D158" : percent >= 25 ? "#FF9F0A" : "#FF453A"
    : percent <= 60 ? "#30D158" : percent <= 75 ? "#FF9F0A" : "#FF453A";
}

export function SubSummary({ sub, selected }: { sub: Subscription; selected: boolean }) {
  const { t } = useTranslation();
  const { display, label, remaining } = useQuotaView();
  const validWindows = sub.windows.filter((w) => w.remainingPercent >= 0);
  const isFiveHour = (w: (typeof validWindows)[number]) =>
    w.period === "5h" || /5\s*(?:小时|h)/i.test(w.label);
  const isMonthly = (w: (typeof validWindows)[number]) =>
    w.period === "monthly" || /月/.test(w.label);
  const isWeekly = (w: (typeof validWindows)[number]) =>
    w.period === "weekly" || /周/.test(w.label);
  // 默认按 5 小时、月度、周度回退；归零项仍是有效额度数据。
  const primaryWindow =
    validWindows.find(isFiveHour) ??
    validWindows.find(isMonthly) ??
    validWindows.find(isWeekly) ??
    validWindows[0];
  const percentMetric = sub.cardMetrics.find((m) => m.kind === "percent" && m.remainingPercent >= 0);
  const percent = primaryWindow?.remainingPercent ?? percentMetric?.remainingPercent;

  if (percent !== undefined) {
    const shownPercent = display(percent);
    const metricLabel = primaryWindow
      ? localizeQuotaWindowLabel(primaryWindow, t)
      : percentMetric
      ? localizeQuotaMetric(percentMetric, t).label
      : t("quota.window.quota");
    const percentColor = selected ? "#FFFFFF" : quotaColor(shownPercent, remaining);
    return (
      <Flex align="center" gap={6} style={{ minWidth: 0 }}>
        <span style={{ flexShrink: 0, whiteSpace: "nowrap" }}>{metricLabel} {label}</span>
        <Progress
          percent={shownPercent}
          showInfo={false}
          size="small"
          strokeColor={percentColor}
          railColor={selected ? "rgba(255,255,255,0.28)" : "rgba(127,127,127,0.2)"}
          style={{ flex: 1, minWidth: 24, margin: 0 }}
        />
        <span style={{ flexShrink: 0, minWidth: 32, textAlign: "right", color: percentColor, fontVariantNumeric: "tabular-nums" }}>
          {shownPercent}%
        </span>
      </Flex>
    );
  }

  if (sub.cardMetrics?.[0]?.value) return <>{localizeQuotaMetric(sub.cardMetrics[0], t).value}</>;
  return <>{sub.balanceText || t("quota.value.pending")}</>;
}

export function QuotaSection({ sub }: { sub: Subscription }) {
  const { t } = useTranslation();
  const { display, label, remaining } = useQuotaView();
  const { token, borderColor, groupStyle, pillBg } = useMacSurface();

  if (sub.isNoQuota) {
    return (
      <div style={{ ...groupStyle, padding: "12px 16px" }}>
        <Flex align="center" justify="space-between">
          <Text type="secondary" style={{ fontSize: 13 }}>{t("pool.billingMode")}</Text>
          <Text style={{ fontSize: 13 }}>{t("pool.noQuotaDesc")}</Text>
        </Flex>
      </div>
    );
  }

  const hasBalanceData = Boolean(sub.balanceText);
  const windows = sub.windows.length
    ? sub.windows
    : sub.isWindowMode && !hasBalanceData
    ? [
        { label: "5小时窗口", remainingPercent: -1, resetText: t("pool.configureKeyHint"), period: "5h" },
        { label: "本周 / 月窗口", remainingPercent: -1, resetText: t("pool.configureKeyHint") },
      ]
    : [];

  const showBalance = hasBalanceData && (!sub.isWindowMode || sub.windows.length === 0);
  const mergeBalanceWithMetrics = windows.length === 0 && showBalance;

  return (
    <>
      {mergeBalanceWithMetrics ? (
        <div style={{ ...groupStyle, overflow: "hidden" }}>
          <div
            style={{
              padding: "12px 16px",
              borderBottom: sub.statusMetrics.length > 0 ? `1px solid ${borderColor}` : "none",
            }}
          >
            <Flex vertical gap={2}>
              <Text type="secondary" style={{ fontSize: 12 }}>{t("pool.availableBalance")}</Text>
              <Text strong style={{ fontSize: 20, lineHeight: "28px" }}>
                {sub.balanceText}
              </Text>
            </Flex>
          </div>
          {sub.statusMetrics.length > 0 && (
            <div style={{ padding: "12px 16px" }}>
              <Flex gap={28} wrap>
                {sub.statusMetrics.map((raw, i) => {
                  const m = localizeQuotaMetric(raw, t);
                  return (
                    <Flex key={i} vertical gap={2}>
                      <Text type="secondary" style={{ fontSize: 11 }}>{m.label}</Text>
                      <Text strong style={{ fontSize: 13 }}>{m.value}</Text>
                    </Flex>
                  );
                })}
              </Flex>
            </div>
          )}
        </div>
      ) : (
        <>
          {(windows.length > 0 || showBalance) && (
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
                gap: 12,
              }}
            >
              {windows.map((w, i) => {
                const has = w.remainingPercent >= 0;
                const p = has ? Math.max(0, Math.min(100, display(w.remainingPercent))) : 0;
                const wLabel = localizeQuotaWindowLabel(w, t);
                return (
                  <div key={i} style={{ ...groupStyle, padding: "12px 16px" }}>
                    <Flex justify="space-between" align="center">
                      <Text type="secondary" style={{ fontSize: 12 }}>{wLabel}</Text>
                      <Text strong style={{ fontSize: 13, color: has ? quotaColor(p, remaining) : token.colorTextTertiary }}>
                        {has ? `${label} ${p}%` : t("pool.pendingRefresh")}
                      </Text>
                    </Flex>
                    <Progress
                      percent={has ? p : 0}
                      showInfo={false}
                      size={["100%", 6]}
                      strokeColor={has ? quotaColor(p, remaining) : undefined}
                      railColor={pillBg}
                      status={has ? "normal" : "exception"}
                      style={{ margin: "8px 0 6px" }}
                    />
                    <Text type="secondary" style={{ fontSize: 11 }}>
                      {w.resetText ? formatResetCountdown(w.resetText, t, w.resetAtMs) : "—"}
                    </Text>
                  </div>
                );
              })}
              {showBalance && (
                <div style={{ ...groupStyle, padding: "12px 16px" }}>
                  <Flex vertical justify="space-between" style={{ height: "100%" }}>
                    <Text type="secondary" style={{ fontSize: 12 }}>{t("pool.availableBalance")}</Text>
                    <Text strong style={{ fontSize: 20, lineHeight: "28px", marginTop: 4 }}>
                      {sub.balanceText}
                    </Text>
                  </Flex>
                </div>
              )}
            </div>
          )}

          {sub.statusMetrics.length > 0 && (
            <div style={{ ...groupStyle, padding: "12px 16px" }}>
              <Flex gap={28} wrap>
                {sub.statusMetrics.map((raw, i) => {
                  const m = localizeQuotaMetric(raw, t);
                  return (
                    <Flex key={i} vertical gap={2}>
                      <Text type="secondary" style={{ fontSize: 11 }}>{m.label}</Text>
                      <Text strong style={{ fontSize: 13 }}>{m.value}</Text>
                    </Flex>
                  );
                })}
              </Flex>
            </div>
          )}
        </>
      )}
    </>
  );
}

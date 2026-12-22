import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { App as AntApp, Button, ConfigProvider, Flex, Space, Tooltip, Typography } from "antd";
import {
  ReloadOutlined,
  CloseOutlined,
  ExpandOutlined,
  CompressOutlined,
  PushpinOutlined,
  PushpinFilled,
} from "@ant-design/icons";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";
import { api, FLOAT_EFFECTS, type Settings, type Subscription } from "./api";
import { applyUiMotion, isDarkMode, uiMotionEnabled, useThemeSettings, WIDGET_MODE_EVENT } from "./theme";
import { BrandAvatar, staggerDelay } from "./components/ui";
import { formatResetCountdown } from "./utils/format";
import { useAppLanguage } from "./i18n";
import {
  localizeQuotaMetric,
  localizeQuotaShortTag,
  localizeQuotaWindowLabel,
} from "./i18n/backendLabels";

const { Text } = Typography;

const CARD_SIZE = { width: 380, height: 330 };
const PILL_SIZE = { width: 210, height: 46 };

function useWidgetSnapshot() {
  const [snap, setSnap] = useState<{ subscriptions: Subscription[]; settings: Settings } | null>(null);
  const seqRef = useRef(0);
  const disposedRef = useRef(false);
  const load = useCallback(async () => {
    const seq = ++seqRef.current;
    try {
      const next = await api.floatingWidgetSnapshot();
      if (!disposedRef.current && seq === seqRef.current) {
        setSnap(next);
      }
    } catch {
      /* ignore */
    }
  }, []);
  useEffect(() => {
    disposedRef.current = false;
    load();
    const t = window.setInterval(load, 15000);
    let disposed = false;
    let unlistenSubs: (() => void) | undefined;
    listen("subscriptions-updated", () => {
      if (!disposed) load();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenSubs = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      disposedRef.current = true;
      window.clearInterval(t);
      unlistenSubs?.();
    };
  }, [load]);
  return { snap, reload: load };
}

function WidgetBody({ dark }: { dark: boolean }) {
  const { t } = useTranslation();
  const { snap, reload } = useWidgetSnapshot();
  const [mini, setMini] = useState(false);
  const [ready, setReady] = useState(false);
  const [alwaysOnTop, setAlwaysOnTop] = useState(true);
  const [opacity, setOpacity] = useState(1);
  const refreshingRef = useRef(false);
  const win = useMemo(() => getCurrentWindow(), []);
  const motion = uiMotionEnabled(snap?.settings ?? null);

  useEffect(() => {
    applyUiMotion(motion);
  }, [motion]);

  // Apply opacity changes broadcast by the backend immediately.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen<number>("float-opacity-changed", (e) => {
      setOpacity(Math.min(1, Math.max(0.2, e.payload)));
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!snap) return;
    setAlwaysOnTop(snap.settings.floatAlwaysOnTop !== "0" && snap.settings.floatAlwaysOnTop !== "false");
    setOpacity(Math.min(1, Math.max(0.2, snap.settings.floatOpacity ?? 1)));
  }, [snap?.settings.floatAlwaysOnTop, snap?.settings.floatOpacity]);

  // Adopt the configured default shape (0 = expanded card, 1 = edge pill).
  useEffect(() => {
    if (!snap) return;
    setMini((snap.settings.winWidgetMode ?? 0) === 1);
    setReady(true);
  }, [snap?.settings.winWidgetMode]);

  useEffect(() => {
    const onModeEvent = () => {
      reload();
    };
    window.addEventListener(WIDGET_MODE_EVENT, onModeEvent);
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen(WIDGET_MODE_EVENT, () => {
      if (!disposed) reload();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    // Also listen for float-widget-changed to sync visibility
    let unlistenFloatWidget: (() => void) | undefined;
    listen("float-widget-changed", () => {
      if (!disposed) reload();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenFloatWidget = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      window.removeEventListener(WIDGET_MODE_EVENT, onModeEvent);
      unlisten?.();
      unlistenFloatWidget?.();
    };
  }, [reload]);

  const allSubs = snap?.subscriptions ?? [];
  const widgetSubOrder = snap?.settings.widgetSubOrder ?? [];
  const excludedSubs = useMemo(
    () => new Set(snap?.settings.widgetSubSelected ?? []),
    [snap?.settings.widgetSubSelected]
  );
  const visibleSubs = useMemo(() => {
    const filtered = allSubs.filter(
      (s) => s.showInFloating !== false && s.quotaMode !== "none" && !excludedSubs.has(s.id)
    );
    if (widgetSubOrder.length === 0) return filtered;
    const orderMap = new Map(widgetSubOrder.map((id, i) => [id, i]));
    return [...filtered].sort(
      (a, b) => (orderMap.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (orderMap.get(b.id) ?? Number.MAX_SAFE_INTEGER)
    );
  }, [allSubs, widgetSubOrder, excludedSubs]);
  const subs = useMemo(() => visibleSubs.slice(0, 6), [visibleSubs]);

  // Keep the frameless window sized to whichever shape is showing.
  useEffect(() => {
    if (!ready) return;
    if (mini) {
      win.setSize(new LogicalSize(PILL_SIZE.width, PILL_SIZE.height)).catch(() => {});
    } else {
      const h = Math.max(150, 80 + subs.length * 48);
      win.setSize(new LogicalSize(CARD_SIZE.width, h)).catch(() => {});
    }
  }, [mini, ready, subs.length, win]);
  const mode = snap?.settings.quotaDisplayMode ?? "used";
  const remaining = mode === "remaining";
  const show = (p: number) => (remaining ? p : 100 - p);

  const latestRefresh = useMemo(() => {
    let bestText = "";
    let bestScore = -1;
    for (const s of subs) {
      const text = s.lastQuotaRefreshText?.trim();
      if (!text) continue;
      const parsed = Date.parse(text);
      const timeMatch = /(\d{1,2}):(\d{2})(?::(\d{2}))?/.exec(text);
      const score = Number.isFinite(parsed)
        ? parsed
        : timeMatch
        ? Number(timeMatch[1]) * 3600 + Number(timeMatch[2]) * 60 + Number(timeMatch[3] ?? 0)
        : 0;
      if (score > bestScore || (score === bestScore && text > bestText)) {
        bestScore = score;
        bestText = text;
      }
    }
    return bestText || t("widget.notRefreshedYet");
  }, [subs, t]);

  const refreshAll = async () => {
    if (refreshingRef.current) return;
    refreshingRef.current = true;
    try {
      await api.refreshAllQuotas();
      await reload();
    } catch (e) {
      console.error("Failed to refresh quotas:", e);
    } finally {
      refreshingRef.current = false;
    }
  };

  const toggleAlwaysOnTop = async () => {
    const next = !alwaysOnTop;
    setAlwaysOnTop(next);
    try {
      await api.setFloatingAlwaysOnTop(next);
    } catch {
      setAlwaysOnTop(!next);
    }
  };

  // Remember the expanded/pill shape as part of the widget state, so restarting
  // restores the same presentation as well as the window position.
  const setMiniMode = (next: boolean) => {
    setMini(next);
    void api.setSetting("winWidgetMode", next ? "1" : "0").catch(() => {});
  };

  // The tint rides on top of the native backdrop installed by the backend
  // (window.rs float_backdrop): below 100% the frosted NSVisualEffectView
  // shows through this translucent layer; at 100% the backend swaps in an
  // opaque solid layer and this alpha-1.0 tint makes the surface fully
  // opaque too. On Windows the selected DWM material (floatEffect) sits
  // behind the webview, so the tint is scaled down and the card fills the
  // whole window (radius 8 matches the native DWM rounded corners) or it
  // would hide the material.
  const nativeBackdrop =
    !mini &&
    typeof navigator !== "undefined" &&
    /Windows/i.test(navigator.userAgent) &&
    (snap?.settings.floatEffect ?? FLOAT_EFFECTS.ACRYLIC) !== FLOAT_EFFECTS.NONE;
  const tintOpacity = nativeBackdrop ? opacity * 0.6 : opacity;
  const surfaceBg = dark
    ? `rgba(19, 19, 21, ${tintOpacity.toFixed(3)})`
    : `rgba(248, 248, 250, ${tintOpacity.toFixed(3)})`;
  const surfaceBorder = dark ? "1px solid rgba(255, 255, 255, 0.14)" : "1px solid rgba(0, 0, 0, 0.08)";
  const textPrimary = dark ? "rgba(255, 255, 255, 0.92)" : "rgba(0, 0, 0, 0.88)";
  const textMuted = dark ? "rgba(255, 255, 255, 0.55)" : "rgba(0, 0, 0, 0.52)";
  const trackBg = dark ? "rgba(255, 255, 255, 0.14)" : "rgba(0, 0, 0, 0.10)";
  const fillBg = dark ? "rgba(255, 255, 255, 0.88)" : "rgba(0, 0, 0, 0.78)";
  const rowDivider = dark ? "1px solid rgba(255, 255, 255, 0.07)" : "1px solid rgba(0, 0, 0, 0.06)";

  // The 2px inset lets the card shadow show on the transparent window; with a
  // native backdrop the card must instead cover the window edge to edge.
  const frame = (body: ReactNode) => (
    <div style={{ padding: nativeBackdrop ? 0 : 2, height: "100%", background: "transparent" }}>
      {body}
    </div>
  );

  if (mini) {
    return frame(
      <div
        key="pill"
        className="ui-widget-in ui-surface-ease"
        style={{
          height: "100%",
          borderRadius: 999,
          background: surfaceBg,
          border: surfaceBorder,
          padding: "0 14px",
          cursor: "move",
          display: "flex",
          alignItems: "center",
          gap: 8,
          userSelect: "none",
          WebkitUserSelect: "none",
        }}
        onMouseDown={(e) => {
          if (e.button === 0 && !(e.target as HTMLElement).closest("button")) {
            win.startDragging().catch(() => {});
          }
        }}
      >
        <Text type="success">●</Text>
        <Text strong style={{ color: textPrimary }}>{t("widget.pillTitle")}</Text>
        <div style={{ flex: 1 }} />
        <Tooltip title={t("widget.expand")}>
          <Button type="text" size="small" icon={<ExpandOutlined />} onClick={() => setMiniMode(false)} />
        </Tooltip>
      </div>
    );
  }

  return frame(
    <div
      key="card"
      className="ui-widget-in ui-surface-ease"
      style={{
        height: "100%",
        borderRadius: nativeBackdrop ? 8 : 18,
        background: surfaceBg,
        border: surfaceBorder,
        boxShadow: nativeBackdrop ? "none" : "0 10px 28px rgba(0, 0, 0, 0.28)",
        display: "flex",
        flexDirection: "column",
        padding: "10px 12px 8px",
        color: textPrimary,
        overflow: "hidden",
        userSelect: "none",
        WebkitUserSelect: "none",
        cursor: "move",
      }}
      onMouseDown={(e) => {
        if (e.button === 0 && !(e.target as HTMLElement).closest("button")) win.startDragging();
      }}
    >
      {/* Header */}
      <Flex
        align="center"
        justify="space-between"
        style={{ marginBottom: 4, flexShrink: 0 }}
      >
        <Text style={{ fontSize: 12, fontWeight: 500, color: textMuted }}>{t("widget.title")}</Text>
        <Space size={2}>
          <Tooltip title={alwaysOnTop ? t("widget.pinnedTooltip") : t("widget.unpinnedTooltip")}>
            <Button
              type="text"
              size="small"
              icon={
                <span
                  key={alwaysOnTop ? "pinned" : "unpinned"}
                  className="ui-pop-in"
                  style={{ display: "inline-flex" }}
                >
                  {alwaysOnTop ? (
                    <PushpinFilled style={{ color: textPrimary }} />
                  ) : (
                    <PushpinOutlined style={{ color: textMuted, transform: "rotate(-45deg)" }} />
                  )}
                </span>
              }
              onClick={toggleAlwaysOnTop}
            />
          </Tooltip>
          <Tooltip title={t("widget.refreshAll")}>
            <Button
              type="text"
              size="small"
              icon={<ReloadOutlined style={{ color: textMuted }} />}
              onClick={refreshAll}
            />
          </Tooltip>
          <Tooltip title={t("widget.collapse")}>
            <Button
              type="text"
              size="small"
              icon={<CompressOutlined style={{ color: textMuted }} />}
              onClick={() => setMiniMode(true)}
            />
          </Tooltip>
          <Tooltip title={t("widget.close")}>
            <Button
              type="text"
              size="small"
              icon={<CloseOutlined style={{ color: textMuted }} />}
              onClick={async () => {
                await win.hide().catch(() => {});
                // Sync with floatVisible setting so settings page toggle updates
                try {
                  await api.setSetting("floatVisible", "false");
                } catch {
                  // Ignore errors
                }
              }}
            />
          </Tooltip>
        </Space>
      </Flex>

      {/* Subscription list */}
      <Flex vertical style={{ flex: 1, minHeight: 0, overflow: "hidden" }}>
        {subs.length === 0 && (
          <Flex align="center" justify="center" style={{ flex: 1 }}>
            <Text style={{ color: textMuted, fontSize: 12 }}>
              {allSubs.length > 0 ? t("widget.emptyVisible") : t("widget.emptyAll")}
            </Text>
          </Flex>
        )}
        {subs.map((s, idx) => (
          <SubRow
            key={s.id}
            index={idx}
            sub={s}
            show={show}
            remaining={remaining}
            isLast={idx === subs.length - 1}
            textPrimary={textPrimary}
            textMuted={textMuted}
            trackBg={trackBg}
            fillBg={fillBg}
            rowDivider={rowDivider}
          />
        ))}
      </Flex>

      {/* Footer */}
      <Flex justify="space-between" align="center" style={{ marginTop: 6, flexShrink: 0 }}>
        <Text style={{ fontSize: 10.5, color: textMuted }}>{t("widget.updatedAt", { time: latestRefresh })}</Text>
        <Text style={{ fontSize: 10.5, color: textMuted }}>{t("widget.totalSubs", { count: allSubs.length })}</Text>
      </Flex>
    </div>
  );
}

function SubRow({
  index,
  sub,
  show,
  remaining,
  isLast,
  textPrimary,
  textMuted,
  trackBg,
  fillBg,
  rowDivider,
}: {
  index: number;
  sub: Subscription;
  show: (p: number) => number;
  remaining: boolean;
  isLast: boolean;
  textPrimary: string;
  textMuted: string;
  trackBg: string;
  fillBg: string;
  rowDivider: string;
}) {
  const { t } = useTranslation();
  const windows = sub.windows ?? [];
  const metrics = sub.cardMetrics ?? [];

  const refreshMins = sub.refreshIntervalMinutes ?? 15;
  const everyText = t("widget.everyMinutes", { count: refreshMins });
  const subtitle =
    windows.length > 0
      ? `${windows.map((w) => localizeQuotaShortTag(w, t)).join("·")} · ${everyText}`
      : `${t("quota.metric.balance")} · ${everyText}`;

  return (
    <Flex
      align="center"
      gap={8}
      className="ui-list-item"
      style={{
        padding: "6px 0",
        borderBottom: isLast ? "none" : rowDivider,
        ...staggerDelay(index),
      }}
    >
      {/* Left: Icon + Name + Subtitle */}
      <Flex align="center" gap={8} style={{ flex: "0 0 116px", minWidth: 0 }}>
        <BrandAvatar name={sub.providerId} glyph={sub.glyph} color={textPrimary} size={18} />
        <Flex vertical style={{ minWidth: 0, flex: 1 }}>
          <Text strong ellipsis style={{ fontSize: 12.5, lineHeight: "16px", color: textPrimary }}>
            {sub.name}
          </Text>
          <Text ellipsis style={{ fontSize: 10, lineHeight: "13px", color: textMuted }}>
            {subtitle}
          </Text>
        </Flex>
      </Flex>

      {/* Right: Horizontal windows or balance metrics */}
      {windows.length > 0 ? (
        <Flex align="center" justify="flex-end" gap={8} style={{ flex: 1, minWidth: 0 }}>
          {windows.map((w, i) => {
            const has = w.remainingPercent >= 0;
            const p = has ? Math.max(0, Math.min(100, show(w.remainingPercent))) : 0;
            const wLabel = localizeQuotaWindowLabel(w, t);
            const resetDisplay = w.resetText ? formatResetCountdown(w.resetText, t, w.resetAtMs) : "";
            return (
              <Tooltip
                key={i}
                title={`${wLabel}: ${has ? `${remaining ? t("quota.remaining") : t("quota.used")} ${p}%` : t("common.unknown")}${resetDisplay ? ` (${resetDisplay})` : ""}`}
              >
                <Flex
                  vertical
                  gap={2}
                  style={{
                    flex: windows.length === 1 ? "0 0 76px" : "1 1 0",
                    minWidth: 0,
                  }}
                >
                  <Flex align="baseline" gap={3} style={{ minWidth: 0 }}>
                    <Text ellipsis style={{ fontSize: 10, color: textMuted }}>
                      {wLabel}
                    </Text>
                    <Text strong style={{ fontSize: 11, color: textPrimary, flexShrink: 0 }}>
                      {has ? `${p}%` : "--"}
                    </Text>
                  </Flex>
                  <div
                    style={{
                      width: "100%",
                      height: 3,
                      borderRadius: 999,
                      background: trackBg,
                      overflow: "hidden",
                    }}
                  >
                    <div
                      style={{
                        width: `${has ? p : 0}%`,
                        height: "100%",
                        borderRadius: 999,
                        background: fillBg,
                        transition: "width var(--ui-motion-slow) ease",
                      }}
                    />
                  </div>
                  {w.resetText ? (
                    <Text ellipsis style={{ fontSize: 9.5, lineHeight: "12px", color: textMuted }}>
                      {resetDisplay}
                    </Text>
                  ) : null}
                </Flex>
              </Tooltip>
            );
          })}
        </Flex>
      ) : (
        <Flex align="center" justify="flex-end" gap={12} style={{ flex: 1, minWidth: 0 }}>
          {metrics.length > 0 ? (
            metrics.map((rawMetric, i) => {
              const m = localizeQuotaMetric(rawMetric, t);
              return (
                <Flex key={i} vertical align="flex-end" style={{ minWidth: 0 }}>
                  <Text strong ellipsis style={{ fontSize: 13.5, lineHeight: "17px", color: textPrimary }}>
                    {m.value}
                  </Text>
                  <Text ellipsis style={{ fontSize: 10, lineHeight: "13px", color: textMuted }}>
                    {m.label}
                  </Text>
                </Flex>
              );
            })
          ) : (
            <Text style={{ fontSize: 11, color: textMuted }}>{sub.balanceText || t("quota.value.pending")}</Text>
          )}
        </Flex>
      )}
    </Flex>
  );
}

export default function FloatingWidget() {
  const { config, settings } = useThemeSettings();
  const { antdLocale } = useAppLanguage(settings?.language);
  const dark = isDarkMode(settings);

  return (
    <ConfigProvider locale={antdLocale} theme={config}>
      <AntApp style={{ height: "100%" }}>
        <WidgetBody dark={dark} />
      </AntApp>
    </ConfigProvider>
  );
}

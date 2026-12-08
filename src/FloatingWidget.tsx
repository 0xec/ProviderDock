import { useEffect, useMemo, useState } from "react";
import { App as AntApp, Button, Card, ConfigProvider, Flex, Progress, Space, Tooltip, Typography } from "antd";
import { ReloadOutlined, CloseOutlined, ExpandOutlined, CompressOutlined } from "@ant-design/icons";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import zhCN from "antd/locale/zh_CN";
import { api, type Snapshot, type Subscription } from "./api";
import { useThemeSettings, WIDGET_MODE_EVENT } from "./theme";
import { BrandAvatar } from "./ui";

const { Text } = Typography;

const CARD_SIZE = { width: 340, height: 470 };
const PILL_SIZE = { width: 230, height: 52 };

function useSnapshot() {
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const load = async () => {
    try {
      setSnap(await api.snapshot());
    } catch {
      /* ignore */
    }
  };
  useEffect(() => {
    load();
    const t = window.setInterval(load, 15000);
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen("usage-updated", () => {
      load();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      window.clearInterval(t);
      unlisten?.();
    };
  }, []);
  return { snap, reload: load };
}

function WidgetBody() {
  const { snap, reload } = useSnapshot();
  const [mini, setMini] = useState(false);
  const [ready, setReady] = useState(false);
  const win = getCurrentWindow();

  // Adopt the configured default shape (0 = expanded card, 1 = edge pill).
  useEffect(() => {
    const apply = () => {
      if (!snap) return;
      setMini((snap.settings.winWidgetMode ?? 0) === 1);
      setReady(true);
    };
    apply();
    window.addEventListener(WIDGET_MODE_EVENT, apply);
    return () => window.removeEventListener(WIDGET_MODE_EVENT, apply);
  }, [snap?.settings.winWidgetMode]);

  // Keep the frameless window sized to whichever shape is showing.
  useEffect(() => {
    if (!ready) return;
    const size = mini ? PILL_SIZE : CARD_SIZE;
    win.setSize(new LogicalSize(size.width, size.height)).catch(() => {});
  }, [mini, ready, win]);

  const subs = snap?.subscriptions ?? [];
  const mode = snap?.settings.quotaDisplayMode ?? "used";
  const remaining = mode === "remaining";
  const show = (p: number) => (remaining ? p : 100 - p);

  const latestRefresh = useMemo(() => {
    for (const s of subs) {
      if (s.lastQuotaRefreshText) return s.lastQuotaRefreshText;
    }
    return "尚未刷新";
  }, [subs]);

  const refreshAll = async () => {
    await api.refreshAllQuotas();
    await reload();
  };

  if (mini) {
    return (
      <Card
        size="small"
        styles={{ body: { padding: "10px 14px", height: "100%" } }}
        style={{ borderRadius: 999, cursor: "move", height: "100%" }}
        onMouseDown={(e) => {
          if (e.button === 0 && !(e.target as HTMLElement).closest("button")) win.startDragging();
        }}
      >
        <Flex align="center" gap={8} style={{ height: "100%" }}>
          <Text type="success">●</Text>
          <Text strong>AI 额度</Text>
          <div style={{ flex: 1 }} />
          <Tooltip title="展开">
            <Button type="text" size="small" icon={<ExpandOutlined />} onClick={() => setMini(false)} />
          </Tooltip>
        </Flex>
      </Card>
    );
  }

  return (
    <Card
      size="small"
      title={
        <div
          style={{ cursor: "move" }}
          onMouseDown={(e) => {
            if (e.button === 0) win.startDragging();
          }}
        >
          <Text strong style={{ fontSize: 15 }}>AI 额度助手总览</Text>
        </div>
      }
      extra={
        <Space size={4}>
          <Tooltip title="刷新全部">
            <Button type="text" size="small" icon={<ReloadOutlined />} onClick={refreshAll} />
          </Tooltip>
          <Tooltip title="收起">
            <Button type="text" size="small" icon={<CompressOutlined />} onClick={() => setMini(true)} />
          </Tooltip>
          <Tooltip title="关闭">
            <Button type="text" size="small" icon={<CloseOutlined />} onClick={() => win.hide()} />
          </Tooltip>
        </Space>
      }
      style={{
        borderRadius: 14,
        boxShadow: "0 8px 28px rgba(0,0,0,0.28)",
        height: "100%",
        display: "flex",
        flexDirection: "column",
      }}
      styles={{
        body: {
          flex: 1,
          minHeight: 0,
          display: "flex",
          flexDirection: "column",
          overflow: "auto",
          paddingTop: 8,
        },
      }}
    >
      <Flex vertical gap={6} style={{ flex: 1, minHeight: 0 }}>
        {subs.length === 0 && <Text type="secondary">暂无订阅</Text>}
        {subs.map((s) => (
          <SubRow key={s.id} sub={s} show={show} remaining={remaining} />
        ))}
      </Flex>
      <Flex justify="space-between" style={{ marginTop: 10 }}>
        <Text type="secondary" style={{ fontSize: 12 }}>更新于 {latestRefresh}</Text>
        <Text type="secondary" style={{ fontSize: 12 }}>{subs.length} 个订阅</Text>
      </Flex>
    </Card>
  );
}

function SubRow({ sub, show, remaining }: { sub: Subscription; show: (p: number) => number; remaining: boolean }) {
  const windows = sub.windows ?? [];
  const metrics = sub.cardMetrics ?? [];
  return (
    <div style={{ paddingBottom: 8, borderBottom: "1px solid rgba(128,128,128,0.18)" }}>
      <Flex align="center" gap={10}>
        <BrandAvatar name={sub.providerId} glyph={sub.glyph} color="currentColor" size={22} />
        <Flex vertical style={{ minWidth: 0, flex: 1 }}>
          <Text strong ellipsis>{sub.name}</Text>
          <Text type="secondary" style={{ fontSize: 11 }} ellipsis>
            {windows.length > 0
              ? `${windows.map((w) => w.label).join(" · ")} · 每${sub.refreshIntervalMinutes}m`
              : `余额 · 每${sub.refreshIntervalMinutes}m`}
          </Text>
        </Flex>
      </Flex>

      {windows.length > 0 ? (
        <Flex vertical gap={4} style={{ marginTop: 6 }}>
          {windows.map((w, i) => {
            const has = w.remainingPercent >= 0;
            const p = has ? show(w.remainingPercent) : 0;
            return (
              <Flex key={i} align="center" gap={8}>
                <Text style={{ fontSize: 11, width: 92 }} ellipsis>
                  {w.label} {has ? `${remaining ? "余 " : "已用 "}${p}%` : "--"}
                </Text>
                <Progress percent={has ? p : 0} showInfo={false} size="small" style={{ flex: 1, margin: 0 }} />
                <Text type="secondary" style={{ fontSize: 10, width: 66, textAlign: "right" }} ellipsis>
                  {w.resetText}
                </Text>
              </Flex>
            );
          })}
        </Flex>
      ) : (
        <Flex gap={12} style={{ marginTop: 6 }} justify="flex-end">
          {metrics.map((m, i) => (
            <Flex key={i} vertical align="flex-end">
              <Text strong style={{ fontSize: 14 }}>{m.value}</Text>
              <Text type="secondary" style={{ fontSize: 11 }}>{m.label}</Text>
            </Flex>
          ))}
          {metrics.length === 0 && <Text type="secondary" style={{ fontSize: 12 }}>{sub.balanceText || "待查询"}</Text>}
        </Flex>
      )}
    </div>
  );
}

export default function FloatingWidget() {
  const { config } = useThemeSettings();
  return (
    <ConfigProvider locale={zhCN} theme={config}>
      <AntApp>
        <div style={{ padding: 2, height: "100%" }}>
          <WidgetBody />
        </div>
      </AntApp>
    </ConfigProvider>
  );
}

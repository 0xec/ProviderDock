import { useEffect, useRef, useState, type ReactNode } from "react";
import type { InputRef } from "antd";
import {
  App as AntApp,
  Button,
  Checkbox,
  Col,
  Empty,
  Flex,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Progress,
  Row,
  Segmented,
  Select,
  Space,
  Switch,
  Tag,
  Tooltip,
  Typography,
  Alert,
  theme as antdTheme,
} from "antd";
import { PlusOutlined, ReloadOutlined, DeleteOutlined, EditOutlined, ThunderboltOutlined, SearchOutlined } from "@ant-design/icons";
import { useQuotaView, useSelection, useSnapshot, useToast } from "../store";
import { CARD_DARK_BORDER, CARD_LIGHT_BORDER, SIDEBAR_DARK_BG, cardSurface, isDarkMode, successPill } from "../theme";
import { BrandAvatar, CollapsibleSidebar } from "../components/ui";
import { formatResetCountdown } from "../utils/format";
import { REASONING_LEVEL_OPTIONS } from "../utils/thinkingMapping";
import { api, type ModelSpec, type Subscription } from "../api";

const { Text } = Typography;

function useMacSurface() {
  const { settings } = useSnapshot();
  const { token } = antdTheme.useToken();
  const dark = isDarkMode(settings);
  const borderColor = settings.highContrast
    ? token.colorBorderSecondary
    : dark
    ? CARD_DARK_BORDER
    : CARD_LIGHT_BORDER;

  return {
    dark,
    token,
    borderColor,
    groupStyle: {
      ...cardSurface(dark, !!settings.highContrast, token),
      boxShadow: "none",
    },
    pillBg: dark ? "rgba(255, 255, 255, 0.08)" : "rgba(0, 0, 0, 0.05)",
    sidebarBg: dark ? SIDEBAR_DARK_BG : token.colorBgElevated,
  };
}

function MacSection({
  title,
  extra,
  children,
}: {
  title?: string;
  extra?: ReactNode;
  children: ReactNode;
}) {
  return (
    <Flex vertical gap={6}>
      {(title || extra) && (
        <Flex align="center" justify="space-between" style={{ padding: "0 4px", minHeight: 24 }}>
          {title ? (
            <Text type="secondary" style={{ fontSize: 12, fontWeight: 500 }}>
              {title}
            </Text>
          ) : (
            <span />
          )}
          {extra}
        </Flex>
      )}
      {children}
    </Flex>
  );
}

export default function PoolPage({ sidebarOpen }: { sidebarOpen: boolean }) {
  const { subscriptions, agents, run, reload } = useSnapshot();
  const { selectedSubId, setSelectedSubId } = useSelection();
  const toast = useToast();
  const { dark, token, borderColor, groupStyle, pillBg, sidebarBg } = useMacSurface();
  const [editorOpen, setEditorOpen] = useState(false);
  const [editSub, setEditSub] = useState<Subscription | null>(null);
  const [addModelOpen, setAddModelOpen] = useState(false);
  const [paramTarget, setParamTarget] = useState<{ subId: string; model: ModelSpec } | null>(null);
  const dragFrom = useRef(-1);
  const dragOver = useRef(-1);
  const rowRefs = useRef<(HTMLElement | null)[]>([]);
  const dragCleanup = useRef<(() => void) | null>(null);
  const suppressClickRef = useRef(false);
  const [draggingIdx, setDraggingIdx] = useState(-1);
  const [dragOverIdx, setDragOverIdx] = useState(-1);

  useEffect(() => () => dragCleanup.current?.(), []);

  const sub = subscriptions.find((s) => s.id === selectedSubId) ?? subscriptions[0];

  return (
    <Flex style={{ height: "100%", width: "100%" }}>
      <CollapsibleSidebar open={sidebarOpen} width={236}>
        <Flex
          vertical
          style={{
            width: 236,
            height: "100%",
            background: sidebarBg,
            borderRight: `1px solid ${token.colorBorderSecondary}`,
          }}
        >
          <div
            style={{ flex: 1, overflow: "auto", padding: "6px 4px" }}
          >
            <Flex align="center" justify="space-between" style={{ padding: "8px 10px 6px" }}>
              <Text strong style={{ fontSize: 13 }}>
                已添加的 Plan（{subscriptions.length}）
              </Text>
              <Tooltip title="添加订阅">
                <Button
                  size="small"
                  type="primary"
                  icon={<PlusOutlined />}
                  onClick={() => {
                    setEditSub(null);
                    setEditorOpen(true);
                  }}
                />
              </Tooltip>
            </Flex>
            {subscriptions.length === 0 ? (
              <Empty description="尚未添加任何模型订阅或 API Key" style={{ marginTop: 32, marginBottom: 32 }} />
            ) : (
              <Flex vertical gap={2}>
                {subscriptions.map((s, index) => {
                  const selected = s.id === sub?.id;
                  const isDragging = draggingIdx === index;
                  const showTopLine = draggingIdx >= 0 && dragOverIdx === index && draggingIdx > index;
                  const showBottomLine = draggingIdx >= 0 && dragOverIdx === index && draggingIdx < index;
                  return (
                    <Flex
                      key={s.id}
                      ref={(el) => {
                        rowRefs.current[index] = el;
                      }}
                      align="center"
                      gap={10}
                      onMouseDown={(e) => {
                        if (e.button !== 0 || subscriptions.length < 2) return;
                        const startY = e.clientY;
                        let active = false;
                        dragCleanup.current?.();

                        const findTargetIndex = (clientY: number) => {
                          const count = subscriptions.length;
                          for (let i = 0; i < count; i++) {
                            const el = rowRefs.current[i];
                            if (!el) continue;
                            const rect = el.getBoundingClientRect();
                            if (clientY <= rect.bottom) {
                              return i;
                            }
                          }
                          return count - 1;
                        };

                        const onMove = (ev: MouseEvent) => {
                          if (!active) {
                            if (Math.abs(ev.clientY - startY) <= 4) return;
                            active = true;
                            dragFrom.current = index;
                            dragOver.current = index;
                            setDraggingIdx(index);
                            setDragOverIdx(index);
                          }
                          const nextIdx = findTargetIndex(ev.clientY);
                          if (dragOver.current !== nextIdx) {
                            dragOver.current = nextIdx;
                            setDragOverIdx(nextIdx);
                          }
                        };

                        const teardown = (commit: boolean) => {
                          window.removeEventListener("mousemove", onMove);
                          window.removeEventListener("mouseup", onUp);
                          dragCleanup.current = null;
                          if (active) {
                            suppressClickRef.current = true;
                            window.setTimeout(() => {
                              suppressClickRef.current = false;
                            }, 0);
                            const from = dragFrom.current;
                            const to = dragOver.current;
                            setDraggingIdx(-1);
                            setDragOverIdx(-1);
                            dragFrom.current = -1;
                            dragOver.current = -1;
                            if (commit && from >= 0 && to >= 0 && from !== to) {
                              run(() => api.moveSubscription(from, to));
                            }
                          }
                        };
                        const onUp = () => teardown(true);

                        dragCleanup.current = () => teardown(false);
                        window.addEventListener("mousemove", onMove);
                        window.addEventListener("mouseup", onUp);
                      }}
                      onClick={() => {
                        if (suppressClickRef.current) {
                          suppressClickRef.current = false;
                          return;
                        }
                        setSelectedSubId(s.id);
                      }}
                      style={{
                        cursor: draggingIdx >= 0 ? "grabbing" : "pointer",
                        userSelect: "none",
                        WebkitUserSelect: "none",
                        padding: "7px 9px",
                        margin: "3px 3px",
                        borderRadius: 8,
                        background: selected ? token.colorPrimary : "transparent",
                        opacity: isDragging ? 0.45 : 1,
                        boxShadow: showTopLine
                          ? `inset 0 2px 0 0 ${token.colorPrimary}`
                          : showBottomLine
                          ? `inset 0 -2px 0 0 ${token.colorPrimary}`
                          : undefined,
                        transition: "background 0.15s ease, opacity 0.12s ease",
                      }}
                    >
                      <BrandAvatar
                        name={s.providerId}
                        glyph={s.glyph}
                        color={selected ? "#FFFFFF" : "currentColor"}
                        size={26}
                      />
                      <Flex vertical style={{ minWidth: 0, flex: 1 }}>
                        <Text
                          strong
                          ellipsis
                          style={{
                            fontSize: 13,
                            lineHeight: "18px",
                            color: selected ? "#FFFFFF" : undefined,
                          }}
                        >
                          {s.name}
                        </Text>
                        <div
                          style={{
                            fontSize: 11,
                            lineHeight: "15px",
                            color: selected ? "rgba(255,255,255,0.85)" : token.colorTextSecondary,
                          }}
                        >
                          <SubSummary sub={s} selected={selected} />
                        </div>
                      </Flex>
                    </Flex>
                  );
                })}
              </Flex>
            )}
          </div>
        </Flex>
      </CollapsibleSidebar>

      <div
        style={{ flex: 1, overflow: "auto", minWidth: 0 }}
      >
        <Flex
          key={sub?.id ?? "empty"}
          vertical
          gap={16}
          className="ui-page"
          style={{ padding: 20 }}
        >
        {!sub ? (
          <div style={{ ...groupStyle, padding: "40px 24px" }}>
            <Empty description="尚未添加任何模型订阅或 API Key">
              <Button
                type="primary"
                icon={<PlusOutlined />}
                onClick={() => {
                  setEditSub(null);
                  setEditorOpen(true);
                }}
              >
                添加模型 Plan Token
              </Button>
            </Empty>
          </div>
        ) : (
          <>
            <div style={{ ...groupStyle, padding: "14px 16px" }}>
              <Flex align="center" gap={12} wrap>
                <BrandAvatar name={sub.providerId} glyph={sub.glyph} color="currentColor" size={40} />
                <Flex vertical flex={1} gap={2} style={{ minWidth: 200 }}>
                  <Flex align="center" gap={8} wrap>
                    <Text strong style={{ fontSize: 16, lineHeight: "22px" }}>
                      {sub.name}
                    </Text>
                    <span
                      style={{
                        fontSize: 11,
                        lineHeight: "18px",
                        padding: "0 7px",
                        borderRadius: 5,
                        background: pillBg,
                        color: token.colorTextSecondary,
                      }}
                    >
                      {sub.protocol || "OpenAI Chat"}
                    </span>
                  </Flex>
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    最后刷新 {sub.lastQuotaRefreshText || "—"} · 每 {sub.refreshIntervalMinutes} 分钟
                  </Text>
                </Flex>
                <Space size={8}>
                  <Button
                    variant="filled"
                    color="default"
                    icon={<EditOutlined />}
                    onClick={() => {
                      setEditSub(sub);
                      setEditorOpen(true);
                    }}
                  >
                    编辑
                  </Button>
                  <Button
                    variant="filled"
                    color="default"
                    icon={<ReloadOutlined />}
                    onClick={() =>
                      run(async () => {
                        const r = await api.refreshQuota(sub.id);
                        toast(r.toast);
                        return "";
                      })
                    }
                  >
                    刷新
                  </Button>
                  <Popconfirm
                    title={`删除订阅「${sub.name}」？`}
                    okText="删除"
                    cancelText="取消"
                    okButtonProps={{ danger: true }}
                    onConfirm={() => run(() => api.deleteSubscription(sub.id))}
                  >
                    <Button variant="filled" color="danger" icon={<DeleteOutlined />}>
                      删除
                    </Button>
                  </Popconfirm>
                </Space>
              </Flex>
            </div>

            <QuotaSection sub={sub} />

            <MacSection title={`正在使用此订阅的 Agent (${sub.usedByAgents.length})`}>
              <div style={{ ...groupStyle, padding: "12px 16px" }}>
                {sub.usedByAgents.length === 0 ? (
                  <Text type="secondary" style={{ fontSize: 13 }}>
                    可在「Agent」页选择此订阅的模型
                  </Text>
                ) : (
                  <Flex gap={10} wrap align="center">
                    {sub.usedByAgents.map((u, i) => {
                      const ag = agents.find((a) => a.name === u.agentName);
                      return (
                        <Tooltip key={i} title={`${u.agentName}: ${u.models}`}>
                          <span style={{ display: "inline-flex", cursor: "default" }}>
                            <BrandAvatar name={ag?.id ?? ""} glyph={ag?.glyph} color="currentColor" size={24} />
                          </span>
                        </Tooltip>
                      );
                    })}
                  </Flex>
                )}
              </div>
            </MacSection>

            <MacSection
              title="模型能力与参数配置"
              extra={
                <Button
                  size="small"
                  variant="filled"
                  color="default"
                  icon={<PlusOutlined />}
                  onClick={() => setAddModelOpen(true)}
                >
                  添加模型
                </Button>
              }
            >
              <div style={{ ...groupStyle, overflow: "hidden" }}>
                <div
                  style={{
                    padding: "10px 16px",
                    borderBottom: `1px solid ${borderColor}`,
                  }}
                >
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    支持自定义上下文长度、最大输出 Token、多模态输入（图片/PDF/视频）与思考强度，一次配置所有 Agent 继承。
                  </Text>
                </div>

                {sub.models.length === 0 ? (
                  <div style={{ padding: "20px 16px" }}>
                    <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="暂无模型" />
                  </div>
                ) : (
                  <div>
                    {sub.models.map((m, idx) => (
                      <Flex
                        key={m.id}
                        align="center"
                        justify="space-between"
                        gap={12}
                        wrap
                        style={{
                          padding: "11px 16px",
                          borderBottom:
                            idx < sub.models.length - 1 ? `1px solid ${borderColor}` : "none",
                        }}
                      >
                        <Flex vertical gap={5} style={{ flex: 1, minWidth: 200 }}>
                          <span
                            style={{
                              fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                              fontSize: 12,
                              fontWeight: 600,
                              padding: "1px 6px",
                              borderRadius: 5,
                              background: pillBg,
                              width: "fit-content",
                            }}
                            title={m.displayName && m.displayName !== m.id ? `模型 ID：${m.id}` : undefined}
                          >
                            {m.displayName || m.id}
                          </span>
                          <Flex align="center" gap={8} wrap>
                            <Text type="secondary" style={{ fontSize: 12 }}>
                              上下文 {m.contextLimitK >= 1000 ? `${+(m.contextLimitK / 1000).toFixed(1)}M` : `${m.contextLimitK}K`}
                            </Text>
                            <Text type="secondary" style={{ fontSize: 12 }}>
                              输出 {m.maxOutputTokensK}K
                            </Text>
                            <span
                              style={{
                                fontSize: 11,
                                lineHeight: "18px",
                                padding: "0 7px",
                                borderRadius: 5,
                                ...successPill(dark),
                              }}
                            >
                              输入 {m.inputModalities.join(", ")}
                            </span>
                            <span
                              style={{
                                fontSize: 11,
                                lineHeight: "18px",
                                padding: "0 7px",
                                borderRadius: 5,
                                background: dark ? "rgba(10, 132, 255, 0.14)" : "rgba(0, 122, 255, 0.10)",
                                color: dark ? "#60A5FA" : "#1D4ED8",
                              }}
                            >
                              思考 {m.reasoningLevels.length ? m.reasoningLevels.join(", ") : "不支持"}
                            </span>
                          </Flex>
                        </Flex>
                        <Space size={6}>
                          <Button
                            size="small"
                            variant="filled"
                            color="default"
                            onClick={() => sub && setParamTarget({ subId: sub.id, model: m })}
                          >
                            编辑
                          </Button>
                          <Tooltip title="从 models.dev 重新匹配该模型的上下文与价格">
                            <Button
                              size="small"
                              variant="filled"
                              color="default"
                              icon={<ThunderboltOutlined />}
                              onClick={() =>
                                run(async () => (await api.enrichModel(sub.id, m.id)) || "已重新匹配 models.dev")
                              }
                            />
                          </Tooltip>
                          <Popconfirm
                            title={`删除模型 ${m.displayName || m.id}？`}
                            okText="删除"
                            cancelText="取消"
                            okButtonProps={{ danger: true }}
                            onConfirm={() => run(() => api.removeModels(sub.id, [m.id]))}
                          >
                            <Button size="small" variant="filled" color="danger">
                              删除
                            </Button>
                          </Popconfirm>
                        </Space>
                      </Flex>
                    ))}
                  </div>
                )}
              </div>
            </MacSection>
          </>
        )}
        </Flex>
      </div>

      <SubEditor open={editorOpen} sub={editSub} onClose={() => setEditorOpen(false)} onSaved={async (msg) => { setEditorOpen(false); toast(msg); await reload(); }} />
      {sub && (
        <AddModelModal open={addModelOpen} sub={sub} onClose={() => setAddModelOpen(false)} onDone={async (msg) => { setAddModelOpen(false); toast(msg); await reload(); }} />
      )}
      {paramTarget && (() => {
        const targetSub = subscriptions.find((s) => s.id === paramTarget.subId);
        if (!targetSub) return null;
        return (
          <ParamModal
            sub={targetSub}
            model={paramTarget.model}
            onClose={() => setParamTarget(null)}
            onDone={async (msg) => { toast(msg); await reload(); }}
            onPartialError={() => { void reload(); }}
          />
        );
      })()}
    </Flex>
  );
}

function quotaColor(percent: number, remaining: boolean) {
  return remaining
    ? percent >= 60 ? "#30D158" : percent >= 25 ? "#FF9F0A" : "#FF453A"
    : percent <= 60 ? "#30D158" : percent <= 75 ? "#FF9F0A" : "#FF453A";
}

function SubSummary({ sub, selected }: { sub: Subscription; selected: boolean }) {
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
    const metricLabel = primaryWindow?.label ?? percentMetric?.label ?? "额度";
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

  if (sub.cardMetrics?.[0]?.value) return <>{sub.cardMetrics[0].value}</>;
  return <>{sub.balanceText || "待查询"}</>;
}

function QuotaSection({ sub }: { sub: Subscription }) {
  const { display, label, remaining } = useQuotaView();
  const { token, borderColor, groupStyle, pillBg } = useMacSurface();

  if (sub.isNoQuota) {
    return (
      <div style={{ ...groupStyle, padding: "12px 16px" }}>
        <Flex align="center" justify="space-between">
          <Text type="secondary" style={{ fontSize: 13 }}>计费模式</Text>
          <Text style={{ fontSize: 13 }}>自定义接口（不查询额度）</Text>
        </Flex>
      </div>
    );
  }

  const hasBalanceData = Boolean(sub.balanceText);
  const windows = sub.windows.length
    ? sub.windows
    : sub.isWindowMode && !hasBalanceData
    ? [
        { label: "5小时窗口", remainingPercent: -1, resetText: "配置 API Key 后点击「刷新」获取" },
        { label: "本周 / 月窗口", remainingPercent: -1, resetText: "配置 API Key 后点击「刷新」获取" },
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
              <Text type="secondary" style={{ fontSize: 12 }}>当前可用余额</Text>
              <Text strong style={{ fontSize: 20, lineHeight: "28px" }}>
                {sub.balanceText}
              </Text>
            </Flex>
          </div>
          {sub.statusMetrics.length > 0 && (
            <div style={{ padding: "12px 16px" }}>
              <Flex gap={28} wrap>
                {sub.statusMetrics.map((m, i) => (
                  <Flex key={i} vertical gap={2}>
                    <Text type="secondary" style={{ fontSize: 11 }}>{m.label}</Text>
                    <Text strong style={{ fontSize: 13 }}>{m.value}</Text>
                  </Flex>
                ))}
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
                return (
                  <div key={i} style={{ ...groupStyle, padding: "12px 16px" }}>
                    <Flex justify="space-between" align="center">
                      <Text type="secondary" style={{ fontSize: 12 }}>{w.label}</Text>
                      <Text strong style={{ fontSize: 13, color: has ? quotaColor(p, remaining) : token.colorTextTertiary }}>
                        {has ? `${label} ${p}%` : "待刷新"}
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
                    <Text type="secondary" style={{ fontSize: 11 }}>{w.resetText ? formatResetCountdown(w.resetText) : "—"}</Text>
                  </div>
                );
              })}
              {showBalance && (
                <div style={{ ...groupStyle, padding: "12px 16px" }}>
                  <Flex vertical justify="space-between" style={{ height: "100%" }}>
                    <Text type="secondary" style={{ fontSize: 12 }}>当前可用余额</Text>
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
                {sub.statusMetrics.map((m, i) => (
                  <Flex key={i} vertical gap={2}>
                    <Text type="secondary" style={{ fontSize: 11 }}>{m.label}</Text>
                    <Text strong style={{ fontSize: 13 }}>{m.value}</Text>
                  </Flex>
                ))}
              </Flex>
            </div>
          )}
        </>
      )}
    </>
  );
}

function MacFormRow({
  label,
  last = false,
  children,
}: {
  label: string;
  last?: boolean;
  children: ReactNode;
}) {
  const { borderColor } = useMacSurface();
  return (
    <Flex
      align="center"
      justify="space-between"
      gap={16}
      style={{
        padding: "7px 14px",
        minHeight: 38,
        borderBottom: last ? "none" : `1px solid ${borderColor}`,
      }}
    >
      <Text style={{ fontSize: 13, flexShrink: 0 }}>{label}</Text>
      <div style={{ flex: 1, display: "flex", justifyContent: "flex-end", minWidth: 0 }}>
        {children}
      </div>
    </Flex>
  );
}

function protocolLabelToOption(protocol: string | undefined, providerDefault: string | undefined): string {
  const p = (protocol || "").trim();
  if (!p || p.includes("/") || (providerDefault && p === providerDefault)) {
    return "__default__";
  }
  const low = p.toLowerCase();
  if (low === "openai chat" || low === "openai-completions") return "openai-completions";
  if (low === "openai responses" || low === "openai-responses") return "openai-responses";
  if (low === "anthropic" || low === "anthropic-messages") return "anthropic-messages";
  return "__default__";
}

function SubEditor({ open, sub, onClose, onSaved }: { open: boolean; sub: Subscription | null; onClose: () => void; onSaved: (msg: string) => void }) {
  const { providers } = useSnapshot();
  const toast = useToast();
  const { groupStyle } = useMacSurface();
  const [form] = Form.useForm();
  const [saving, setSaving] = useState(false);
  const subIdKey = sub?.id ?? "";

  useEffect(() => {
    if (!open) return;
    if (sub) {
      const prov = providers.find((p) => p.id === sub.providerId);
      const provDefaultProto = prov?.protocols;
      form.setFieldsValue({
        providerId: sub.providerId,
        name: sub.name,
        endpoint: sub.endpoint,
        quotaEndpoint: sub.quotaEndpoint,
        apiKey: "",
        teamId: sub.teamId,
        projectId: sub.projectId,
        refreshMinutes: sub.refreshIntervalMinutes,
        quotaMode: sub.quotaMode,
        protocol: protocolLabelToOption(sub.protocol, provDefaultProto),
        showInFloating: sub.showInFloating,
      });
    } else {
      form.resetFields();
      const prov = providers[0];
      form.setFieldsValue({
        providerId: prov?.id ?? "deepseek",
        endpoint: prov?.endpoint ?? "",
        refreshMinutes: 15,
        quotaMode: prov?.defaultQuotaMode ?? "balance",
        protocol: "__default__",
        showInFloating: true,
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, subIdKey]);

  const selectedProvider = Form.useWatch("providerId", form) ?? providers[0]?.id;
  const selectedQuotaMode = Form.useWatch("quotaMode", form) ?? "balance";
  const prov = providers.find((p) => p.id === selectedProvider);
  const modeEndpointPlaceholder =
    prov?.endpointsByMode?.[selectedQuotaMode as "window" | "balance" | "none"] || prov?.endpoint;

  const submit = async () => {
    if (saving) return;
    setSaving(true);
    try {
      const v = await form.validateFields();
      const res = await api.saveSubscription({
        subId: sub?.id ?? "",
        providerId: v.providerId,
        name: v.name ?? "",
        endpoint: v.endpoint ?? "",
        quotaEndpoint: v.quotaEndpoint ?? "",
        apiKey: v.apiKey ?? "",
        teamId: v.teamId ?? "",
        projectId: v.projectId ?? "",
        refreshMinutes: Math.min(10080, Math.max(1, Math.round(Number(v.refreshMinutes ?? 15)))),
        quotaMode: v.quotaMode ?? "balance",
        protocol: v.protocol ?? "__default__",
        showInFloating: v.showInFloating ?? true,
      });
      if (!res?.id) {
        toast(`⚠ ${res?.toast || "保存订阅失败"}`);
        return;
      }
      onSaved(res.toast);
    } catch (e: any) {
      if (e?.errorFields) return;
      toast(`⚠ 保存订阅失败: ${String(e?.message ?? e)}`);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      title={sub ? "编辑订阅" : "添加模型 Plan Token"}
      onCancel={onClose}
      onOk={submit}
      confirmLoading={saving}
      okText="保存"
      cancelText="取消"
      width={520}
      centered
    >
      <Form form={form} style={{ marginTop: 12 }}>
        <Flex vertical gap={12}>
          <div style={{ ...groupStyle, overflow: "hidden" }}>
            <MacFormRow label="模型 / 平台">
              <Form.Item name="providerId" rules={[{ required: true }]} style={{ marginBottom: 0 }}>
                <Select
                  size="small"
                  style={{ width: 220 }}
                  options={providers.map((p) => ({ label: p.name, value: p.id }))}
                  onChange={(id) => {
                    const np = providers.find((p) => p.id === id);
                    if (!np) return;
                    const mode = np.defaultQuotaMode as "window" | "balance" | "none";
                    const ep = np.endpointsByMode?.[mode] ?? np.endpoint;
                    const switched = !!sub && sub.providerId !== id;
                    form.setFieldsValue({
                      endpoint: ep,
                      quotaMode: np.defaultQuotaMode,
                      quotaEndpoint: "",
                      protocol: "__default__",
                      teamId: "",
                      projectId: "",
                      ...(switched ? { apiKey: "" } : {}),
                    });
                  }}
                />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="显示名称">
              <Form.Item name="name" style={{ marginBottom: 0 }}>
                <Input size="small" style={{ width: 220 }} placeholder={prov?.name} />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="Token / Key" last>
              <Form.Item name="apiKey" style={{ marginBottom: 0 }}>
                <Input.Password
                  size="small"
                  style={{ width: 280 }}
                  placeholder={
                    sub && selectedProvider === sub.providerId && sub.hasApiKey
                      ? `已保存 (${sub.apiKeyMask || "••••"})，留空保持不变`
                      : sub && sub.hasApiKey
                        ? "切换平台后需要重新填写 Token"
                        : "sk-..."
                  }
                  autoComplete="off"
                />
              </Form.Item>
            </MacFormRow>
          </div>

          <div style={{ ...groupStyle, overflow: "hidden" }}>
            <MacFormRow label="额度模式">
              <Form.Item name="quotaMode" style={{ marginBottom: 0 }}>
                <Segmented
                  size="small"
                  options={[
                    { label: "窗口", value: "window" },
                    { label: "余额", value: "balance" },
                    { label: "不查询", value: "none" },
                  ]}
                  onChange={(nextMode) => {
                    if (!prov?.endpointsByMode) return;
                    const cur = String(form.getFieldValue("endpoint") ?? "").trim();
                    const known = new Set(
                      [
                        "",
                        prov.endpoint,
                        prov.endpointsByMode.window,
                        prov.endpointsByMode.balance,
                        prov.endpointsByMode.none,
                      ].filter((v) => v !== undefined)
                    );
                    const nextEp = prov.endpointsByMode[nextMode as "window" | "balance" | "none"];
                    if (nextEp !== undefined && known.has(cur)) {
                      form.setFieldValue("endpoint", nextEp);
                    }
                  }}
                />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="接口协议">
              <Form.Item name="protocol" style={{ marginBottom: 0 }}>
                <Segmented
                  size="small"
                  options={[
                    { label: "默认", value: "__default__" },
                    { label: "Chat", value: "openai-completions" },
                    { label: "Responses", value: "openai-responses" },
                    { label: "Anthropic", value: "anthropic-messages" },
                  ]}
                />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="刷新频率">
              <Flex align="center" gap={6}>
                <Form.Item name="refreshMinutes" style={{ marginBottom: 0 }}>
                  <InputNumber size="small" min={1} max={10080} precision={0} style={{ width: 72 }} />
                </Form.Item>
                <Text type="secondary" style={{ fontSize: 12 }}>分钟</Text>
              </Flex>
            </MacFormRow>
            <MacFormRow label="悬浮窗显示" last>
              <Form.Item name="showInFloating" valuePropName="checked" style={{ marginBottom: 0 }}>
                <Switch size="small" />
              </Form.Item>
            </MacFormRow>
          </div>

          <div style={{ ...groupStyle, overflow: "hidden" }}>
            <MacFormRow label="API Base URL">
              <Form.Item name="endpoint" style={{ marginBottom: 0 }}>
                <Input size="small" style={{ width: 280 }} placeholder={modeEndpointPlaceholder} />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="额度查询 URL">
              <Form.Item name="quotaEndpoint" style={{ marginBottom: 0 }}>
                <Input size="small" style={{ width: 280 }} placeholder="留空使用默认额度端点" />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="Project / Team ID" last>
              <Flex gap={8} style={{ width: 280 }}>
                <Form.Item name="projectId" style={{ marginBottom: 0, flex: 1 }}>
                  <Input size="small" placeholder="Project ID (可选)" />
                </Form.Item>
                <Form.Item name="teamId" style={{ marginBottom: 0, flex: 1 }}>
                  <Input size="small" placeholder="Team ID (可选)" />
                </Form.Item>
              </Flex>
            </MacFormRow>
          </div>
        </Flex>
      </Form>
    </Modal>
  );
}

function AddModelModal({ open, sub, onClose, onDone }: { open: boolean; sub: Subscription; onClose: () => void; onDone: (msg: string) => void }) {
  const [remote, setRemote] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState("");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const { message } = AntApp.useApp();

  useEffect(() => {
    if (!open) {
      fetchSeqRef.current += 1;
      return;
    }
    setSelected([]);
    setQuery("");
    setErr("");
    setRemote([]);
    // 打开对话框时自动拉取一次远端模型，免去手动点击。
    void fetchRemote(true);
    return () => {
      fetchSeqRef.current += 1;
    };
  }, [open, sub.id]);

  useEffect(() => {
    // 远端目录刷新后，旧目录中已不存在的模型不再保留选中状态。
    const remoteSet = new Set(remote);
    setSelected((prev) => prev.filter((id) => remoteSet.has(id)));
  }, [remote]);

  const fetchSeqRef = useRef(0);
  const [submitting, setSubmitting] = useState(false);

  const fetchRemote = async (silent = false) => {
    const reqId = ++fetchSeqRef.current;
    const targetSubId = sub.id;
    setLoading(true);
    setErr("");
    try {
      const r = await api.fetchRemoteModels(targetSubId);
      const list = await api.remoteCatalog(targetSubId);
      if (reqId !== fetchSeqRef.current) return;
      setRemote(list);
      const clean = (r.toast || "").replace(/^[✓⟳★↺⚠]\s*/u, "").trim();
      if (r.ok) {
        if (!silent) message.success(clean || `已拉取 ${list.length} 个远端模型`);
      } else {
        const reason = r.error ?? "拉取失败";
        setErr(reason);
        message.error(`拉取 /models 失败: ${reason}`);
      }
    } catch (e) {
      if (reqId !== fetchSeqRef.current) return;
      const reason = e instanceof Error ? e.message : String(e);
      setErr(reason);
      message.error(`拉取 /models 失败: ${reason}`);
    } finally {
      if (reqId === fetchSeqRef.current) {
        setLoading(false);
      }
    }
  };

  const existing = new Set(sub.models.map((m) => m.id));
  const trimmedQuery = query.trim();
  const keyword = trimmedQuery.toLowerCase();
  const filteredRemote = keyword
    ? remote.filter((id) => id.toLowerCase().includes(keyword))
    : remote;
  const filteredAvailable = filteredRemote.filter((id) => !existing.has(id));
  const selectedSet = new Set(selected);
  const remoteSet = new Set(remote);
  // 提交前再次按最新远端目录过滤，避免目录切换与点击添加之间出现竞态。
  const validSelected = selected.filter((id) => remoteSet.has(id) && !existing.has(id));
  const allFilteredSelected =
    filteredAvailable.length > 0 &&
    filteredAvailable.every((id) => selectedSet.has(id));
  const someFilteredSelected =
    filteredAvailable.some((id) => selectedSet.has(id)) && !allFilteredSelected;

  const add = async () => {
    if (submitting) return;
    if (validSelected.length === 0) return onClose();
    setSubmitting(true);
    try {
      onDone((await api.addModels(sub.id, validSelected)) || "已添加模型");
    } catch (e) {
      message.error(`添加模型失败: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSubmitting(false);
    }
  };

  const addCustom = async () => {
    if (submitting || !trimmedQuery) return;
    setSubmitting(true);
    try {
      onDone((await api.addModels(sub.id, [trimmedQuery])) || "已添加模型");
    } catch (e) {
      message.error(`添加模型失败: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSubmitting(false);
    }
  };

  const toggleAll = () => {
    if (allFilteredSelected) {
      const filteredSet = new Set(filteredAvailable);
      setSelected((prev) => prev.filter((id) => !filteredSet.has(id)));
    } else {
      setSelected((prev) => Array.from(new Set([...prev, ...filteredAvailable])));
    }
  };

  const toggleOne = (id: string, checked: boolean) => {
    setSelected((prev) =>
      checked ? (prev.includes(id) ? prev : [...prev, id]) : prev.filter((x) => x !== id)
    );
  };

  const canAddCustom =
    Boolean(trimmedQuery) &&
    !existing.has(trimmedQuery) &&
    !remote.includes(trimmedQuery);

  return (
    <Modal
      open={open}
      title={`向「${sub.name}」添加模型`}
      onCancel={onClose}
      onOk={add}
      confirmLoading={submitting}
      okText={validSelected.length > 0 ? `添加 (${validSelected.length})` : "添加"}
      okButtonProps={{ disabled: validSelected.length === 0 }}
      cancelText="取消"
      width={600}
    >
      <Flex justify="space-between" align="center" style={{ marginBottom: 10 }}>
        <Button icon={<ReloadOutlined />} loading={loading} onClick={() => void fetchRemote(false)}>
          拉取远端模型 (/models)
        </Button>
        <Text type="secondary" style={{ fontSize: 12 }}>
          {remote.length > 0
            ? `共 ${remote.length} 个远端模型${validSelected.length > 0 ? ` · 已选 ${validSelected.length}` : ""}`
            : loading
              ? "正在拉取 /models…"
              : "点击左侧按钮拉取远端模型"}
        </Text>
      </Flex>
      <Input
        allowClear
        prefix={<SearchOutlined />}
        placeholder="输入关键词实时过滤模型 ID..."
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        style={{ marginBottom: 12 }}
      />
      {err && <Alert type="warning" showIcon message={err} style={{ marginBottom: 12 }} />}
      {filteredRemote.length > 0 && (
        <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
          <Checkbox
            checked={allFilteredSelected}
            indeterminate={someFilteredSelected}
            disabled={filteredAvailable.length === 0}
            onChange={toggleAll}
          >
            全选当前可添加项（{filteredAvailable.length}）
          </Checkbox>
          <Text type="secondary" style={{ fontSize: 12 }}>已添加的模型会显示为「已存在」</Text>
        </Flex>
      )}
      <div style={{ maxHeight: 360, overflow: "auto" }}>
        {remote.length === 0 ? (
          <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="暂无远端模型列表，请点击上方按钮拉取" />
        ) : filteredRemote.length === 0 ? (
          <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={`未找到匹配「${trimmedQuery}」的模型`} />
        ) : (
          <Flex vertical gap={6}>
            {filteredRemote.map((id) => (
              <Checkbox
                key={id}
                checked={selectedSet.has(id)}
                disabled={existing.has(id)}
                onChange={(e) => toggleOne(id, e.target.checked)}
              >
                <Text code>{id}</Text>
                {existing.has(id) && <Tag style={{ marginLeft: 8 }}>已存在</Tag>}
              </Checkbox>
            ))}
          </Flex>
        )}
      </div>
      {canAddCustom && (
        <Flex justify="space-between" align="center" style={{ marginTop: 10 }}>
          <Text type="secondary" style={{ fontSize: 12 }}>
            列表外模型？可直接添加自定义 ID
          </Text>
          <Button size="small" icon={<PlusOutlined />} onClick={addCustom}>
            添加自定义模型「{trimmedQuery}」
          </Button>
        </Flex>
      )}
    </Modal>
  );
}

function ParamModal({ sub, model, onClose, onDone, onPartialError }: { sub: Subscription; model: ModelSpec; onClose: () => void; onDone: (msg: string) => void; onPartialError: () => void }) {
  const { message } = AntApp.useApp();
  const [ctx, setCtx] = useState<number | null>(model.contextLimitK);
  const [out, setOut] = useState<number | null>(model.maxOutputTokensK);
  const [modalities, setModalities] = useState<string[]>(model.inputModalities);
  const [reasoning, setReasoning] = useState<string[]>(model.reasoningLevels);
  const [name, setName] = useState(model.displayName || model.id);
  const [saving, setSaving] = useState(false);
  const nameInputRef = useRef<InputRef>(null);
  const baselineRef = useRef({
    displayName: model.displayName || model.id,
    modalities: new Set(model.inputModalities),
    reasoning: new Set(model.reasoningLevels),
  });

  // 打开时聚焦显示名称输入框并全选内容，方便直接改名。
  useEffect(() => {
    const t = window.setTimeout(() => {
      nameInputRef.current?.focus();
      nameInputRef.current?.select();
    }, 50);
    return () => window.clearTimeout(t);
  }, []);

  const save = async () => {
    if (saving) return;
    if (modalities.length === 0) {
      message.warning("至少保留一个输入模态");
      return;
    }
    const finalCtx = ctx && ctx >= 1 ? Math.round(ctx) : model.contextLimitK || 200;
    const finalOut = out && out >= 1 ? Math.round(out) : model.maxOutputTokensK || 16;
    setSaving(true);
    try {
      const trimmedName = name.trim();
      const base = baselineRef.current;
      let msg = await api.updateModelLimits(sub.id, model.id, finalCtx, finalOut);
      // 显示名称变化时同步保存（留空恢复为模型 ID）。
      if (trimmedName !== base.displayName) {
        msg = (await api.updateModelDisplayName(sub.id, model.id, trimmedName)) || msg;
        base.displayName = trimmedName;
      }
      // Apply modality additions BEFORE removals so backend's "keep at least 1 modality" guard never blocks replacements.
      const allMods = ["text", "image", "audio", "pdf", "video"];
      for (const md of allMods) {
        if (!base.modalities.has(md) && modalities.includes(md)) {
          msg = (await api.toggleModelModality(sub.id, model.id, md)) || msg;
          base.modalities.add(md);
        }
      }
      for (const md of allMods) {
        if (base.modalities.has(md) && !modalities.includes(md)) {
          msg = (await api.toggleModelModality(sub.id, model.id, md)) || msg;
          base.modalities.delete(md);
        }
      }
      for (const lv of ["none", "minimal", "low", "medium", "high", "xhigh", "max"]) {
        if (base.reasoning.has(lv) !== reasoning.includes(lv)) {
          msg = (await api.toggleModelReasoning(sub.id, model.id, lv)) || msg;
          if (reasoning.includes(lv)) base.reasoning.add(lv);
          else base.reasoning.delete(lv);
        }
      }
      onDone(msg || "已保存参数");
      onClose();
    } catch (e) {
      message.error(`保存参数失败: ${e instanceof Error ? e.message : String(e)}`);
      onPartialError();
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal open title={`编辑模型 · ${model.id}`} onCancel={onClose} onOk={save} confirmLoading={saving} okText="保存" width={520}>
      <Form layout="vertical" style={{ marginTop: 12 }} onKeyDown={(e) => { if (e.key === "Enter" && !saving && !e.nativeEvent.isComposing) { e.preventDefault(); void save(); } }}>
        <Form.Item label="显示名称" extra="仅用于界面展示，留空则默认使用模型 ID">
          <Input
            ref={nameInputRef}
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={model.id}
            allowClear
          />
        </Form.Item>
        <Row gutter={12}>
          <Col span={12}>
            <Form.Item label="上下文 (K)">
              <InputNumber min={1} max={100000} precision={0} value={ctx} onChange={(v) => setCtx(typeof v === "number" ? v : null)} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item label="输出 (K)">
              <InputNumber min={1} max={100000} precision={0} value={out} onChange={(v) => setOut(typeof v === "number" ? v : null)} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
        </Row>
        <Form.Item label="输入模态">
          <Checkbox.Group
            value={modalities}
            onChange={(v) => {
              const next = v as string[];
              if (next.length > 0) setModalities(next);
            }}
            options={["text", "image", "audio", "pdf", "video"]}
          />
        </Form.Item>
        <Form.Item label="思考强度">
          <Checkbox.Group
            value={reasoning}
            onChange={(v) => setReasoning(v as string[])}
            options={REASONING_LEVEL_OPTIONS.map((option) => ({
              label: option.label,
              value: option.id,
            }))}
          />
        </Form.Item>
      </Form>
    </Modal>
  );
}



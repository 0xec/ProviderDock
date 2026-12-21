import { useEffect, useRef, useState } from "react";
import {
  Button,
  Empty,
  Flex,
  Popconfirm,
  Space,
  Tooltip,
  Typography,
} from "antd";
import { PlusOutlined, ReloadOutlined, DeleteOutlined, EditOutlined, ThunderboltOutlined } from "@ant-design/icons";
import { useSelection, useSnapshot, useSubscriptionSignals, useToast } from "../store";
import { successPill } from "../theme";
import { BrandAvatar, CollapsibleSidebar } from "../components/ui";
import { api, type ModelSpec, type Subscription } from "../api";
import { MacSection, useMacSurface } from "../components/pool/surface";
import { QuotaSection, SubSummary } from "../components/pool/QuotaSection";
import { SubEditor } from "../components/pool/SubEditor";
import { AddModelModal } from "../components/pool/AddModelModal";
import { ParamModal } from "../components/pool/ParamModal";
import { SignalIcon } from "../components/pool/SignalIcon";

const { Text } = Typography;

export default function PoolPage({ sidebarOpen }: { sidebarOpen: boolean }) {
  const { subscriptions, agents, run, reload } = useSnapshot();
  const { selectedSubId, setSelectedSubId } = useSelection();
  const signals = useSubscriptionSignals();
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
                        <Flex align="center" gap={6} style={{ minWidth: 0 }}>
                          <Text
                            strong
                            ellipsis
                            style={{
                              fontSize: 13,
                              lineHeight: "18px",
                              color: selected ? "#FFFFFF" : undefined,
                              minWidth: 0,
                            }}
                          >
                            {s.name}
                          </Text>
                          <SignalIcon signal={signals[s.id]} selected={selected} dark={dark} />
                        </Flex>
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
                    <SignalIcon signal={signals[sub.id]} dark={dark} />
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

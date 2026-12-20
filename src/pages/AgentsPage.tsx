import { useEffect, useMemo, useRef, useState } from "react";
import {
  Alert,
  App as AntApp,
  Button,
  Checkbox,
  Divider,
  Dropdown,
  Empty,
  Flex,
  Input,
  List,
  Modal,
  Segmented,
  Space,
  Switch,
  Tag,
  Tooltip,
  Typography,
  theme as antdTheme,
} from "antd";
import {
  StarFilled,
  StarOutlined,
  CloseOutlined,
  HolderOutlined,
  DeleteOutlined,
  PlusOutlined,
  UndoOutlined,
  SearchOutlined,
  DownOutlined,
  UpOutlined,
} from "@ant-design/icons";
import { useSelection, useSnapshot } from "../store";
import { BrandAvatar, Collapsible, CollapsibleSidebar, Pill, SurfaceCard } from "../components/ui";
import { SIDEBAR_DARK_BG, isDarkMode } from "../theme";
import { api, type AgentInfo, type Binding, type CurrentConfigView, type Subscription } from "../api";
import { ThinkingLevelMapper } from "../components/ThinkingLevelMapper";

const { Text, Title } = Typography;

const ENABLED_MODELS_COLLAPSE_LIMIT = 4;

function renderHighlightedText(
  text: string,
  query: string,
  highlightStyle: React.CSSProperties
) {
  const q = query.trim();
  if (!q) return text;
  const lowerText = text.toLowerCase();
  const lowerQuery = q.toLowerCase();
  const firstIdx = lowerText.indexOf(lowerQuery);
  if (firstIdx === -1) return text;

  const parts: React.ReactNode[] = [];
  let cursor = 0;
  let matchIdx = firstIdx;
  while (matchIdx !== -1) {
    if (matchIdx > cursor) {
      parts.push(text.slice(cursor, matchIdx));
    }
    parts.push(
      <mark key={matchIdx} style={highlightStyle}>
        {text.slice(matchIdx, matchIdx + q.length)}
      </mark>
    );
    cursor = matchIdx + q.length;
    matchIdx = lowerText.indexOf(lowerQuery, cursor);
  }
  if (cursor < text.length) {
    parts.push(text.slice(cursor));
  }
  return <>{parts}</>;
}

type EnvRow = { id: number; key: string; value: string };
let nextEnvRowId = 1;
const makeEnvRow = (key = "", value = ""): EnvRow => ({ id: nextEnvRowId++, key, value });

/** 思考档位自动映射编辑区。 */
function AgentThinkingSection({ agent }: { agent: AgentInfo }) {
  const { run } = useSnapshot();

  return (
    <ThinkingLevelMapper
      direction={agent.thinkingFallbackDirection ?? "up"}
      routeMode={agent.routeMode === "proxy" ? "proxy" : "direct"}
      onDirectionChange={(direction) =>
        run(() => api.setThinkingFallbackDirection(agent.id, direction))
      }
    />
  );
}

function AgentEnvSection({ agent }: { agent: AgentInfo }) {
  const { run } = useSnapshot();
  const [rows, setRows] = useState<EnvRow[]>(() => [makeEnvRow()]);
  const [error, setError] = useState("");
  const skipAutoSave = useRef(true);
  const lastSavedKeyRef = useRef("");
  const lastAgentIdRef = useRef("");
  const savedEnvKey = JSON.stringify(
    Object.entries(agent.env ?? {}).sort(([a], [b]) => a.localeCompare(b))
  );

  useEffect(() => {
    const agentChanged = lastAgentIdRef.current !== agent.id;
    lastAgentIdRef.current = agent.id;
    // Ignore reload echoes caused by our own auto-save so in-progress typing / new rows are preserved.
    if (!agentChanged && savedEnvKey === lastSavedKeyRef.current) {
      return;
    }
    lastSavedKeyRef.current = savedEnvKey;
    skipAutoSave.current = true;
    const entries = Object.entries(agent.env ?? {});
    setRows(entries.length ? entries.map(([key, value]) => makeEnvRow(key, value)) : [makeEnvRow()]);
    setError("");
  }, [agent.id, savedEnvKey]);

  const pendingEnvRef = useRef<{
    agentId: string;
    rows: EnvRow[];
    savedEnvKey: string;
  } | null>(null);

  const flushEnv = (
    targetAgentId: string,
    targetRows: EnvRow[],
    targetSavedKey: string,
    reportError: boolean
  ) => {
    // Invalid rows (empty/illegal/duplicate key) are skipped individually so a
    // single bad row never blocks or silently discards the valid rows' edits.
    const env: Record<string, string> = {};
    let skippedError = "";
    targetRows.forEach((row, index) => {
      const key = row.key.trim();
      if (!key && !row.value) return;
      if (!key) {
        if (!skippedError) skippedError = `第 ${index + 1} 行未保存：ENV 名称不能为空`;
        return;
      }
      if (key === "__proto__" || key === "constructor" || key === "prototype") {
        if (!skippedError) skippedError = `第 ${index + 1} 行未保存：非法 ENV 名称：${key}`;
        return;
      }
      if (Object.prototype.hasOwnProperty.call(env, key)) {
        if (!skippedError) skippedError = `第 ${index + 1} 行未保存：ENV 名称重复：${key}`;
        return;
      }
      env[key] = row.value;
    });
    if (reportError) setError(skippedError);
    const nextEnvKey = JSON.stringify(
      Object.entries(env).sort(([a], [b]) => a.localeCompare(b))
    );
    if (nextEnvKey === lastSavedKeyRef.current || nextEnvKey === targetSavedKey) return;
    run(async () => {
      const msg = await api.saveAgentEnv(targetAgentId, env);
      if (lastAgentIdRef.current === targetAgentId) {
        lastSavedKeyRef.current = nextEnvKey;
      }
      return msg;
    });
  };

  const flushEnvRef = useRef(flushEnv);
  flushEnvRef.current = flushEnv;

  useEffect(() => {
    if (skipAutoSave.current) {
      skipAutoSave.current = false;
      pendingEnvRef.current = null;
      return;
    }
    pendingEnvRef.current = { agentId: agent.id, rows, savedEnvKey };
    const timer = window.setTimeout(() => {
      pendingEnvRef.current = null;
      flushEnvRef.current(agent.id, rows, savedEnvKey, true);
    }, 500);
    return () => window.clearTimeout(timer);
  }, [rows, agent.id, savedEnvKey]);

  useEffect(() => {
    const currentId = agent.id;
    return () => {
      const pending = pendingEnvRef.current;
      if (pending && pending.agentId === currentId) {
        pendingEnvRef.current = null;
        flushEnvRef.current(pending.agentId, pending.rows, pending.savedEnvKey, false);
      }
    };
  }, [agent.id]);

  const updateRow = (index: number, patch: Partial<EnvRow>) => {
    setRows((prev) => prev.map((row, i) => (i === index ? { ...row, ...patch } : row)));
    setError("");
  };

  return (
    <SurfaceCard
      title="ENV"
      extra={<Text type="secondary" style={{ fontSize: 12 }}>修改后自动保存</Text>}
    >
      <Flex vertical gap={10}>
        {error && <Alert type="error" showIcon message={error} />}
        {rows.map((row, index) => (
          <Flex key={row.id} align="center" gap={8}>
            <Input
              value={row.key}
              onChange={(e) => updateRow(index, { key: e.target.value })}
              placeholder="KEY"
              spellCheck={false}
              style={{ flex: 1, minWidth: 0 }}
            />
            <Input
              value={row.value}
              onChange={(e) => updateRow(index, { value: e.target.value })}
              placeholder="VALUE"
              spellCheck={false}
              style={{ flex: 2, minWidth: 0 }}
            />
            <Button
              type="text"
              danger
              icon={<DeleteOutlined />}
              aria-label="删除 ENV 配置项"
              onClick={() => {
                setRows((prev) => prev.filter((_, i) => i !== index));
                setError("");
              }}
            />
          </Flex>
        ))}
        <Flex align="center" gap={12} wrap>
          <Button icon={<PlusOutlined />} onClick={() => setRows((prev) => [...prev, makeEnvRow()])}>
            添加配置项
          </Button>
          <Text type="secondary" style={{ fontSize: 12 }}>
            修改后自动保存到 {agent.configPath} 的 env；{agent.enabled ? "立即写入配置" : "启用 Agent 后写入配置"}
          </Text>
        </Flex>
      </Flex>
    </SurfaceCard>
  );
}

export default function AgentsPage({
  sidebarOpen,
  onOpenPool,
}: {
  sidebarOpen: boolean;
  onOpenPool: () => void;
}) {
  const { settings, agents, subscriptions, run } = useSnapshot();
  const { selectedAgentId } = useSelection();
  const { modal } = AntApp.useApp();
  const { token } = antdTheme.useToken();
  const dark = isDarkMode(settings);
  const [previewTab, setPreviewTab] = useState<"current" | "generated">("generated");
  const [currentConfig, setCurrentConfig] = useState<CurrentConfigView | null>(null);
  const [generatedPreview, setGeneratedPreview] = useState("");
  const [previewLoading, setPreviewLoading] = useState(false);
  const [showPreview, setShowPreview] = useState(false);
  const [resetHovered, setResetHovered] = useState(false);
  const [modelsExpanded, setModelsExpanded] = useState(false);
  const [modelSearch, setModelSearch] = useState("");
  // Enabled-model ordering is the gateway's routing priority, so the list is
  // reorderable by drag; indices are tracked here to avoid a DnD dependency.
  const dragFrom = useRef(-1);
  const dragOver = useRef(-1);
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  const dragCleanup = useRef<(() => void) | null>(null);
  const [draggingIdx, setDraggingIdx] = useState(-1);
  const [dragOverIdx, setDragOverIdx] = useState(-1);

  useEffect(() => () => dragCleanup.current?.(), []);
  useEffect(() => {
    setModelsExpanded(false);
    setModelSearch("");
  }, [selectedAgentId]);

  const sorted = useMemo(
    () =>
      [...agents].sort(
        (a, b) =>
          Number(b.installed) - Number(a.installed) ||
          Number(b.enabled) - Number(a.enabled) ||
          a.name.toLowerCase().localeCompare(b.name.toLowerCase())
      ),
    [agents]
  );
  // Sidebar list split: 已启用 (installed & enabled) / 未启用 (everything
  // else), both kept in the sidebar's sort order so items move cleanly
  // across the divider when an agent is toggled.
  const enabledAgents = useMemo(
    () => sorted.filter((a) => a.installed && a.enabled),
    [sorted]
  );
  const disabledAgents = useMemo(
    () => sorted.filter((a) => !(a.installed && a.enabled)),
    [sorted]
  );
  // No fallback: with nothing selected the content pane shows the empty state.
  const agent = agents.find((a) => a.id === selectedAgentId) ?? null;
  const enabled = agent?.enabled ?? false;
  const hasThinkingMapping = (agent?.thinkingTiers?.length ?? 0) > 0;
  const showFeaturesCard = !!agent && (agent.supportsAuxiliaryModelLock || hasThinkingMapping);
  const trimmedModelSearch = modelSearch.trim();
  const isSearchingModels = trimmedModelSearch.length > 0;
  const highlightStyle: React.CSSProperties = {
    backgroundColor: dark ? "rgba(250, 173, 20, 0.32)" : "#ffe58f",
    color: "inherit",
    padding: "0 2px",
    borderRadius: 3,
  };
  const visibleBindings = useMemo(() => {
    const bindings = agent?.bindings ?? [];
    if (isSearchingModels) {
      const q = trimmedModelSearch.toLowerCase();
      return bindings.filter((b) => {
        const displayName = (b.modelDisplayName || b.modelId).toLowerCase();
        return (
          displayName.includes(q) ||
          b.modelId.toLowerCase().includes(q) ||
          b.subName.toLowerCase().includes(q)
        );
      });
    }
    return bindings;
  }, [agent?.bindings, isSearchingModels, trimmedModelSearch]);
  const canCollapseModels = (agent?.bindings.length ?? 0) > ENABLED_MODELS_COLLAPSE_LIMIT;
  const hiddenModelCount = Math.max(0, (agent?.bindings.length ?? 0) - ENABLED_MODELS_COLLAPSE_LIMIT);
  // The first rows always render; the overflow stays mounted inside
  // <Collapsible> so both expanding and collapsing animate.
  const collapseActive = canCollapseModels && !isSearchingModels;
  const tailOpen = collapseActive && modelsExpanded;
  const headBindings = collapseActive
    ? visibleBindings.slice(0, ENABLED_MODELS_COLLAPSE_LIMIT)
    : visibleBindings;
  const tailBindings = collapseActive
    ? visibleBindings.slice(ENABLED_MODELS_COLLAPSE_LIMIT)
    : [];
  // Drag targeting only considers rows that are actually on screen.
  const dragCount = tailOpen ? visibleBindings.length : headBindings.length;

  const boundFor = (subId: string) =>
    agent?.bindings.filter((b) => b.subId === subId).map((b) => b.modelId) ?? [];

  const previewSeqRef = useRef(0);
  const openPreview = async () => {
    if (!agent) return;
    const seq = ++previewSeqRef.current;
    const targetId = agent.id;
    const targetPath = agent.configPath;
    setPreviewTab("generated");
    setPreviewLoading(true);
    setShowPreview(true);
    try {
      const [curRes, genRes] = await Promise.allSettled([
        api.readAgentConfigFile(targetId),
        api.previewAgentConfig(targetId),
      ]);
      if (seq !== previewSeqRef.current) return;
      if (curRes.status === "fulfilled") {
        setCurrentConfig(curRes.value);
      } else {
        setCurrentConfig({
          path: targetPath,
          exists: false,
          content: String(curRes.reason?.message ?? curRes.reason),
        });
      }
      if (genRes.status === "fulfilled") {
        setGeneratedPreview(genRes.value);
      } else {
        setGeneratedPreview(String(genRes.reason?.message ?? genRes.reason));
      }
    } finally {
      if (seq === previewSeqRef.current) {
        setPreviewLoading(false);
      }
    }
  };

  const confirmResetToDefault = () => {
    if (!agent) return;
    const target = agent;
    modal.confirm({
      title: `重置 ${target.name} 为官方默认配置？`,
      content: `将把 ${target.name} 的本地配置文件${target.configPath ? `（${target.configPath} 等）` : ""}恢复为官方出厂默认状态，并清理历史备份${target.enabled ? "及停用当前托管" : ""}。不会删除账号登录态、对话历史与 Skills，此操作不可撤销。`,
      okText: "确认重置",
      okButtonProps: { danger: true },
      cancelText: "取消",
      onOk: () => run(() => api.resetAgentToDefault(target.id)),
    });
  };

  const previewText = previewLoading
    ? "加载中..."
    : previewTab === "current"
    ? currentConfig?.exists
      ? currentConfig.content.length > 0
        ? currentConfig.content
        : "（空文件，使用官方出厂默认配置）"
      : "（配置文件尚未创建）"
    : generatedPreview || "（暂无内容）";

  const renderBindingRow = (b: Binding, index: number) => {
    if (!agent) return null;
    const isDragging = draggingIdx === index;
    const showTopLine = draggingIdx >= 0 && dragOverIdx === index && draggingIdx > index;
    const showBottomLine = draggingIdx >= 0 && dragOverIdx === index && draggingIdx < index;
    const modelLabel = b.modelDisplayName || b.modelId;
    return (
      <div
        ref={(el) => {
          rowRefs.current[index] = index < dragCount ? el : null;
        }}
        onMouseDown={(e) => {
          if (e.button !== 0 || isSearchingModels || dragCount < 2) return;
          if ((e.target as HTMLElement).closest("button, a, input, [role='button']")) return;
          e.preventDefault();
          const startY = e.clientY;
          let active = false;
          dragCleanup.current?.();

          const findTargetIndex = (clientY: number) => {
            const count = dragCount;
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
              const from = dragFrom.current;
              const to = dragOver.current;
              setDraggingIdx(-1);
              setDragOverIdx(-1);
              dragFrom.current = -1;
              dragOver.current = -1;
              if (commit && from >= 0 && to >= 0 && from !== to) {
                run(() => api.moveModelBinding(agent.id, from, to));
              }
            }
          };
          const onUp = () => teardown(true);

          dragCleanup.current = () => teardown(false);
          window.addEventListener("mousemove", onMove);
          window.addEventListener("mouseup", onUp);
        }}
        style={{
          cursor: isSearchingModels || dragCount < 2 ? "default" : draggingIdx >= 0 ? "grabbing" : "grab",
          userSelect: "none",
          WebkitUserSelect: "none",
          opacity: isDragging ? 0.45 : 1,
          boxShadow: showTopLine
            ? `inset 0 2px 0 0 ${token.colorPrimary}`
            : showBottomLine
            ? `inset 0 -2px 0 0 ${token.colorPrimary}`
            : undefined,
          transition: "opacity 0.12s ease",
        }}
      >
        <List.Item
          style={{ padding: "4px 0" }}
          actions={[
            <Tooltip title={b.isDefault ? "默认模型" : "设为默认"} key="star">
              <Button
                type="text"
                size="small"
                icon={b.isDefault ? <StarFilled style={{ color: "#faad14" }} /> : <StarOutlined />}
                onClick={() => run(() => api.setDefaultModel(agent.id, b.subId, b.modelId))}
              />
            </Tooltip>,
            <Button
              key="rm"
              type="text"
              size="small"
              danger
              icon={<CloseOutlined />}
              onClick={() => run(() => api.toggleModelBinding(agent.id, b.subId, b.modelId))}
            />,
          ]}
        >
          <Space size={6}>
            {!isSearchingModels && (
              <HolderOutlined style={{ color: "rgba(128,128,128,0.7)", fontSize: 12 }} />
            )}
            <Tag style={{ marginInlineEnd: 0 }}>
              {isSearchingModels
                ? renderHighlightedText(b.subName, trimmedModelSearch, highlightStyle)
                : b.subName}
            </Tag>
            <Text style={{ fontSize: 12 }}>
              {isSearchingModels
                ? renderHighlightedText(modelLabel, trimmedModelSearch, highlightStyle)
                : modelLabel}
            </Text>
            {b.isDefault && <Tag color="gold" style={{ marginInlineEnd: 0 }}>默认</Tag>}
          </Space>
        </List.Item>
      </div>
    );
  };

  return (
    <Flex style={{ height: "100%", width: "100%" }}>
      <CollapsibleSidebar open={sidebarOpen} width={236}>
        <div
          style={{
            width: 236,
            height: "100%",
            overflow: "auto",
            borderRight: `1px solid ${token.colorBorderSecondary}`,
            background: dark ? SIDEBAR_DARK_BG : token.colorBgElevated,
            padding: "6px 4px",
          }}
        >
          {enabledAgents.length === 0 && disabledAgents.length === 0 ? (
            <Text type="secondary" style={{ fontSize: 12, padding: "8px 10px", display: "block" }}>
              暂无 Agent
            </Text>
          ) : (
            <>
              {enabledAgents.length > 0 && <AgentSidebarList agents={enabledAgents} />}
              {enabledAgents.length > 0 && disabledAgents.length > 0 && (
                <Flex align="center" gap={8} style={{ margin: "12px 8px" }}>
                  <div
                    style={{
                      flex: 1,
                      height: 1,
                      background: dark ? "rgba(255,255,255,0.2)" : "rgba(0,0,0,0.16)",
                    }}
                  />
                  <Text
                    type="secondary"
                    style={{ fontSize: 11, lineHeight: 1, whiteSpace: "nowrap" }}
                  >
                    未启用
                  </Text>
                  <div
                    style={{
                      flex: 1,
                      height: 1,
                      background: dark ? "rgba(255,255,255,0.2)" : "rgba(0,0,0,0.16)",
                    }}
                  />
                </Flex>
              )}
              {disabledAgents.length > 0 && <AgentSidebarList agents={disabledAgents} />}
            </>
          )}
        </div>
      </CollapsibleSidebar>

      <div
        style={{ flex: 1, overflow: "auto", minWidth: 0 }}
      >
        <Flex
          key={agent?.id ?? "empty"}
          vertical
          gap={16}
          className="ui-page"
          style={{ padding: 16 }}
        >
          {!agent ? (
            <Empty />
          ) : (
          <>
            <SurfaceCard>
              <Flex align="center" gap={12} wrap>
                <BrandAvatar name={agent.id} glyph={agent.glyph} color="currentColor" size={44} />
                <Flex vertical flex={1} style={{ minWidth: 200 }}>
                  <Space size={6}>
                    <Title level={5} style={{ margin: 0 }}>{agent.name}</Title>
                    {!agent.installed && <Pill tone="neutral">未安装</Pill>}
                    <Pill tone={enabled ? "success" : "neutral"}>
                      {enabled ? `已启用 ${agent.bindingCount} 个模型` : "已恢复默认配置"}
                    </Pill>
                  </Space>
                  <Tooltip title={agent.configPath}>
                    <Text type="secondary" ellipsis style={{ fontSize: 12, maxWidth: 520 }}>
                      {agent.configPath}
                    </Text>
                  </Tooltip>
                </Flex>
                <Space size={8}>
                  <Tooltip title="恢复为官方出厂默认配置">
                    <button
                      type="button"
                      aria-label="重置为默认"
                      onClick={confirmResetToDefault}
                      onMouseEnter={() => setResetHovered(true)}
                      onMouseLeave={() => setResetHovered(false)}
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 4,
                        padding: "1px 8px",
                        borderRadius: 999,
                        border: "none",
                        fontSize: 11,
                        fontWeight: 500,
                        lineHeight: "18px",
                        whiteSpace: "nowrap",
                        cursor: "pointer",
                        transition: "background 0.15s ease, color 0.15s ease",
                        background: resetHovered ? token.colorFill : token.colorFillSecondary,
                        color: resetHovered ? token.colorText : token.colorTextSecondary,
                      }}
                    >
                      <UndoOutlined style={{ fontSize: 10 }} />
                      重置为默认
                    </button>
                  </Tooltip>
                  <Text type="secondary">{enabled ? "已启用" : "未启用"}</Text>
                  <Switch checked={enabled} onChange={() => run(() => api.toggleAgentEnabled(agent.id))} />
                </Space>
              </Flex>

              <Divider style={{ margin: "12px 0" }} />

              <Flex align="center" gap={12} wrap>
                <Segmented
                  value={agent.routeMode === "proxy" ? "proxy" : "direct"}
                  onChange={(v) => run(() => api.setAgentRouteMode(agent.id, String(v)))}
                  options={[
                    { label: "直写配置", value: "direct" },
                    { label: "本地路由", value: "proxy" },
                  ]}
                />
                <Text type={agent.routeMode === "proxy" && enabled ? undefined : "secondary"} style={{ flex: 1 }} ellipsis>
                  {!enabled
                    ? agent.routeMode === "proxy"
                      ? "未启用 · 启用后将走本地网关（自动分流 + 精确统计）"
                      : "未启用 · 启用后将直连服务商真实端点"
                    : agent.routeMode === "proxy"
                    ? "本地网关 · 自动分流 + 精确统计"
                    : "直连服务商真实端点"}
                </Text>
                <Button onClick={openPreview}>预览文件</Button>
              </Flex>
            </SurfaceCard>

            <SurfaceCard
              title="已启用模型"
              extra={
                <Flex align="center" gap={12} wrap>
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    {enabled
                      ? "拖拽调整顺序，点 ★ 设为默认，点 × 移除，修改实时写入配置"
                      : "拖拽调整顺序，点 ★ 设为默认，点 × 移除，启用 Agent 后写入配置"}
                  </Text>
                  {agent.bindings.length > 0 && (
                    <Input
                      size="small"
                      allowClear
                      prefix={<SearchOutlined style={{ color: token.colorTextTertiary }} />}
                      placeholder="搜索模型..."
                      value={modelSearch}
                      onChange={(e) => setModelSearch(e.target.value)}
                      style={{ width: 180 }}
                    />
                  )}
                </Flex>
              }
              styles={visibleBindings.length > 0 ? { body: { padding: "4px 16px" } } : undefined}
            >
              {agent.bindings.length === 0 ? (
                <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="尚未启用任何模型" />
              ) : visibleBindings.length === 0 ? (
                <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="没有匹配的模型" />
              ) : (
                <>
                  <List
                    size="small"
                    dataSource={headBindings}
                    renderItem={(b, index) => renderBindingRow(b, index)}
                  />
                  {collapseActive && (
                    <Collapsible open={tailOpen}>
                      <List
                        size="small"
                        dataSource={tailBindings}
                        renderItem={(b, index) =>
                          renderBindingRow(b, ENABLED_MODELS_COLLAPSE_LIMIT + index)
                        }
                      />
                    </Collapsible>
                  )}
                  {canCollapseModels && !isSearchingModels && (
                    <Flex
                      justify="center"
                      style={{
                        borderTop: `1px solid ${token.colorSplit}`,
                        padding: "6px 0 4px",
                      }}
                    >
                      <Button
                        type="text"
                        size="small"
                        icon={modelsExpanded ? <UpOutlined /> : <DownOutlined />}
                        onClick={() => setModelsExpanded((v) => !v)}
                        style={{ color: token.colorTextSecondary, fontSize: 12 }}
                      >
                        {modelsExpanded ? "收起" : `展开全部（还有 ${hiddenModelCount} 个）`}
                      </Button>
                    </Flex>
                  )}
                </>
              )}
            </SurfaceCard>

            {agent.id === "claude" && <AgentEnvSection agent={agent} />}

            <SurfaceCard
              title="从订阅池多选模型"
              extra={<Button type="link" onClick={onOpenPool}>管理订阅池</Button>}
              styles={subscriptions.length > 0 ? { body: { padding: "4px 16px" } } : undefined}
            >
              {subscriptions.length === 0 ? (
                <Flex align="center" justify="space-between">
                  <Text type="secondary">订阅池暂无可用订阅，请先前往「订阅池」添加账号与模型</Text>
                  <Button type="primary" onClick={onOpenPool}>前往订阅池</Button>
                </Flex>
              ) : (
                <List
                  size="small"
                  dataSource={subscriptions}
                  renderItem={(s) => (
                    <SubRow
                      key={s.id}
                      sub={s}
                      bound={boundFor(s.id)}
                      onToggle={(mid) => run(() => api.toggleModelBinding(agent.id, s.id, mid))}
                      onToggleAll={() => run(() => api.toggleAllModelsForSub(agent.id, s.id))}
                    />
                  )}
                />
              )}
            </SurfaceCard>

            {showFeaturesCard && (
              <SurfaceCard title="特性">
                {agent.supportsAuxiliaryModelLock && (
                <Flex justify="space-between" align="center" gap={16} style={{ padding: "12px 0" }}>
                  <Flex vertical style={{ minWidth: 0, flex: 1 }}>
                    <Text strong style={{ display: "block" }}>
                      锁定辅助模型为当前活跃模型（BETA）
                    </Text>
                    <Text
                      type="secondary"
                      style={{ display: "block", marginTop: 4, fontSize: 12, lineHeight: 1.6 }}
                    >
                      该功能仍在测试中。开启后，如“标题生成”、”模型健康度探测“这一类小请求将锁定到你在Agent中选择的当前模型（Agent默认不一定会使用你选择的模型去处理小请求，所以有时候在「用量」页面可看到即使选择模型A，但可能出现模型B或其他模型的请求量）。
                    </Text>
                  </Flex>
                  <div style={{ flexShrink: 0 }}>
                    <Switch
                      checked={agent.lockAuxiliaryModel}
                      onChange={(checked) =>
                        run(() => api.setLockAuxiliaryModel(agent.id, checked))
                      }
                    />
                  </div>
                </Flex>
                )}
                {agent.supportsAuxiliaryModelLock && hasThinkingMapping && (
                  <Divider style={{ margin: "12px 0" }} />
                )}
                {hasThinkingMapping && <AgentThinkingSection agent={agent} />}
              </SurfaceCard>
            )}
          </>
        )}
        </Flex>
      </div>

      <Modal
        open={showPreview}
        title="配置预览"
        onCancel={() => setShowPreview(false)}
        footer={null}
        width={760}
      >
        <Flex vertical gap={12}>
          <Flex align="center" justify="space-between" gap={12} wrap>
            <Segmented
              value={previewTab}
              onChange={(v) => setPreviewTab(v as "current" | "generated")}
              options={[
                { label: enabled ? "当前写入配置" : "将写入的最终配置", value: "generated" },
                { label: "当前磁盘文件", value: "current" },
              ]}
            />
            <Tooltip title={currentConfig?.path || agent?.configPath}>
              <Text type="secondary" ellipsis style={{ fontSize: 12, maxWidth: 420 }}>
                {currentConfig?.path || agent?.configPath || "—"}
              </Text>
            </Tooltip>
          </Flex>
          {!previewLoading && previewTab === "current" && currentConfig && !currentConfig.exists && (
            <Alert
              type="info"
              showIcon
              message="配置文件尚未创建（当前将使用官方出厂默认配置）"
            />
          )}
          {!previewLoading && previewTab === "generated" && !enabled && (
            <Alert
              type="info"
              showIcon
              message="预览启用后按当前模式与已选模型将写入的内容，尚未写入磁盘"
            />
          )}
          <pre
            style={{
              margin: 0,
              maxHeight: 460,
              overflow: "auto",
              whiteSpace: "pre-wrap",
              wordBreak: "break-all",
              fontFamily: "Menlo, monospace",
              fontSize: 12,
              lineHeight: 1.55,
              padding: 12,
              borderRadius: 8,
              background: token.colorFillTertiary,
            }}
          >
            {previewText}
          </pre>
        </Flex>
      </Modal>
    </Flex>
  );
}

function AgentSidebarList({ agents }: { agents: AgentInfo[] }) {
  const { selectedAgentId, setSelectedAgentId } = useSelection();
  const { token } = antdTheme.useToken();
  if (agents.length === 0) {
    return (
      <Text type="secondary" style={{ fontSize: 12 }}>
        暂无 Agent
      </Text>
    );
  }
  return (
    <List
      size="small"
      dataSource={agents}
      split={false}
      renderItem={(a) => {
        const selected = a.id === selectedAgentId;
        return (
          <List.Item
            onClick={() => setSelectedAgentId(a.id)}
            style={{
              cursor: "pointer",
              padding: "6px 8px",
              margin: "3px 3px",
              borderRadius: 8,
              background: selected ? token.colorPrimary : undefined,
            }}
          >
            <Flex
              align="center"
              gap={10}
              style={{ width: "100%", minWidth: 0, opacity: a.installed && a.enabled ? 1 : 0.55 }}
            >
              <BrandAvatar
                name={a.id}
                glyph={a.glyph}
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
                  {a.name}
                </Text>
                <Text
                  ellipsis
                  style={{
                    fontSize: 11,
                    lineHeight: "15px",
                    color: selected ? "rgba(255,255,255,0.85)" : token.colorTextSecondary,
                  }}
                >
                  {!a.installed
                    ? "未安装"
                    : a.enabled
                    ? `已启用 ${a.bindingCount} 个模型`
                    : "未启用 · 默认配置"}
                </Text>
              </Flex>
            </Flex>
          </List.Item>
        );
      }}
    />
  );
}

function SubRow({
  sub,
  bound,
  onToggle,
  onToggleAll,
}: {
  sub: Subscription;
  bound: string[];
  onToggle: (modelId: string) => void;
  onToggleAll: () => void;
}) {
  const { token } = antdTheme.useToken();
  const total = sub.models.length;

  const boundModelsText =
    bound.length > 0
      ? sub.models
          .filter((m) => bound.includes(m.id))
          .map((m) => m.displayName || m.id)
          .join(" · ")
      : "";

  const items = sub.models.map((m) => ({
    key: m.id,
    label: (
      <Checkbox checked={bound.includes(m.id)} onChange={() => onToggle(m.id)}>
        <Text>{m.displayName || m.id}</Text>
      </Checkbox>
    ),
  }));

  return (
    <List.Item style={{ padding: "8px 0" }}>
      <Flex align="center" gap={12} wrap style={{ width: "100%" }}>
        <BrandAvatar name={sub.providerId} glyph={sub.glyph} color="currentColor" size={28} />
        <Flex vertical style={{ minWidth: 160, flex: 1, overflow: "hidden" }}>
          <Space size={6}>
            <Text strong>{sub.name}</Text>
            <Pill tone={bound.length > 0 ? "accent" : "neutral"}>
              {bound.length > 0 ? `${bound.length}/${total}` : `${total}`} 个模型
            </Pill>
          </Space>
          <Tooltip title={bound.length > 0 ? boundModelsText : undefined}>
            <Text type="secondary" style={{ fontSize: 12, display: "block", maxWidth: "100%" }} ellipsis>
              {bound.length > 0
                ? boundModelsText
                : sub.isNoQuota
                ? "自定义接口 · 尚未选择模型"
                : `${sub.protocol} · 尚未选择模型`}
            </Text>
          </Tooltip>
        </Flex>

        <Flex align="center" gap={12} style={{ flex: 1, justifyContent: "flex-end" }}>
          <Dropdown
            trigger={["click"]}
            disabled={total === 0}
            dropdownRender={() => (
              <SurfaceCard
                size="small"
                style={{
                  minWidth: 240,
                  maxHeight: 320,
                  overflow: "auto",
                  background: token.colorBgElevated,
                  boxShadow: token.boxShadowSecondary,
                }}
              >
                <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
                  <Button type="link" size="small" onClick={onToggleAll}>
                    {bound.length < total ? "全选" : "取消全选"}
                  </Button>
                  <Text type="secondary" style={{ fontSize: 12 }}>{sub.name}</Text>
                </Flex>
                {items.length > 0 ? (
                  <Flex vertical gap={6}>
                    {items.map((it) => (
                      <div key={it.key}>{it.label}</div>
                    ))}
                  </Flex>
                ) : (
                  <Text type="secondary">无可用模型</Text>
                )}
              </SurfaceCard>
            )}
          >
            <Button
              size="small"
              disabled={total === 0}
              type={bound.length > 0 ? "primary" : "default"}
              ghost={bound.length > 0}
            >
              {total === 0 ? "无可用模型" : bound.length > 0 ? `已选 ${bound.length} 个模型` : "选择模型"}
            </Button>
          </Dropdown>
        </Flex>
      </Flex>
    </List.Item>
  );
}




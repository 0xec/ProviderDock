import { useEffect, useMemo, useRef, useState } from "react";
import {
  Alert,
  App as AntApp,
  Button,
  Divider,
  Empty,
  Flex,
  Modal,
  Segmented,
  Space,
  Switch,
  Tooltip,
  Typography,
  theme as antdTheme,
} from "antd";
import { EyeOutlined, UndoOutlined } from "@ant-design/icons";
import { useSelection, useSnapshot } from "../store";
import { BrandAvatar, CollapsibleSidebar, Pill, SurfaceCard } from "../components/ui";
import { SIDEBAR_DARK_BG, isDarkMode } from "../theme";
import { api, type BindingKey, type CurrentConfigView } from "../api";
import { AgentThinkingSection } from "../components/agents/AgentThinkingSection";
import { AgentSidebarList } from "../components/agents/AgentSidebarList";
import { ModelPickerPanel } from "../components/agents/ModelPickerPanel";
import { CallOrderPanel } from "../components/agents/CallOrderPanel";

const { Text, Title } = Typography;

function SidebarGroupDivider({ label, dark }: { label: string; dark: boolean }) {
  const lineColor = dark ? "rgba(255,255,255,0.16)" : "rgba(0,0,0,0.12)";
  return (
    <Flex align="center" gap={8} style={{ margin: "12px 10px 8px" }}>
      <div style={{ flex: 1, height: 1, background: lineColor }} />
      <Text type="secondary" style={{ fontSize: 11, lineHeight: 1, whiteSpace: "nowrap" }}>
        {label}
      </Text>
      <div style={{ flex: 1, height: 1, background: lineColor }} />
    </Flex>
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

  // Sidebar list split into 3 groups: 已启用 / 未启用 / 未安装 so items move
  // cleanly across dividers as agents are installed or toggled.
  const enabledAgents = useMemo(
    () => sorted.filter((a) => a.installed && a.enabled),
    [sorted]
  );
  const disabledAgents = useMemo(
    () => sorted.filter((a) => a.installed && !a.enabled),
    [sorted]
  );
  const uninstalledAgents = useMemo(
    () => sorted.filter((a) => !a.installed),
    [sorted]
  );

  // No fallback: with nothing selected the content pane shows the empty state.
  const agent = agents.find((a) => a.id === selectedAgentId) ?? null;
  const enabled = agent?.enabled ?? false;
  const hasThinkingMapping = (agent?.thinkingTiers?.length ?? 0) > 0;
  const showFeaturesCard = !!agent && (agent.supportsAuxiliaryModelLock || hasThinkingMapping);

  const bindingIndexMap = useMemo(() => {
    const map = new Map<BindingKey, number>();
    (agent?.bindings ?? []).forEach((b, idx) => {
      map.set(`${b.subId}::${b.modelId}`, idx);
    });
    return map;
  }, [agent?.bindings]);

  const previewSeqRef = useRef(0);
  useEffect(() => {
    setShowPreview(false);
  }, [selectedAgentId]);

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

  const hasAboveDisabled = enabledAgents.length > 0;
  const hasAboveUninstalled = enabledAgents.length > 0 || disabledAgents.length > 0;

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
            padding: "8px 6px",
          }}
        >
          {enabledAgents.length === 0 &&
          disabledAgents.length === 0 &&
          uninstalledAgents.length === 0 ? (
            <Text type="secondary" style={{ fontSize: 12, padding: "8px 10px", display: "block" }}>
              暂无 Agent
            </Text>
          ) : (
            <>
              {enabledAgents.length > 0 && <AgentSidebarList agents={enabledAgents} />}
              {disabledAgents.length > 0 && (
                <>
                  {hasAboveDisabled && <SidebarGroupDivider label="未启用" dark={dark} />}
                  <AgentSidebarList agents={disabledAgents} />
                </>
              )}
              {uninstalledAgents.length > 0 && (
                <>
                  {hasAboveUninstalled && <SidebarGroupDivider label="未安装" dark={dark} />}
                  <AgentSidebarList agents={uninstalledAgents} />
                </>
              )}
            </>
          )}
        </div>
      </CollapsibleSidebar>

      <div style={{ flex: 1, overflow: "auto", minWidth: 0 }}>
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
              {/* Top agent header & mode bar */}
              <SurfaceCard styles={{ body: { padding: "14px 16px" } }}>
                <Flex align="center" gap={12} wrap>
                  <div
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      justifyContent: "center",
                      padding: 5,
                      borderRadius: 10,
                      border: `1px solid ${token.colorBorderSecondary}`,
                      background: dark ? "rgba(255, 255, 255, 0.04)" : token.colorFillQuaternary,
                      flexShrink: 0,
                    }}
                  >
                    <BrandAvatar name={agent.id} glyph={agent.glyph} color="currentColor" size={34} />
                  </div>
                  <Flex vertical flex={1} gap={2} style={{ minWidth: 200 }}>
                    <Space size={6} wrap>
                      <Title level={5} style={{ margin: 0, lineHeight: "22px" }}>
                        {agent.name}
                      </Title>
                      {!agent.installed && <Pill tone="neutral">未安装</Pill>}
                      <Pill tone={enabled ? "success" : "neutral"}>
                        {enabled ? `已启用 ${agent.bindingCount} 个模型` : "已恢复默认配置"}
                      </Pill>
                    </Space>
                    <Tooltip title={agent.configPath}>
                      <Text
                        type="secondary"
                        ellipsis
                        style={{
                          fontSize: 11.5,
                          fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                          maxWidth: 580,
                        }}
                      >
                        {agent.configPath}
                      </Text>
                    </Tooltip>
                  </Flex>
                  <Space size={10}>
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
                          gap: 5,
                          height: 26,
                          padding: "0 10px",
                          borderRadius: 999,
                          border: `1px solid ${token.colorBorderSecondary}`,
                          fontSize: 12,
                          fontWeight: 500,
                          lineHeight: 1,
                          whiteSpace: "nowrap",
                          cursor: "pointer",
                          transition: "background 0.15s ease, color 0.15s ease",
                          background: resetHovered ? token.colorFillSecondary : "transparent",
                          color: resetHovered ? token.colorText : token.colorTextSecondary,
                        }}
                      >
                        <UndoOutlined style={{ fontSize: 11 }} />
                        重置为默认
                      </button>
                    </Tooltip>
                    <Space size={6}>
                      <Text type="secondary" style={{ fontSize: 12 }}>
                        {enabled ? "已启用" : "未启用"}
                      </Text>
                      <Switch
                        checked={enabled}
                        onChange={() => run(() => api.toggleAgentEnabled(agent.id))}
                      />
                    </Space>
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
                  <Text
                    type={agent.routeMode === "proxy" && enabled ? undefined : "secondary"}
                    style={{ flex: 1, fontSize: 12 }}
                    ellipsis
                  >
                    {!enabled
                      ? agent.routeMode === "proxy"
                        ? "未启用 · 启用后将走本地网关（自动分流 + 精确统计）"
                        : "未启用 · 启用后将直连服务商真实端点"
                      : agent.routeMode === "proxy"
                      ? "本地网关 · 自动分流 + 精确统计"
                      : "直连服务商真实端点"}
                  </Text>
                  <Button
                    size="small"
                    icon={<EyeOutlined />}
                    onClick={openPreview}
                    style={{ borderRadius: 999, paddingInline: 12 }}
                  >
                    预览文件
                  </Button>
                </Flex>
              </SurfaceCard>

              {/* Main dual-column workspace: model picker (left) + call order (right) */}
              <div className="agents-workspace-grid">
                <ModelPickerPanel
                  agentId={agent.id}
                  subscriptions={subscriptions}
                  bindingIndexMap={bindingIndexMap}
                  onToggleModel={(subId, modelId) =>
                    run(() => api.toggleModelBinding(agent.id, subId, modelId))
                  }
                  onToggleAllForSub={(subId) =>
                    run(() => api.toggleAllModelsForSub(agent.id, subId))
                  }
                  onOpenPool={onOpenPool}
                />
                <CallOrderPanel
                  agentId={agent.id}
                  enabled={enabled}
                  routeMode={agent.routeMode}
                  bindings={agent.bindings}
                  onMove={(from, to) => run(() => api.moveModelBinding(agent.id, from, to))}
                  onSetDefault={(subId, modelId) =>
                    run(() => api.setDefaultModel(agent.id, subId, modelId))
                  }
                  onRemove={(subId, modelId) =>
                    run(() => api.toggleModelBinding(agent.id, subId, modelId))
                  }
                />
              </div>

              {/* Agent-specific features (auxiliary model lock & thinking mapping) */}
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

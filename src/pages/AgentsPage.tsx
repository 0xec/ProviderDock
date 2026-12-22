import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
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
  const { t } = useTranslation();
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
      title: t("agents.resetConfirmTitle", { name: target.name }),
      content: t("agents.resetConfirmContent", {
        name: target.name,
        pathInfo: target.configPath
          ? t("agents.resetConfirmPathInfo", { path: target.configPath })
          : "",
        enabledInfo: target.enabled ? t("agents.resetConfirmEnabledInfo") : "",
      }),
      okText: t("agents.resetConfirmOk"),
      okButtonProps: { danger: true },
      cancelText: t("common.cancel"),
      onOk: () => run(() => api.resetAgentToDefault(target.id)),
    });
  };

  const previewText = previewLoading
    ? t("common.loading")
    : previewTab === "current"
    ? currentConfig?.exists
      ? currentConfig.content.length > 0
        ? currentConfig.content
        : t("agents.previewEmptyFile")
      : t("agents.previewNotCreated")
    : generatedPreview || t("agents.previewNoContent");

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
              {t("agents.empty")}
            </Text>
          ) : (
            <>
              {enabledAgents.length > 0 && <AgentSidebarList agents={enabledAgents} />}
              {disabledAgents.length > 0 && (
                <>
                  {hasAboveDisabled && <SidebarGroupDivider label={t("agents.groupDisabled")} dark={dark} />}
                  <AgentSidebarList agents={disabledAgents} />
                </>
              )}
              {uninstalledAgents.length > 0 && (
                <>
                  {hasAboveUninstalled && <SidebarGroupDivider label={t("agents.groupUninstalled")} dark={dark} />}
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
                      {!agent.installed && <Pill tone="neutral">{t("agents.uninstalled")}</Pill>}
                      <Pill tone={enabled ? "success" : "neutral"}>
                        {enabled
                          ? t("agents.enabledCount", { count: agent.bindingCount })
                          : t("agents.restoredDefault")}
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
                    <Tooltip title={t("agents.resetTooltip")}>
                      <button
                        type="button"
                        aria-label={t("agents.resetToDefault")}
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
                        {t("agents.resetToDefault")}
                      </button>
                    </Tooltip>
                    <Space size={6}>
                      <Text type="secondary" style={{ fontSize: 12 }}>
                        {enabled ? t("common.enabled") : t("common.disabled")}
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
                      { label: t("agents.routeDirect"), value: "direct" },
                      { label: t("agents.routeProxy"), value: "proxy" },
                    ]}
                  />
                  <Text
                    type={agent.routeMode === "proxy" && enabled ? undefined : "secondary"}
                    style={{ flex: 1, fontSize: 12 }}
                    ellipsis
                  >
                    {!enabled
                      ? agent.routeMode === "proxy"
                        ? t("agents.modeDisabledProxy")
                        : t("agents.modeDisabledDirect")
                      : agent.routeMode === "proxy"
                      ? t("agents.modeEnabledProxy")
                      : t("agents.modeEnabledDirect")}
                  </Text>
                  <Button
                    size="small"
                    icon={<EyeOutlined />}
                    onClick={openPreview}
                    style={{ borderRadius: 999, paddingInline: 12 }}
                  >
                    {t("agents.previewFile")}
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
                <SurfaceCard title={t("agents.features")}>
                  {agent.supportsAuxiliaryModelLock && (
                    <Flex justify="space-between" align="center" gap={16} style={{ padding: "12px 0" }}>
                      <Flex vertical style={{ minWidth: 0, flex: 1 }}>
                        <Text strong style={{ display: "block" }}>
                          {t("agents.auxLockTitle")}
                        </Text>
                        <Text
                          type="secondary"
                          style={{ display: "block", marginTop: 4, fontSize: 12, lineHeight: 1.6 }}
                        >
                          {t("agents.auxLockDesc")}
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
        title={t("agents.previewModalTitle")}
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
                {
                  label: enabled
                    ? t("agents.previewTabGeneratedActive")
                    : t("agents.previewTabGeneratedPending"),
                  value: "generated",
                },
                { label: t("agents.previewTabCurrent"), value: "current" },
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
              message={t("agents.previewNotCreatedAlert")}
            />
          )}
          {!previewLoading && previewTab === "generated" && !enabled && (
            <Alert
              type="info"
              showIcon
              message={t("agents.previewPendingAlert")}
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

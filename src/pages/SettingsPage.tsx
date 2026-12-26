import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import {
  App as AntApp,
  Button,
  Checkbox,
  ColorPicker,
  Flex,
  Input,
  InputNumber,
  Layout,
  List,
  Menu,
  Segmented,
  Select,
  Slider,
  Space,
  Switch,
  Tag,
  Typography,
  theme,
} from "antd";
import {
  CopyOutlined,
  FolderOpenOutlined,
  HolderOutlined,
  KeyOutlined,
  SaveOutlined,
} from "@ant-design/icons";
import { useSnapshot, useToast, useUpdater } from "../store";
import { api, FLOAT_EFFECTS } from "../api";
import { openReleasePage } from "../utils/openRelease";
import { accentPalette, notifyThemeChanged, notifyWidgetModeChanged } from "../theme";
import {
  NATIVE_LANGUAGE_LABELS,
  SUPPORTED_LOCALES,
  applyLanguagePreference,
  notifyLanguageChanged,
} from "../i18n";
import { CollapsibleSidebar, SurfaceCard } from "../components/ui";
import CloudSyncSection from "../components/CloudSyncSection";
import {
  VERSION_REVEAL_MS,
  initialVersionClickState,
  nextVersionClicks,
} from "../versionReveal";

const { Sider, Content } = Layout;
const { Text, Title, Paragraph } = Typography;

const IS_WINDOWS =
  typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
const IS_MACOS =
  typeof navigator !== "undefined" && /Mac/i.test(navigator.userAgent);

function generateGatewayApiKey(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `sk-pd-${hex}`;
}

function SettingRow({
  label,
  description,
  last = false,
  children,
}: {
  label: string;
  description?: ReactNode;
  last?: boolean;
  children: ReactNode;
}) {
  const { token } = theme.useToken();
  return (
    <Flex
      justify="space-between"
      align="center"
      gap={16}
      style={{
        padding: "12px 0",
        borderBottom: last ? "none" : `1px solid ${token.colorBorderSecondary}`,
      }}
    >
      <Flex vertical gap={2} style={{ minWidth: 0, flex: 1 }}>
        <Text>{label}</Text>
        {description && (
          <Text type="secondary" style={{ fontSize: 12, wordBreak: "break-all" }}>
            {description}
          </Text>
        )}
      </Flex>
      <div style={{ flexShrink: 0 }}>{children}</div>
    </Flex>
  );
}

export default function SettingsPage({ sidebarOpen }: { sidebarOpen: boolean }) {
  const { modal } = AntApp.useApp();
  const { t } = useTranslation();
  const { settings, agents, subscriptions, run, reload } = useSnapshot();
  const categories = useMemo(
    () => [
      { key: "0", label: t("settings.categories.general") },
      { key: "1", label: t("settings.categories.appearance") },
      { key: "2", label: t("settings.categories.gateway") },
      { key: "3", label: t("settings.categories.security") },
      { key: "4", label: t("settings.categories.companion") },
      { key: "5", label: t("settings.categories.about") },
    ],
    [t]
  );
  const languageOptions = useMemo(
    () => [
      { value: "system", label: t("settings.general.languageSystem") },
      ...SUPPORTED_LOCALES.map((loc) => ({
        value: loc,
        label: NATIVE_LANGUAGE_LABELS[loc],
      })),
    ],
    [t]
  );
  const toast = useToast();
  const { updateInfo, setUpdateInfo } = useUpdater();
  const { token } = theme.useToken();
  const [category, setCategory] = useState("0");
  const [port, setPort] = useState<number | null>(settings.gatewayPort ?? 18080);
  const [gatewayApiKey, setGatewayApiKey] = useState(settings.gatewayApiKey ?? "");
  const [floatOpacity, setFloatOpacity] = useState(settings.floatOpacity ?? 1);
  const draggingOpacityRef = useRef(false);
  const [appVersion, setAppVersion] = useState("");
  const [showBuildTime, setShowBuildTime] = useState(false);
  const versionClicks = useRef(initialVersionClickState);
  const [checkingUpdate, setCheckingUpdate] = useState(false);

  const onVersionClick = () => {
    const next = nextVersionClicks(versionClicks.current, Date.now());
    versionClicks.current = next;
    if (next.revealed) setShowBuildTime(true);
  };

  useEffect(() => {
    if (!showBuildTime) return;
    const timer = window.setTimeout(() => {
      versionClicks.current = initialVersionClickState;
      setShowBuildTime(false);
    }, VERSION_REVEAL_MS);
    return () => window.clearTimeout(timer);
  }, [showBuildTime]);

  useEffect(() => {
    let alive = true;
    getVersion()
      .then((v) => {
        if (alive) setAppVersion(v);
      })
      .catch(() => {
        if (alive) setAppVersion("");
      });
    return () => {
      alive = false;
    };
  }, []);


  useEffect(() => {
    if (settings.gatewayPort !== undefined) {
      setPort(settings.gatewayPort);
    }
  }, [settings.gatewayPort]);

  useEffect(() => {
    if (settings.gatewayApiKey !== undefined) {
      setGatewayApiKey(settings.gatewayApiKey);
    }
  }, [settings.gatewayApiKey]);

  useEffect(() => {
    if (settings.floatOpacity !== undefined && !draggingOpacityRef.current) {
      setFloatOpacity(settings.floatOpacity);
    }
  }, [settings.floatOpacity]);

  // Drag-and-drop reorder state for widget subscription order (mirrors AgentsPage).
  const [draggingIdx, setDraggingIdx] = useState(-1);
  const [dragOverIdx, setDragOverIdx] = useState(-1);
  const dragFrom = useRef(-1);
  const dragOver = useRef(-1);
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  const dragCleanup = useRef<(() => void) | null>(null);

  const [optimisticOrder, setOptimisticOrder] = useState<string[] | null>(null);

  useEffect(() => () => dragCleanup.current?.(), []);

  useEffect(() => {
    setOptimisticOrder(null);
  }, [settings.widgetSubOrder]);

  // 小组件订阅勾选状态：widgetSubSelected 保存被取消勾选（排除）的 id 列表，空数组 = 全部选中
  const [optimisticExcluded, setOptimisticExcluded] = useState<string[] | null>(null);
  const pendingExcludedRef = useRef<Set<string> | null>(null);

  useEffect(() => {
    if (!pendingExcludedRef.current) {
      setOptimisticExcluded(null);
    }
  }, [settings.widgetSubSelected]);

  const excludedSubs = useMemo(
    () => new Set(optimisticExcluded ?? settings.widgetSubSelected ?? []),
    [optimisticExcluded, settings.widgetSubSelected]
  );

  const widgetWriteChainRef = useRef<Promise<unknown>>(Promise.resolve());
  const toggleWidgetSubSelected = async (id: string, checked: boolean) => {
    const current = new Set(pendingExcludedRef.current ?? settings.widgetSubSelected ?? []);
    if (checked) current.delete(id);
    else current.add(id);
    pendingExcludedRef.current = current;
    const nextIds = [...current];
    setOptimisticExcluded(nextIds);
    const runSave = widgetWriteChainRef.current.then(() =>
      saveSetting("widgetSubSelected", JSON.stringify(nextIds))
    );
    widgetWriteChainRef.current = runSave.catch(() => false);
    const ok = await runSave;
    if (pendingExcludedRef.current === current) {
      pendingExcludedRef.current = null;
      if (!ok) {
        setOptimisticExcluded(null);
      }
    }
  };

  const orderedWidgetSubs = useMemo(() => {
    // 不查询额度（quotaMode=none）的供应商不会出现在小组件与悬浮窗中，列表里也不展示以免误会
    const visible = subscriptions.filter((s) => s.showInFloating !== false && s.quotaMode !== "none");
    const order = optimisticOrder ?? settings.widgetSubOrder ?? [];
    if (order.length === 0) return visible;
    const orderMap = new Map(order.map((id, i) => [id, i]));
    return [...visible].sort(
      (a, b) => (orderMap.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (orderMap.get(b.id) ?? Number.MAX_SAFE_INTEGER)
    );
  }, [subscriptions, settings.widgetSubOrder, optimisticOrder]);

  const moveWidgetSub = async (from: number, to: number) => {
    const next = [...orderedWidgetSubs];
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    const visibleIds = next.map((s) => s.id);
    const visibleSet = new Set(visibleIds);
    const prevAll = optimisticOrder ?? settings.widgetSubOrder ?? [];
    const hiddenIds = prevAll.filter((id) => !visibleSet.has(id));
    const nextIds = [...visibleIds, ...hiddenIds];
    setOptimisticOrder(nextIds);
    const runSave = widgetWriteChainRef.current.then(() =>
      saveSetting("widgetSubOrder", JSON.stringify(nextIds))
    );
    widgetWriteChainRef.current = runSave.catch(() => false);
    const ok = await runSave;
    if (!ok) {
      setOptimisticOrder(null);
    }
  };

  const saveSetting = async (key: string, value: string, successMsg?: string): Promise<boolean> => {
    try {
      const msg = await api.setSetting(key, value);
      if (key === "language" && (!msg || !msg.startsWith("⚠"))) {
        applyLanguagePreference(value);
        notifyLanguageChanged();
      }
      toast(msg || successMsg || t("settings.saved"));
      await reload();
      if (
        key.startsWith("theme") ||
        key.includes("Preset") ||
        key === "highContrast" ||
        key === "customAccent" ||
        key === "uiAnimations"
      ) {
        notifyThemeChanged();
      }
      if (key === "winWidgetMode") {
        notifyWidgetModeChanged();
      }
      return !msg || !msg.startsWith("⚠");
    } catch (e) {
      toast(t("settings.saveFailed", { error: String(e) }));
      return false;
    }
  };

  const copyToClipboard = async (value: string, label: string) => {
    try {
      await navigator.clipboard.writeText(value);
      toast(t("common.copyLabelSuccess", { label }));
    } catch {
      toast(t("common.copyLabelFailed", { label }));
    }
  };

  const body = () => {
    switch (category) {
      case "0":
        return (
          <Flex vertical gap={14}>
            <div>
              <Title level={4} style={{ margin: 0 }}>{t("settings.general.title")}</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                {t("settings.general.desc")}
              </Paragraph>
            </div>
            <SurfaceCard
              title={t("settings.general.startupCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.general.launchAtLogin")}
                description={t("settings.general.launchAtLoginDesc")}
              >
                <Switch
                  checked={settings.launchAtLogin}
                  onChange={(v) => saveSetting("launchAtLogin", String(v))}
                />
              </SettingRow>
              <SettingRow
                label={t("settings.general.silentStart")}
                description={t("settings.general.silentStartDesc")}
                last
              >
                <Switch
                  checked={settings.silentStart}
                  onChange={(v) => saveSetting("silentStart", String(v))}
                />
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title={t("settings.general.displayCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.general.language")}
                description={t("settings.general.languageDesc")}
              >
                <Select
                  value={settings.language || "system"}
                  style={{ width: 168 }}
                  options={languageOptions}
                  onChange={(v) => saveSetting("language", v)}
                />
              </SettingRow>
              <SettingRow
                label={t("settings.general.quotaDisplayMode")}
                description={t("settings.general.quotaDisplayModeDesc")}
                last={!IS_MACOS}
              >
                <Segmented
                  value={settings.quotaDisplayMode}
                  onChange={(v) => saveSetting("quotaDisplayMode", String(v))}
                  options={[
                    { label: t("settings.general.quotaUsed"), value: "used" },
                    { label: t("settings.general.quotaRemaining"), value: "remaining" },
                  ]}
                />
              </SettingRow>
              {IS_MACOS && (
                <SettingRow
                  label={t("settings.general.trayTokenSpeed")}
                  description={t("settings.general.trayTokenSpeedDesc")}
                  last
                >
                  <Switch
                    checked={settings.trayShowTokenSpeed !== false}
                    onChange={(v) => saveSetting("trayShowTokenSpeed", String(v))}
                  />
                </SettingRow>
              )}
            </SurfaceCard>
          </Flex>
        );
      case "1":
        return (
          <Flex vertical gap={14}>
            <div>
              <Title level={4} style={{ margin: 0 }}>{t("settings.appearance.title")}</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                {t("settings.appearance.desc")}
              </Paragraph>
            </div>
            <SurfaceCard
              title={t("settings.appearance.baseCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.appearance.uiAnimations")}
                description={t("settings.appearance.uiAnimationsDesc")}
              >
                <Switch
                  checked={settings.uiAnimations !== false}
                  onChange={(v) => saveSetting("uiAnimations", String(v))}
                />
              </SettingRow>
              <SettingRow label={t("settings.appearance.themeMode")}>
                <Segmented
                  value={settings.themeMode}
                  onChange={(v) => saveSetting("themeMode", String(v))}
                  options={[
                    { label: t("settings.appearance.themeSystem"), value: "system" },
                    { label: t("settings.appearance.themeLight"), value: "light" },
                    { label: t("settings.appearance.themeDark"), value: "dark" },
                  ]}
                />
              </SettingRow>
              <SettingRow label={t("settings.appearance.contrast")}>
                <Segmented
                  value={settings.highContrast ? "hc" : "normal"}
                  onChange={(v) => saveSetting("highContrast", String(v === "hc"))}
                  options={[
                    { label: t("settings.appearance.contrastNormal"), value: "normal" },
                    { label: t("settings.appearance.contrastHigh"), value: "hc" },
                  ]}
                />
              </SettingRow>
              <SettingRow label={t("settings.appearance.accentColor")} last>
                <Space>
                  {accentPalette().map((c) => {
                    const active = (settings.customAccent || "").toLowerCase() === c.toLowerCase();
                    return (
                      <button
                        key={c}
                        type="button"
                        aria-label={t("settings.appearance.accentAria", { color: c })}
                        onClick={() => saveSetting("customAccent", c)}
                        style={{
                          width: 22,
                          height: 22,
                          borderRadius: 6,
                          background: c,
                          border: active ? `2px solid ${token.colorText}` : `1px solid ${token.colorBorder}`,
                          cursor: "pointer",
                          padding: 0,
                          boxShadow: active ? `0 0 0 2px ${token.colorBgContainer} inset` : undefined,
                        }}
                      />
                    );
                  })}
                  <ColorPicker
                    value={settings.customAccent || undefined}
                    onChangeComplete={(c) => saveSetting("customAccent", c.toHexString())}
                  />
                </Space>
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title={t("settings.appearance.presetsCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow label={t("settings.appearance.lightPreset")}>
                <Segmented
                  value={settings.lightPreset}
                  onChange={(v) => saveSetting("lightPreset", String(v))}
                  options={[
                    { label: t("settings.appearance.lightDefault"), value: "default" },
                    { label: t("settings.appearance.lightWarm"), value: "warm" },
                    { label: t("settings.appearance.lightPure"), value: "pure" },
                  ]}
                />
              </SettingRow>
              <SettingRow label={t("settings.appearance.darkPreset")} last>
                <Segmented
                  value={settings.darkPreset}
                  onChange={(v) => saveSetting("darkPreset", String(v))}
                  options={[
                    { label: t("settings.appearance.darkDefault"), value: "default" },
                    { label: t("settings.appearance.darkOled"), value: "oled" },
                    { label: t("settings.appearance.darkMidnight"), value: "midnight" },
                  ]}
                />
              </SettingRow>
            </SurfaceCard>
          </Flex>
        );
      case "2": {
        const gatewayRunning = settings.gatewayRunning ?? settings.gatewayAutoStart;
        const activePort = settings.gatewayActivePort ?? settings.gatewayPort;
        const bindHost = settings.gatewayAllowLan ? "0.0.0.0" : "127.0.0.1";
        const baseUrl = `http://127.0.0.1:${activePort}/v1`;
        const chatUrl = `${baseUrl}/chat/completions`;
        const savedApiKey = (settings.gatewayApiKey ?? "").trim();
        const hasSavedApiKey = savedApiKey.length > 0;
        const hasUnsavedApiKey = gatewayApiKey.trim() !== savedApiKey;
        return (
          <Flex vertical gap={14}>
            <div>
              <Flex align="center" gap={10} wrap="wrap">
                <Title level={4} style={{ margin: 0 }}>{t("settings.gateway.title")}</Title>
                <Tag
                  color={gatewayRunning ? "success" : "default"}
                  style={{ marginInlineEnd: 0, borderRadius: 999, paddingInline: 10 }}
                >
                  {gatewayRunning
                    ? t("settings.gateway.statusRunning", { host: bindHost, port: activePort })
                    : t("settings.gateway.statusStopped")}
                </Tag>
              </Flex>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                {t("settings.gateway.desc")}
              </Paragraph>
            </div>

            <SurfaceCard
              title={t("settings.gateway.serviceCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.gateway.enableGateway")}
                description={t("settings.gateway.enableGatewayDesc")}
              >
                <Switch
                  checked={settings.gatewayAutoStart}
                  onChange={(v) => saveSetting("gatewayAutoStart", String(v))}
                />
              </SettingRow>
              <SettingRow
                label={t("settings.gateway.listenPort")}
                description={t("settings.gateway.listenPortDesc", { host: bindHost })}
              >
                <Space size={8}>
                  <InputNumber
                    min={1024}
                    max={65535}
                    precision={0}
                    style={{ width: 120 }}
                    value={port}
                    onChange={(v) => setPort(typeof v === "number" && Number.isFinite(v) ? v : null)}
                  />
                  <Button
                    onClick={() => {
                      if (port === null || !Number.isInteger(port) || port < 1024 || port > 65535) {
                        toast(t("settings.gateway.portInvalid"));
                        return;
                      }
                      run(() => api.setGatewayPort(port));
                    }}
                  >
                    {t("settings.gateway.savePort")}
                  </Button>
                </Space>
              </SettingRow>
              <SettingRow
                label={t("settings.gateway.allowLan")}
                description={t("settings.gateway.allowLanDesc")}
                last
              >
                <Switch
                  checked={settings.gatewayAllowLan}
                  onChange={(v) => saveSetting("gatewayAllowLan", String(v))}
                />
              </SettingRow>
            </SurfaceCard>

            <SurfaceCard
              title={t("settings.gateway.customAgentCard")}
              size="small"
              extra={
                <Tag
                  color={hasSavedApiKey ? "success" : "default"}
                  style={{ marginInlineEnd: 0 }}
                >
                  {hasSavedApiKey ? t("settings.gateway.keyEnabled") : t("settings.gateway.keyDisabled")}
                </Tag>
              }
              styles={{ body: { padding: "14px 16px" } }}
            >
              <Flex vertical gap={16}>
                <Flex vertical gap={6}>
                  <Flex justify="space-between" align="center" gap={12} wrap="wrap">
                    <Text strong style={{ fontSize: 13 }}>{t("settings.gateway.openaiUrlTitle")}</Text>
                    <Text type="secondary" style={{ fontSize: 12 }}>
                      Base URL: <Text code style={{ fontSize: 12 }}>{baseUrl}</Text>
                    </Text>
                  </Flex>
                  <Flex gap={8} align="center">
                    <Input
                      readOnly
                      value={chatUrl}
                      style={{ flex: 1, fontFamily: "monospace" }}
                    />
                    <Button
                      icon={<CopyOutlined />}
                      onClick={() => void copyToClipboard(chatUrl, t("settings.gateway.copyUrlLabel"))}
                    >
                      {t("settings.gateway.copyUrl")}
                    </Button>
                    <Button
                      onClick={() => void copyToClipboard(baseUrl, t("settings.gateway.copyBaseLabel"))}
                    >
                      {t("settings.gateway.copyBase")}
                    </Button>
                  </Flex>
                </Flex>

                <Flex
                  vertical
                  gap={6}
                  style={{
                    paddingTop: 14,
                    borderTop: `1px solid ${token.colorBorderSecondary}`,
                  }}
                >
                  <Text strong style={{ fontSize: 13 }}>API Key</Text>
                  <Flex gap={8} align="center">
                    <Input.Password
                      value={gatewayApiKey}
                      placeholder={t("settings.gateway.apiKeyPlaceholder")}
                      onChange={(e) => setGatewayApiKey(e.target.value)}
                      style={{ flex: 1, fontFamily: "monospace" }}
                    />
                    <Button
                      icon={<KeyOutlined />}
                      onClick={() => {
                        setGatewayApiKey(generateGatewayApiKey());
                      }}
                    >
                      {t("settings.gateway.generateKey")}
                    </Button>
                    <Button
                      icon={<CopyOutlined />}
                      disabled={!gatewayApiKey.trim()}
                      onClick={() => void copyToClipboard(gatewayApiKey.trim(), "API Key")}
                    >
                      {t("common.copy")}
                    </Button>
                    <Button
                      type={hasUnsavedApiKey ? "primary" : "default"}
                      icon={<SaveOutlined />}
                      onClick={() => run(() => api.setGatewayApiKey(gatewayApiKey))}
                    >
                      {t("common.save")}
                    </Button>
                  </Flex>
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    {t("settings.gateway.apiKeyHint")}
                  </Text>
                </Flex>
              </Flex>
            </SurfaceCard>
          </Flex>
        );
      }
      case "3":
        return (
          <Flex vertical gap={14}>
            <div>
              <Title level={4} style={{ margin: 0 }}>{t("settings.security.title")}</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                {t("settings.security.desc")}
              </Paragraph>
            </div>
            <SurfaceCard
              title={t("settings.security.cardTitle")}
              size="small"
              extra={
                <Tag color="success" style={{ marginInlineEnd: 0 }}>
                  {t("settings.security.encryptedBadge")}
                </Tag>
              }
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.security.localEncryption")}
                description={t("settings.security.localEncryptionDesc")}
              >
                <Text type="success">{t("settings.security.protected")}</Text>
              </SettingRow>
              <SettingRow
                label={t("settings.security.backupDir")}
                description={<Text code>{settings.backupDir}</Text>}
              >
                <Button
                  size="small"
                  onClick={() => {
                    api.openBackupDir().catch((e) =>
                      toast(t("settings.security.openBackupDirFailed", { error: String(e) }))
                    );
                  }}
                >
                  {t("settings.security.openBackupDir")}
                </Button>
              </SettingRow>
              <SettingRow
                label={t("settings.security.logFile")}
                description={<Text code>{settings.logFile}</Text>}
                last
              >
                <Button
                  size="small"
                  onClick={() => {
                    api.openLogDir().catch((e) =>
                      toast(t("settings.security.openLogDirFailed", { error: String(e) }))
                    );
                  }}
                >
                  {t("settings.security.openLogDir")}
                </Button>
              </SettingRow>
            </SurfaceCard>
            <CloudSyncSection />
          </Flex>
        );
      case "4":
        return (
          <Flex vertical gap={14}>
            <div>
              <Title level={4} style={{ margin: 0 }}>{t("settings.companion.title")}</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                {t("settings.companion.desc")}
              </Paragraph>
            </div>
            <SurfaceCard
              title={t("settings.companion.floatCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.companion.showFloat")}
                description={t("settings.companion.showFloatDesc")}
              >
                <Switch
                  checked={settings.floatVisible}
                  onChange={(v) => saveSetting("floatVisible", String(v))}
                />
              </SettingRow>
              <SettingRow
                label={t("settings.companion.floatOpacity")}
                description={t("settings.companion.floatOpacityDesc")}
                last={!IS_WINDOWS}
              >
                <Flex align="center" gap={8} style={{ width: 220 }}>
                  <Slider
                    min={20}
                    max={100}
                    step={5}
                    value={Math.round(floatOpacity * 100)}
                    tooltip={{ formatter: (v) => `${v}%` }}
                    onChange={(v) => {
                      // 拖动过程中只实时更新预览，不弹提示（避免每个刻度都 toast）
                      draggingOpacityRef.current = true;
                      const opacity = v / 100;
                      setFloatOpacity(opacity);
                      void api.setFloatingOpacity(opacity).catch(() => {});
                    }}
                    onChangeComplete={(v) => {
                      // 鼠标松开后仅刷新并提示一次（setFloatingOpacity 已持久化）
                      draggingOpacityRef.current = false;
                      void api
                        .setFloatingOpacity(v / 100)
                        .then(() => {
                          toast(t("settings.companion.floatOpacitySaved", { value: v }));
                          return reload();
                        })
                        .catch((e) =>
                          toast(t("settings.companion.floatOpacityFailed", { error: String(e) }))
                        );
                    }}
                    style={{ flex: 1 }}
                  />
                  <Text type="secondary" style={{ fontSize: 12, width: 38, textAlign: "right" }}>
                    {Math.round(floatOpacity * 100)}%
                  </Text>
                </Flex>
              </SettingRow>
              {IS_WINDOWS && (
                <>
                  <SettingRow
                    label={t("settings.companion.floatEffect")}
                    description={t("settings.companion.floatEffectDesc")}
                  >
                    <Select
                      value={settings.floatEffect}
                      style={{ width: 220 }}
                      options={[
                        { value: FLOAT_EFFECTS.ACRYLIC, label: t("settings.companion.effectAcrylic") },
                        { value: FLOAT_EFFECTS.MICA, label: t("settings.companion.effectMica") },
                        { value: FLOAT_EFFECTS.MICA_ALT, label: t("settings.companion.effectMicaAlt") },
                        { value: FLOAT_EFFECTS.NONE, label: t("settings.companion.effectNone") },
                      ]}
                      onChange={(v) =>
                        saveSetting("floatEffect", v, t("settings.companion.floatEffectSaved"))
                      }
                    />
                  </SettingRow>
                  <SettingRow
                    label={t("settings.companion.showTaskbarSpeed")}
                    description={t("settings.companion.showTaskbarSpeedDesc")}
                    last
                  >
                    <Switch
                      checked={settings.taskbarSpeedVisible ?? true}
                      onChange={(v) => saveSetting("taskbarSpeedVisible", String(v))}
                    />
                  </SettingRow>
                </>
              )}
            </SurfaceCard>
            <SurfaceCard
              title={t("settings.companion.widgetStyleCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.companion.singleBarLabel")}
                description={t("settings.companion.singleBarDesc")}
                last
              >
                <Segmented
                  value={settings.widgetBarWidthStyle}
                  onChange={(v) =>
                    saveSetting(
                      "widgetBarWidthStyle",
                      String(v),
                      v === "halfWidth"
                        ? t("settings.companion.barHalfWidthSaved")
                        : t("settings.companion.barFullWidthSaved")
                    )
                  }
                  options={[
                    { label: t("settings.companion.barFullWidth"), value: "fullWidth" },
                    { label: t("settings.companion.barHalfWidth"), value: "halfWidth" },
                  ]}
                />
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title={t("settings.companion.widgetOrderCard")}
              size="small"
              extra={
                <Text type="secondary" style={{ fontSize: 12 }}>
                  {t("settings.companion.dragHint")}
                </Text>
              }
              styles={orderedWidgetSubs.length > 0 ? { body: { padding: "4px 16px" } } : undefined}
            >
              {orderedWidgetSubs.length === 0 ? (
                <Text type="secondary">{t("settings.companion.emptyWidgetSubs")}</Text>
              ) : (
                <List
                  size="small"
                  dataSource={orderedWidgetSubs}
                  renderItem={(s, index) => {
                    const isDragging = draggingIdx === index;
                    const isDropTarget = dragOverIdx === index && draggingIdx !== -1 && draggingIdx !== index;
                    const showTopLine = isDropTarget && draggingIdx > index;
                    const showBottomLine = isDropTarget && draggingIdx < index;
                    return (
                      <div
                        key={s.id}
                        ref={(el) => {
                          rowRefs.current[index] = el;
                        }}
                        onMouseDown={(e) => {
                          if (e.button !== 0 || orderedWidgetSubs.length < 2) return;
                          e.preventDefault();
                          dragCleanup.current?.();
                          const startY = e.clientY;
                          let active = false;
                          const count = orderedWidgetSubs.length;

                          const findTargetIndex = (clientY: number) => {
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
                                void moveWidgetSub(from, to);
                              }
                            }
                          };
                          const onUp = () => teardown(true);

                          dragCleanup.current = () => teardown(false);
                          window.addEventListener("mousemove", onMove);
                          window.addEventListener("mouseup", onUp);
                        }}
                        style={{
                          cursor: draggingIdx >= 0 ? "grabbing" : "grab",
                          userSelect: "none",
                          WebkitUserSelect: "none",
                          opacity: excludedSubs.has(s.id) ? 0.5 : isDragging ? 0.45 : 1,
                          boxShadow: showTopLine
                            ? `inset 0 2px 0 0 ${token.colorPrimary}`
                            : showBottomLine
                            ? `inset 0 -2px 0 0 ${token.colorPrimary}`
                            : undefined,
                          transition: "opacity 0.12s ease",
                        }}
                      >
                        <List.Item
                          style={{ padding: "6px 0" }}
                          extra={
                            <Text type="secondary" style={{ fontSize: 12 }}>
                              #{index + 1}
                            </Text>
                          }
                        >
                          <Space size={8}>
                            <span onMouseDown={(e) => e.stopPropagation()}>
                              <Checkbox
                                checked={!excludedSubs.has(s.id)}
                                onChange={(e) => void toggleWidgetSubSelected(s.id, e.target.checked)}
                              />
                            </span>
                            <HolderOutlined style={{ color: "rgba(128,128,128,0.7)", fontSize: 12 }} />
                            <Text>{s.name}</Text>
                            <Tag style={{ marginInlineEnd: 0 }}>{s.providerId}</Tag>
                            <Tag color="default" style={{ marginInlineEnd: 0 }}>
                              {s.quotaMode === "balance"
                                ? t("settings.companion.modeBalance")
                                : s.quotaMode === "none"
                                ? t("settings.companion.modeNone")
                                : t("settings.companion.modeWindow")}
                            </Tag>
                          </Space>
                        </List.Item>
                      </div>
                    );
                  }}
                />
              )}
              <Text type="secondary" style={{ fontSize: 12, display: "block", marginTop: 8 }}>
                {t("settings.companion.widgetSubsHint")}
              </Text>
            </SurfaceCard>
          </Flex>
        );
      default:
        return (
          <Flex vertical gap={14}>
            <div>
              <Flex align="center" gap={10} wrap="wrap">
                <Title level={4} style={{ margin: 0 }}>{t("settings.about.title")}</Title>
                {(appVersion || showBuildTime) && (
                  <Tag
                    color={updateInfo?.hasUpdate ? "warning" : "default"}
                    onClick={onVersionClick}
                    style={{
                      marginInlineEnd: 0,
                      borderRadius: 999,
                      paddingInline: 10,
                      cursor: showBuildTime ? "default" : "pointer",
                      userSelect: "none",
                    }}
                  >
                    {showBuildTime ? __APP_BUILD_TIME__ : `v${appVersion}`}
                  </Tag>
                )}
              </Flex>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                {t("settings.about.desc")}
              </Paragraph>
            </div>
            <SurfaceCard
              title={t("settings.about.updateCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.about.currentVersion")}
                description={
                  updateInfo?.hasUpdate
                    ? t("settings.about.newVersionFound", {
                        latest: updateInfo.latestVersion,
                        current: updateInfo.currentVersion,
                      })
                    : t("settings.about.checkUpdateDesc")
                }
                last
              >
                <Space>
                  <Text
                    type="secondary"
                    onClick={onVersionClick}
                    style={{ cursor: showBuildTime ? "default" : "pointer", userSelect: "none" }}
                  >
                    {showBuildTime ? __APP_BUILD_TIME__ : appVersion ? `v${appVersion}` : ""}
                  </Text>
                  <Button
                    size="small"
                    type={updateInfo?.hasUpdate ? "primary" : "default"}
                    loading={checkingUpdate}
                    onClick={() => {
                      if (updateInfo?.hasUpdate) {
                        void openReleasePage(updateInfo);
                        return;
                      }
                      void (async () => {
                        setCheckingUpdate(true);
                        try {
                          const info = await api.checkForUpdates();
                          if (info.hasUpdate) {
                            setUpdateInfo(info);
                            toast(
                              t("settings.about.newVersionFound", {
                                latest: info.latestVersion,
                                current: info.currentVersion,
                              })
                            );
                            modal.confirm({
                              title: t("settings.about.newVersionModalTitle"),
                              content: t("settings.about.newVersionModalContent", {
                                latest: info.latestVersion,
                                current: info.currentVersion,
                              }),
                              okText: t("settings.about.goDownload"),
                              cancelText: t("common.cancel"),
                              onOk: () => openReleasePage(info, modal),
                            });
                          } else {
                            setUpdateInfo(null);
                            toast(t("settings.about.upToDate"));
                          }
                        } catch {
                          toast(t("settings.about.checkUpdateFailed"));
                        } finally {
                          setCheckingUpdate(false);
                        }
                      })();
                    }}
                  >
                    {updateInfo?.hasUpdate ? t("settings.about.downloadUpdate") : t("settings.about.checkUpdate")}
                  </Button>
                </Space>
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title={t("settings.about.extCard")}
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label={t("settings.about.skillsDir")}
                description={<Text code>{settings.centralSkillsDir}</Text>}
              >
                <Button
                  size="small"
                  icon={<FolderOpenOutlined />}
                  onClick={() => {
                    api
                      .openSkillsDir()
                      .catch((e) =>
                        toast(t("settings.about.openSkillsDirFailed", { error: String(e) }))
                      );
                  }}
                >
                  {IS_WINDOWS ? t("settings.about.openInExplorer") : t("settings.about.openInFinder")}
                </Button>
              </SettingRow>
              <SettingRow label={t("settings.about.loadStats")} last>
                <Text type="secondary">
                  {t("settings.about.loadStatsValue", {
                    agents: agents.length,
                    subs: subscriptions.length,
                  })}
                </Text>
              </SettingRow>
            </SurfaceCard>
          </Flex>
        );
    }
  };

  return (
    <Layout style={{ height: "100%", width: "100%", background: "transparent" }}>
      <CollapsibleSidebar open={sidebarOpen} width={210}>
        <Sider width={210} style={{ height: "100%", background: "transparent", borderRight: "1px solid rgba(128,128,128,0.18)" }}>
          <div style={{ padding: "14px 16px 6px" }}>
            <Text type="secondary" style={{ fontSize: 12 }}>{t("settings.sidebarTitle")}</Text>
          </div>
          <Menu
            mode="inline"
            selectedKeys={[category]}
            onClick={({ key }) => {
              setCategory(key);
            }}
            items={categories}
            style={{ borderInlineEnd: "none", background: "transparent" }}
          />
        </Sider>
      </CollapsibleSidebar>
      <Content style={{ overflow: "auto", padding: "20px 28px" }}>
        <div key={category} className="ui-page">{body()}</div>
      </Content>
    </Layout>
  );
}

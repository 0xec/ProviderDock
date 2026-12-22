import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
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
import { CollapsibleSidebar, SurfaceCard } from "../components/ui";
import CloudSyncSection from "../components/CloudSyncSection";
import {
  VERSION_REVEAL_MS,
  initialVersionClickState,
  nextVersionClicks,
} from "../versionReveal";

const { Sider, Content } = Layout;
const { Text, Title, Paragraph } = Typography;

const CATEGORIES = [
  { key: "0", label: "常规" },
  { key: "1", label: "外观与颜色" },
  { key: "2", label: "本地路由网关" },
  { key: "3", label: "安全与备份" },
  { key: "4", label: "桌面伴侣" },
  { key: "5", label: "插件与关于" },
];

const IS_WINDOWS =
  typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);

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
  const { settings, agents, subscriptions, run, reload } = useSnapshot();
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
      toast(msg || successMsg || "✓ 设置已保存");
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
      toast(`⚠ 保存设置失败: ${String(e)}`);
      return false;
    }
  };

  const copyToClipboard = async (value: string, label: string) => {
    try {
      await navigator.clipboard.writeText(value);
      toast(`✓ 已复制${label}`);
    } catch {
      toast(`⚠ 复制${label}失败`);
    }
  };

  const body = () => {
    switch (category) {
      case "0":
        return (
          <Flex vertical gap={14}>
            <div>
              <Title level={4} style={{ margin: 0 }}>常规</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                配置应用启动行为与默认交互。
              </Paragraph>
            </div>
            <SurfaceCard
              title="启动行为"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="开机自动启动"
                description="登录系统后自动在后台运行额度刷新与本地路由"
              >
                <Switch
                  checked={settings.launchAtLogin}
                  onChange={(v) => saveSetting("launchAtLogin", String(v))}
                />
              </SettingRow>
              <SettingRow
                label="静默启动"
                description="启动时不显示主窗口，仅在菜单栏保留图标"
                last
              >
                <Switch
                  checked={settings.silentStart}
                  onChange={(v) => saveSetting("silentStart", String(v))}
                />
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title="显示偏好"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="额度显示口径"
                description="进度条与百分比展示使用量或残余量"
                last
              >
                <Segmented
                  value={settings.quotaDisplayMode}
                  onChange={(v) => saveSetting("quotaDisplayMode", String(v))}
                  options={[
                    { label: "已用", value: "used" },
                    { label: "剩余", value: "remaining" },
                  ]}
                />
              </SettingRow>
            </SurfaceCard>
          </Flex>
        );
      case "1":
        return (
          <Flex vertical gap={14}>
            <div>
              <Title level={4} style={{ margin: 0 }}>外观与颜色</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                配置应用的视觉主题模式、对比度与浅色/深色配色方案。
              </Paragraph>
            </div>
            <SurfaceCard
              title="基础外观"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="界面动画"
                description="侧栏折叠、模型列表展开与页面切换时使用过渡动效；关闭后立即切换"
              >
                <Switch
                  checked={settings.uiAnimations !== false}
                  onChange={(v) => saveSetting("uiAnimations", String(v))}
                />
              </SettingRow>
              <SettingRow label="主题模式">
                <Segmented
                  value={settings.themeMode}
                  onChange={(v) => saveSetting("themeMode", String(v))}
                  options={[
                    { label: "跟随系统", value: "system" },
                    { label: "浅色", value: "light" },
                    { label: "深色", value: "dark" },
                  ]}
                />
              </SettingRow>
              <SettingRow label="对比度">
                <Segmented
                  value={settings.highContrast ? "hc" : "normal"}
                  onChange={(v) => saveSetting("highContrast", String(v === "hc"))}
                  options={[
                    { label: "默认", value: "normal" },
                    { label: "高对比", value: "hc" },
                  ]}
                />
              </SettingRow>
              <SettingRow label="全局强调色" last>
                <Space>
                  {accentPalette().map((c) => {
                    const active = (settings.customAccent || "").toLowerCase() === c.toLowerCase();
                    return (
                      <button
                        key={c}
                        type="button"
                        aria-label={`强调色 ${c}`}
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
              title="配色预设"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow label="浅色主题预设">
                <Segmented
                  value={settings.lightPreset}
                  onChange={(v) => saveSetting("lightPreset", String(v))}
                  options={[
                    { label: "默认浅色", value: "default" },
                    { label: "柔和米白", value: "warm" },
                    { label: "极简纯白", value: "pure" },
                  ]}
                />
              </SettingRow>
              <SettingRow label="深色主题预设" last>
                <Segmented
                  value={settings.darkPreset}
                  onChange={(v) => saveSetting("darkPreset", String(v))}
                  options={[
                    { label: "默认深色", value: "default" },
                    { label: "纯粹黑", value: "oled" },
                    { label: "午夜蓝", value: "midnight" },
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
                <Title level={4} style={{ margin: 0 }}>本地路由网关</Title>
                <Tag
                  color={gatewayRunning ? "success" : "default"}
                  style={{ marginInlineEnd: 0, borderRadius: 999, paddingInline: 10 }}
                >
                  {gatewayRunning ? `运行中 · ${bindHost}:${activePort}` : "未启动"}
                </Tag>
              </Flex>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                配置本地 HTTP/SSE 路由监听策略，并将自定义 Agent 接入 OpenAI 兼容接口。
              </Paragraph>
            </div>

            <SurfaceCard
              title="服务与网络"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="开启本地路由网关"
                description="启用后在后台持续提供本地代理与协议转换服务"
              >
                <Switch
                  checked={settings.gatewayAutoStart}
                  onChange={(v) => saveSetting("gatewayAutoStart", String(v))}
                />
              </SettingRow>
              <SettingRow
                label="监听端口"
                description={`用于「本地路由」模式的转发入口 (${bindHost}:Port)`}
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
                        toast("⚠ 端口需为 1024–65535 之间的整数");
                        return;
                      }
                      run(() => api.setGatewayPort(port));
                    }}
                  >
                    保存端口
                  </Button>
                </Space>
              </SettingRow>
              <SettingRow
                label="允许局域网连接"
                description="开启后监听 0.0.0.0，允许同一局域网设备访问；建议同时设置 API Key"
                last
              >
                <Switch
                  checked={settings.gatewayAllowLan}
                  onChange={(v) => saveSetting("gatewayAllowLan", String(v))}
                />
              </SettingRow>
            </SurfaceCard>

            <SurfaceCard
              title="自定义 Agent 接入"
              size="small"
              extra={
                <Tag
                  color={hasSavedApiKey ? "success" : "default"}
                  style={{ marginInlineEnd: 0 }}
                >
                  {hasSavedApiKey ? "已启用 Key 验证" : "未启用 Key 验证"}
                </Tag>
              }
              styles={{ body: { padding: "14px 16px" } }}
            >
              <Flex vertical gap={16}>
                <Flex vertical gap={6}>
                  <Flex justify="space-between" align="center" gap={12} wrap="wrap">
                    <Text strong style={{ fontSize: 13 }}>OpenAI Chat 接口 URL</Text>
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
                      onClick={() => void copyToClipboard(chatUrl, "接口地址")}
                    >
                      复制 URL
                    </Button>
                    <Button
                      onClick={() => void copyToClipboard(baseUrl, " Base URL")}
                    >
                      复制 Base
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
                      placeholder="留空不验证 API Key"
                      onChange={(e) => setGatewayApiKey(e.target.value)}
                      style={{ flex: 1, fontFamily: "monospace" }}
                    />
                    <Button
                      icon={<KeyOutlined />}
                      onClick={() => {
                        setGatewayApiKey(generateGatewayApiKey());
                      }}
                    >
                      生成
                    </Button>
                    <Button
                      icon={<CopyOutlined />}
                      disabled={!gatewayApiKey.trim()}
                      onClick={() => void copyToClipboard(gatewayApiKey.trim(), " API Key")}
                    >
                      复制
                    </Button>
                    <Button
                      type={hasUnsavedApiKey ? "primary" : "default"}
                      icon={<SaveOutlined />}
                      onClick={() => run(() => api.setGatewayApiKey(gatewayApiKey))}
                    >
                      保存
                    </Button>
                  </Flex>
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    支持手动输入或随机生成；清空并保存后，网关将不再验证 API Key。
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
              <Title level={4} style={{ margin: 0 }}>安全与备份</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                本地凭证加密与 Agent 原始配置文件备份。
              </Paragraph>
            </div>
            <SurfaceCard
              title="安全状态与本地目录"
              size="small"
              extra={
                <Tag color="success" style={{ marginInlineEnd: 0 }}>
                  本地密钥已加密
                </Tag>
              }
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="本地密钥加密"
                description="API Key 使用本地主密钥加密存储"
              >
                <Text type="success">已保护</Text>
              </SettingRow>
              <SettingRow
                label="备份目录"
                description={<Text code>{settings.backupDir}</Text>}
              >
                <Button
                  size="small"
                  onClick={() => {
                    api.openBackupDir().catch((e) => toast(`⚠ 打开备份目录失败: ${String(e)}`));
                  }}
                >
                  打开备份目录
                </Button>
              </SettingRow>
              <SettingRow
                label="运行日志"
                description={<Text code>{settings.logFile}</Text>}
                last
              >
                <Button
                  size="small"
                  onClick={() => {
                    api.openLogDir().catch((e) => toast(`⚠ 打开日志目录失败: ${String(e)}`));
                  }}
                >
                  打开日志目录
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
              <Title level={4} style={{ margin: 0 }}>桌面伴侣</Title>
              <Paragraph type="secondary" style={{ marginTop: 6, marginBottom: 0 }}>
                配置 macOS 小组件与桌面悬浮窗的展示顺序及样式。
              </Paragraph>
            </div>
            <SurfaceCard
              title="悬浮窗"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="显示悬浮窗"
                description="显示或隐藏「AI 额度总览」悬浮窗（与顶部悬浮窗总览按钮等效）"
              >
                <Switch
                  checked={settings.floatVisible}
                  onChange={(v) => saveSetting("floatVisible", String(v))}
                />
              </SettingRow>
              <SettingRow
                label="悬浮窗透明度"
                description="调整「AI 额度总览」悬浮窗的整体不透明度"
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
                          toast(`✓ 悬浮窗透明度已设为 ${v}%`);
                          return reload();
                        })
                        .catch((e) => toast(`⚠ 设置悬浮窗透明度失败: ${String(e)}`));
                    }}
                    style={{ flex: 1 }}
                  />
                  <Text type="secondary" style={{ fontSize: 12, width: 38, textAlign: "right" }}>
                    {Math.round(floatOpacity * 100)}%
                  </Text>
                </Flex>
              </SettingRow>
              {IS_WINDOWS && (
                <SettingRow
                  label="悬浮窗背景材质"
                  description="Windows 11 原生 DWM 材质：Acrylic 为半透明模糊，Mica 为偏不透明的壁纸质感"
                  last
                >
                  <Select
                    value={settings.floatEffect}
                    style={{ width: 220 }}
                    options={[
                      { value: FLOAT_EFFECTS.ACRYLIC, label: "Acrylic（亚克力 · 半透明模糊）" },
                      { value: FLOAT_EFFECTS.MICA, label: "Mica（壁纸质感）" },
                      { value: FLOAT_EFFECTS.MICA_ALT, label: "Mica Alt（壁纸质感 · 更强）" },
                      { value: FLOAT_EFFECTS.NONE, label: "关闭（普通半透明）" },
                    ]}
                    onChange={(v) => saveSetting("floatEffect", v, "✓ 已切换悬浮窗背景材质")}
                  />
                </SettingRow>
              )}
            </SurfaceCard>
            <SurfaceCard
              title="小组件样式"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="macOS 小组件单条进度条"
                description="StepFun 等仅有一个进度条的账号在桌面小组件中的宽度"
                last
              >
                <Segmented
                  value={settings.widgetBarWidthStyle}
                  onChange={(v) =>
                    saveSetting(
                      "widgetBarWidthStyle",
                      String(v),
                      v === "halfWidth"
                        ? "✓ 小组件单条进度条已设为固定半宽"
                        : "✓ 小组件单条进度条已设为横向拉满"
                    )
                  }
                  options={[
                    { label: "横向拉满", value: "fullWidth" },
                    { label: "固定半宽", value: "halfWidth" },
                  ]}
                />
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title="小组件订阅顺序"
              size="small"
              extra={
                <Text type="secondary" style={{ fontSize: 12 }}>
                  按住拖拽调整顺序
                </Text>
              }
              styles={orderedWidgetSubs.length > 0 ? { body: { padding: "4px 16px" } } : undefined}
            >
              {orderedWidgetSubs.length === 0 ? (
                <Text type="secondary">暂无开启桌面小组件展示的订阅，可在「订阅池」中开启。</Text>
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
                              {s.quotaMode === "balance" ? "余额" : s.quotaMode === "none" ? "无额度" : "窗口"}
                            </Tag>
                          </Space>
                        </List.Item>
                      </div>
                    );
                  }}
                />
              )}
              <Text type="secondary" style={{ fontSize: 12, display: "block", marginTop: 8 }}>
                提示：取消勾选的供应商不会出现在 AI 额度总览与小组件中；配置为「不查询额度」的供应商不会在此列表中显示。
              </Text>
            </SurfaceCard>
          </Flex>
        );
      default:
        return (
          <Flex vertical gap={14}>
            <div>
              <Flex align="center" gap={10} wrap="wrap">
                <Title level={4} style={{ margin: 0 }}>插件与关于</Title>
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
                查看已加载的 Agent 适配器、Provider 插件与扩展目录。
              </Paragraph>
            </div>
            <SurfaceCard
              title="版本与更新"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="当前版本"
                description={
                  updateInfo?.hasUpdate
                    ? `发现新版本 ${updateInfo.latestVersion}（当前 ${updateInfo.currentVersion}）`
                    : "检查是否有可用的新版本"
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
                            toast(`发现新版本 ${info.latestVersion}（当前 ${info.currentVersion}）`);
                            modal.confirm({
                              title: "发现新版本",
                              content: `发现新版本 ${info.latestVersion}（当前 ${info.currentVersion}），是否前往下载？`,
                              okText: "前往下载",
                              cancelText: "取消",
                              onOk: () => openReleasePage(info, modal),
                            });
                          } else {
                            setUpdateInfo(null);
                            toast("当前已是最新版本");
                          }
                        } catch {
                          toast("⚠ 检查更新失败");
                        } finally {
                          setCheckingUpdate(false);
                        }
                      })();
                    }}
                  >
                    {updateInfo?.hasUpdate ? "下载更新" : "检查更新"}
                  </Button>
                </Space>
              </SettingRow>
            </SurfaceCard>
            <SurfaceCard
              title="扩展与目录"
              size="small"
              styles={{ body: { padding: "4px 16px" } }}
            >
              <SettingRow
                label="Skills 目录"
                description={<Text code>{settings.centralSkillsDir}</Text>}
              >
                <Button
                  size="small"
                  icon={<FolderOpenOutlined />}
                  onClick={() => {
                    api
                      .openSkillsDir()
                      .catch((e) => toast(`⚠ 打开 Skills 目录失败: ${String(e)}`));
                  }}
                >
                  {IS_WINDOWS ? "在资源管理器中打开" : "在访达中打开"}
                </Button>
              </SettingRow>
              <SettingRow label="加载统计" last>
                <Text type="secondary">
                  已加载 Agent 适配器 {agents.length} 个 · 已加载订阅 {subscriptions.length} 个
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
            <Text type="secondary" style={{ fontSize: 12 }}>全局设置</Text>
          </div>
          <Menu
            mode="inline"
            selectedKeys={[category]}
            onClick={({ key }) => {
              setCategory(key);
            }}
            items={CATEGORIES}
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

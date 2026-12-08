import { useEffect, useState } from "react";
import {
  App as AntApp,
  Badge,
  Button,
  ConfigProvider,
  Layout,
  Menu,
  Space,
  Tooltip,
  Typography,
  theme as antdTheme,
} from "antd";
import zhCN from "antd/locale/zh_CN";
import {
  MinusOutlined,
  BorderOutlined,
  CloseOutlined,
  SettingOutlined,
  ReloadOutlined,
  MenuUnfoldOutlined,
  MenuFoldOutlined,
  RobotOutlined,
  DatabaseOutlined,
  ApiOutlined,
  ThunderboltOutlined,
  BarChartOutlined,
  AppstoreOutlined,
} from "@ant-design/icons";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { AppProvider, useApp } from "./store";
import { useThemeSettings } from "./theme";
import { api } from "./api";
import AgentsPage from "./pages/AgentsPage";
import PoolPage from "./pages/PoolPage";
import McpPage from "./pages/McpPage";
import SkillsPage from "./pages/SkillsPage";
import AnalyticsPage from "./pages/AnalyticsPage";
import SettingsPage from "./pages/SettingsPage";

const { Header, Sider, Content } = Layout;

const NAV = [
  { key: "0", icon: <RobotOutlined />, label: "Agent" },
  { key: "1", icon: <DatabaseOutlined />, label: "订阅池" },
  { key: "2", icon: <ApiOutlined />, label: "MCP" },
  { key: "3", icon: <ThunderboltOutlined />, label: "Skills" },
  { key: "4", icon: <BarChartOutlined />, label: "用量" },
];

function TitleBar({
  collapsed,
  onToggleCollapse,
  onOpenSettings,
}: {
  collapsed: boolean;
  onToggleCollapse: () => void;
  onOpenSettings: () => void;
}) {
  const { settings, reload } = useApp();
  const { token } = antdTheme.useToken();
  const [busy, setBusy] = useState(false);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const win = getCurrentWindow();
  const isMacOS =
    typeof navigator !== "undefined" &&
    /Mac|iPod|iPhone|iPad/i.test(navigator.platform || navigator.userAgent);

  useEffect(() => {
    if (!isMacOS) return;
    let unlisten: (() => void) | undefined;
    const syncFullscreen = () => {
      win.isFullscreen().then(setIsFullscreen).catch(() => {});
    };
    syncFullscreen();
    win.onResized(syncFullscreen).then((fn) => {
      unlisten = fn;
    }).catch(() => {});
    return () => {
      unlisten?.();
    };
  }, [isMacOS, win]);

  const toggleGateway = async () => {
    setBusy(true);
    try {
      await api.gatewayToggle();
      await reload();
    } finally {
      setBusy(false);
    }
  };
  const refresh = async () => {
    setBusy(true);
    try {
      await api.refreshAllQuotas();
      await reload();
    } finally {
      setBusy(false);
    }
  };

  return (
    <Header
      data-tauri-drag-region
      style={{
        display: "flex",
        alignItems: "center",
        gap: 8,
        borderBottom: `1px solid ${token.colorBorderSecondary}`,
        paddingInline: 10,
        paddingLeft: isMacOS && !isFullscreen ? 82 : 10,
        userSelect: "none",
        flex: "0 0 auto",
      }}
    >
      <Tooltip title={collapsed ? "展开侧栏" : "收起侧栏"}>
        {collapsed ? (
          <MenuUnfoldOutlined onClick={onToggleCollapse} style={{ fontSize: 16, padding: 8, cursor: "pointer" }} />
        ) : (
          <MenuFoldOutlined onClick={onToggleCollapse} style={{ fontSize: 16, padding: 8, cursor: "pointer" }} />
        )}
      </Tooltip>

      <div data-tauri-drag-region style={{ flex: 1, height: "100%" }} />

      <Space size={4} align="center">
        <Tooltip title="点击切换本地路由网关">
          <Button size="small" loading={busy} onClick={toggleGateway}>
            <Space size={6}>
              <Badge
                color={settings.gatewayRunning ? token.colorSuccess : token.colorTextDisabled}
                dot
              />
              <span>{settings.gatewayRunning ? "路由已开启" : "路由未启动"}</span>
            </Space>
          </Button>
        </Tooltip>
        <Tooltip title="刷新全部额度">
          <Button
            type="text"
            icon={<ReloadOutlined spin={busy} />}
            onClick={refresh}
          />
        </Tooltip>
        <Tooltip title="悬浮窗总览">
          <Button type="text" icon={<AppstoreOutlined />} onClick={() => api.toggleFloatingWidget()} />
        </Tooltip>
        <Tooltip title="设置">
          <Button type="text" icon={<SettingOutlined />} onClick={onOpenSettings} />
        </Tooltip>
      </Space>

      {!isMacOS && (
        <Space.Compact>
          <MinusOutlined
            onClick={() => win.minimize()}
            style={{ padding: "6px 12px", cursor: "pointer", color: token.colorTextTertiary }}
          />
          <BorderOutlined
            onClick={() => win.toggleMaximize()}
            style={{ padding: "6px 12px", cursor: "pointer", color: token.colorTextTertiary }}
          />
          <CloseOutlined
            onClick={() => win.close()}
            style={{ padding: "6px 12px", cursor: "pointer", color: token.colorTextTertiary }}
          />
        </Space.Compact>
      )}
    </Header>
  );
}

function Shell() {
  const [tab, setTab] = useState("0");
  const [prevTab, setPrevTab] = useState("0");
  const [collapsed, setCollapsed] = useState(false);
  const { token } = antdTheme.useToken();

  // Preferences shortcut (⌘, / Ctrl+,), matching the reference app.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === ",") {
        e.preventDefault();
        setTab((cur) => {
          if (cur === "settings") return prevTab;
          setPrevTab(cur);
          return "settings";
        });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [prevTab]);

  return (
    <Layout style={{ height: "100vh", overflow: "hidden" }}>
      <TitleBar
        collapsed={collapsed}
        onToggleCollapse={() => setCollapsed((c) => !c)}
        onOpenSettings={() => setTab("settings")}
      />
      <Layout style={{ minHeight: 0 }}>
        <Sider
          collapsible
          collapsed={collapsed}
          trigger={null}
          width={210}
          collapsedWidth={64}
          style={{ borderRight: `1px solid ${token.colorBorderSecondary}` }}
        >
          <div
            style={{
              padding: collapsed ? "14px 0 6px" : "14px 16px 6px",
              textAlign: collapsed ? "center" : "left",
            }}
          >
            <Typography.Text
              strong
              style={{ fontSize: collapsed ? 15 : 14, color: token.colorPrimary }}
            >
              {collapsed ? "PD" : "ProviderDock"}
            </Typography.Text>
          </div>
          <Menu
            mode="inline"
            selectedKeys={[tab]}
            onClick={({ key }) => setTab(key)}
            items={NAV}
            style={{ borderInlineEnd: "none" }}
          />
        </Sider>
        <Content style={{ minWidth: 0, overflow: "hidden", display: "flex" }}>
          {tab === "0" && <AgentsPage onOpenPool={() => setTab("1")} onOpenMcp={() => setTab("2")} />}
          {tab === "1" && <PoolPage />}
          {tab === "2" && <McpPage />}
          {tab === "3" && <SkillsPage />}
          {tab === "4" && <AnalyticsPage />}
          {tab === "settings" && <SettingsPage sidebarOpen={!collapsed} />}
        </Content>
      </Layout>
    </Layout>
  );
}

export default function App() {
  const { config } = useThemeSettings();
  return (
    <ConfigProvider locale={zhCN} theme={config}>
      <AntApp>
        <AppProvider>
          <Shell />
        </AppProvider>
      </AntApp>
    </ConfigProvider>
  );
}

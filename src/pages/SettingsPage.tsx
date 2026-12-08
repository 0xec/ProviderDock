import { useState } from "react";
import {
  Button,
  Card,
  ColorPicker,
  Descriptions,
  Flex,
  InputNumber,
  Layout,
  Menu,
  Segmented,
  Space,
  Switch,
  Typography,
} from "antd";
import { useApp } from "../store";
import { api } from "../api";
import { accentPalette, notifyThemeChanged, notifyWidgetModeChanged } from "../theme";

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

export default function SettingsPage({ sidebarOpen }: { sidebarOpen: boolean }) {
  const { settings, agents, subscriptions, run, reload } = useApp();
  const [category, setCategory] = useState(String(settings.settingsCategory ?? 1));
  const [port, setPort] = useState(settings.gatewayPort ?? 18080);

  const saveSetting = async (key: string, value: string) => {
    await api.setSetting(key, value);
    await reload();
    if (key.startsWith("theme") || key.includes("Preset") || key === "highContrast" || key === "customAccent") {
      notifyThemeChanged();
    }
  };

  const Section = ({ title, children }: { title: string; children: React.ReactNode }) => (
    <Flex vertical gap={8} style={{ marginBottom: 20 }}>
      <Title level={5} style={{ margin: 0 }}>{title}</Title>
      <Card>{children}</Card>
    </Flex>
  );

  const body = () => {
    switch (category) {
      case "0":
        return (
          <>
            <Title level={4} style={{ marginTop: 0 }}>常规</Title>
            <Paragraph type="secondary">配置应用启动行为与默认交互。</Paragraph>
            <Section title="启动与显示">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="开机自动启动">
                  <Flex justify="space-between" align="center">
                    <Text type="secondary">登录系统后自动在后台运行额度刷新与本地路由</Text>
                    <Switch checked={settings.launchAtLogin} onChange={(v) => saveSetting("launchAtLogin", String(v))} />
                  </Flex>
                </Descriptions.Item>
                <Descriptions.Item label="额度显示口径">
                  <Flex justify="space-between" align="center">
                    <Text type="secondary">进度条与百分比展示使用量或残余量</Text>
                    <Segmented
                      value={settings.quotaDisplayMode}
                      onChange={(v) => saveSetting("quotaDisplayMode", String(v))}
                      options={[{ label: "已用", value: "used" }, { label: "剩余", value: "remaining" }]}
                    />
                  </Flex>
                </Descriptions.Item>
              </Descriptions>
            </Section>
          </>
        );
      case "1":
        return (
          <>
            <Title level={4} style={{ marginTop: 0 }}>外观与颜色</Title>
            <Paragraph type="secondary">配置应用的视觉主题模式、对比度与浅色/深色配色方案。</Paragraph>
            <Section title="外观">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="主题模式">
                  <Segmented
                    value={settings.themeMode}
                    onChange={(v) => saveSetting("themeMode", String(v))}
                    options={[
                      { label: "跟随系统", value: "system" },
                      { label: "浅色", value: "light" },
                      { label: "深色", value: "dark" },
                    ]}
                  />
                </Descriptions.Item>
                <Descriptions.Item label="对比度">
                  <Segmented
                    value={settings.highContrast ? "hc" : "normal"}
                    onChange={(v) => saveSetting("highContrast", String(v === "hc"))}
                    options={[{ label: "默认", value: "normal" }, { label: "高对比", value: "hc" }]}
                  />
                </Descriptions.Item>
                <Descriptions.Item label="全局强调色">
                  <Space>
                    {accentPalette().map((c) => (
                      <ColorPicker key={c} value={c} size="small" onChangeComplete={() => saveSetting("customAccent", c)} />
                    ))}
                    <ColorPicker
                      value={settings.customAccent || undefined}
                      onChangeComplete={(c) => saveSetting("customAccent", c.toHexString())}
                    />
                  </Space>
                </Descriptions.Item>
              </Descriptions>
            </Section>
            <Section title="浅色主题">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="预设方案">
                  <Segmented
                    value={settings.lightPreset}
                    onChange={(v) => saveSetting("lightPreset", String(v))}
                    options={[
                      { label: "默认浅色", value: "default" },
                      { label: "柔和米白", value: "warm" },
                      { label: "极简纯白", value: "pure" },
                    ]}
                  />
                </Descriptions.Item>
              </Descriptions>
            </Section>
            <Section title="深色主题">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="预设方案">
                  <Segmented
                    value={settings.darkPreset}
                    onChange={(v) => saveSetting("darkPreset", String(v))}
                    options={[
                      { label: "默认深色", value: "default" },
                      { label: "纯粹黑", value: "oled" },
                      { label: "午夜蓝", value: "midnight" },
                    ]}
                  />
                </Descriptions.Item>
              </Descriptions>
            </Section>
          </>
        );
      case "2":
        return (
          <>
            <Title level={4} style={{ marginTop: 0 }}>本地路由网关</Title>
            <Paragraph type="secondary">配置本地 HTTP/SSE 路由端口与启动策略。</Paragraph>
            <Section title="网关">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="本地监听端口">
                  <Space>
                    <Text type="secondary">用于「本地路由」模式的转发入口 (127.0.0.1:Port)</Text>
                    <InputNumber min={1024} max={65535} value={port} onChange={(v) => setPort(Number(v))} />
                    <Button onClick={() => run(() => api.setGatewayPort(port))}>保存端口</Button>
                  </Space>
                </Descriptions.Item>
                <Descriptions.Item label="随应用自动启动">
                  <Switch checked={settings.gatewayAutoStart} onChange={(v) => saveSetting("gatewayAutoStart", String(v))} />
                </Descriptions.Item>
                <Descriptions.Item label="当前状态">
                  <Space>
                    <Text type={settings.gatewayRunning ? "success" : "secondary"}>
                      {settings.gatewayRunning ? `运行中 · 127.0.0.1:${settings.gatewayActivePort}` : "未启动"}
                    </Text>
                    <Button size="small" onClick={() => run(() => api.gatewayToggle())}>
                      {settings.gatewayRunning ? "停止" : "启动"}
                    </Button>
                  </Space>
                </Descriptions.Item>
              </Descriptions>
            </Section>
          </>
        );
      case "3":
        return (
          <>
            <Title level={4} style={{ marginTop: 0 }}>安全与备份</Title>
            <Paragraph type="secondary">本地凭证加密与 Agent 原始配置文件备份。</Paragraph>
            <Section title="安全">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="本地密钥加密">
                  <Text type="success">已保护（API Key 使用本地主密钥加密存储）</Text>
                </Descriptions.Item>
                <Descriptions.Item label="备份目录">
                  <Space>
                    <Text code>{settings.backupDir}</Text>
                    <Button size="small" onClick={() => api.openBackupDir()}>打开备份目录</Button>
                  </Space>
                </Descriptions.Item>
                <Descriptions.Item label="运行日志">
                  <Space>
                    <Text code>{settings.logFile}</Text>
                    <Button size="small" onClick={() => api.openLogDir()}>打开日志目录</Button>
                  </Space>
                </Descriptions.Item>
              </Descriptions>
            </Section>
          </>
        );
      case "4":
        return (
          <>
            <Title level={4} style={{ marginTop: 0 }}>桌面伴侣</Title>
            <Paragraph type="secondary">配置桌面悬浮窗与状态展示行为。</Paragraph>
            <Section title="悬浮窗">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="默认形态">
                  <Segmented
                    value={settings.winWidgetMode}
                    onChange={(v) => {
                      saveSetting("winWidgetMode", String(v));
                      notifyWidgetModeChanged();
                    }}
                    options={[{ label: "展开卡片", value: 0 }, { label: "贴边胶囊", value: 1 }]}
                  />
                </Descriptions.Item>
              </Descriptions>
            </Section>
          </>
        );
      default:
        return (
          <>
            <Title level={4} style={{ marginTop: 0 }}>插件与关于</Title>
            <Paragraph type="secondary">查看已加载的 Agent 适配器、Provider 插件与扩展目录。</Paragraph>
            <Section title="关于">
              <Descriptions column={1} bordered size="small">
                <Descriptions.Item label="版本">ProviderDock v0.2.0（AI Sub Switch 的 Tauri 重构版本）</Descriptions.Item>
                <Descriptions.Item label="Provider 插件目录">
                  <Text code>~/.ai-sub-switch/plugins/providers/</Text>
                </Descriptions.Item>
                <Descriptions.Item label="Skills 目录">
                  <Text code>{settings.centralSkillsDir}</Text>
                </Descriptions.Item>
                <Descriptions.Item label="加载统计">
                  已加载 Agent 适配器 {agents.length} 个 · 已加载订阅 {subscriptions.length} 个
                </Descriptions.Item>
              </Descriptions>
            </Section>
          </>
        );
    }
  };

  return (
    <Layout style={{ height: "100%", width: "100%", background: "transparent" }}>
      {sidebarOpen && (
        <Sider width={210} theme="light" style={{ background: "transparent", borderRight: "1px solid rgba(128,128,128,0.18)" }}>
          <div style={{ padding: "14px 16px 6px" }}>
            <Text type="secondary" style={{ fontSize: 12 }}>全局设置</Text>
          </div>
          <Menu
            mode="inline"
            selectedKeys={[category]}
            onClick={({ key }) => {
              setCategory(key);
              saveSetting("settingsCategory", key);
            }}
            items={CATEGORIES}
            style={{ borderInlineEnd: "none", background: "transparent" }}
          />
        </Sider>
      )}
      <Content style={{ overflow: "auto", padding: 20 }}>
        {body()}
      </Content>
    </Layout>
  );
}

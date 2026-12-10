import { useState } from "react";
import {
  Alert,
  Button,
  Flex,
  Form,
  Input,
  Modal,
  Popconfirm,
  Segmented,
  Space,
  Tooltip,
  Typography,
  theme,
} from "antd";
import { DeleteOutlined, EditOutlined, PlusOutlined } from "@ant-design/icons";
import { useApp } from "../store";
import { api, type McpServer } from "../api";
import { Icon } from "../Icon";
import { toHex } from "../ui";
import { cardSurface, isDarkMode } from "../theme";

const { Text, Title } = Typography;

function isRemoteTransport(t: string) {
  const s = (t || "").trim().toLowerCase();
  return s.startsWith("http://") || s.startsWith("https://") || s.startsWith("sse ") || s.startsWith("sse:");
}

export default function McpPage() {
  const { token } = theme.useToken();
  const offIconColor = toHex(token.colorTextSecondary, token.colorBgBase);
  const { settings, mcpServers, agents, run, reload, toast } = useApp();
  const enabledAgents = agents.filter((a) => a.enabled);
  const surface = cardSurface(isDarkMode(settings), !!settings.highContrast, token);
  const [editing, setEditing] = useState<McpServer | null>(null);
  const [open, setOpen] = useState(false);
  const [isRemote, setIsRemote] = useState(false);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [form] = Form.useForm();

  const openNew = () => {
    setEditing(null);
    setIsRemote(false);
    setError("");
    form.resetFields();
    setOpen(true);
  };
  const openEdit = (m: McpServer) => {
    setEditing(m);
    setIsRemote(isRemoteTransport(m.transport));
    setError("");
    form.setFieldsValue({ name: m.name, transport: m.transport, desc: m.desc });
    setOpen(true);
  };

  const save = async () => {
    if (saving) return;
    setSaving(true);
    try {
      const v = await form.validateFields();
      const name = (v.name ?? "").trim();
      const transport = (v.transport ?? "").trim();
      if (!name) {
        setError("请输入 MCP 名称");
        return;
      }
      if (!transport) {
        setError(isRemote ? "请输入远程服务器 URL" : "请输入本地启动命令");
        return;
      }
      if (isRemote && !isRemoteTransport(transport)) {
        setError("远程服务器地址需以 http:// 或 https:// 开头");
        return;
      }
      const msg = await api.saveMcp(editing?.id ?? "", name, transport, v.desc ?? "");
      setOpen(false);
      toast(msg);
      await reload();
    } catch (e: any) {
      if (e?.errorFields) return;
      setError(`保存失败: ${String(e?.message ?? e)}`);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div style={{ flex: 1, minWidth: 0, height: "100%", overflow: "auto", padding: "16px 20px" }}>
      <Flex vertical gap={16}>
      <Flex align="center" gap={12}>
        <Flex vertical flex={1} gap={2}>
          <Title level={4} style={{ margin: 0, fontWeight: 600 }}>统一 MCP 服务器池</Title>
          <Text type="secondary" style={{ fontSize: 12 }}>
            集中维护本地命令或远程 MCP 服务器，可编辑、删除并同步至对应 Agent
          </Text>
        </Flex>
        <Button onClick={() => run(() => api.scanMcp())}>扫描本地</Button>
        <Button type="primary" icon={<PlusOutlined />} onClick={openNew}>添加 MCP</Button>
      </Flex>

      {mcpServers.length === 0 ? (
        <div
          style={{
            ...surface,
            padding: "32px 16px",
          }}
        >
          <Flex vertical align="center" gap={10}>
            <Text strong>暂无 MCP 服务器</Text>
            <Text type="secondary" style={{ fontSize: 12 }}>
              点击「添加 MCP」配置本地命令（stdio）或远程服务器（HTTP / SSE）
            </Text>
            <Button type="primary" icon={<PlusOutlined />} onClick={openNew} style={{ marginTop: 4 }}>
              添加 MCP
            </Button>
          </Flex>
        </div>
      ) : (
        <div
          style={{
            ...surface,
            overflow: "hidden",
          }}
        >
          {mcpServers.map((m, idx) => {
            const remote = isRemoteTransport(m.transport);
            return (
              <div
                key={m.id}
                style={{
                  padding: "14px 16px",
                  borderTop: idx > 0 ? `1px solid ${token.colorSplit}` : undefined,
                }}
              >
                <Flex vertical gap={6}>
                  <Flex align="center" justify="space-between" gap={12}>
                    <Flex align="center" gap={8} style={{ minWidth: 0, flex: 1 }}>
                      <Text strong ellipsis style={{ fontSize: 14, lineHeight: "20px" }}>{m.name}</Text>
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          padding: "1px 8px",
                          borderRadius: 999,
                          fontSize: 11,
                          fontWeight: 500,
                          lineHeight: "18px",
                          flexShrink: 0,
                          background: remote ? "rgba(175, 82, 222, 0.12)" : token.colorFillSecondary,
                          color: remote ? "#AF52DE" : token.colorTextSecondary,
                        }}
                      >
                        {remote ? "远程服务器" : "本地命令"}
                      </span>
                    </Flex>

                    <Space size={2} style={{ flexShrink: 0 }}>
                      <Button type="text" size="small" icon={<EditOutlined />} onClick={() => openEdit(m)}>
                        编辑
                      </Button>
                      <Popconfirm
                        title={`删除 MCP「${m.name}」？`}
                        okText="删除"
                        cancelText="取消"
                        okButtonProps={{ danger: true }}
                        onConfirm={() => run(() => api.deleteMcp(m.id))}
                      >
                        <Button type="text" size="small" danger icon={<DeleteOutlined />}>
                          删除
                        </Button>
                      </Popconfirm>
                    </Space>
                  </Flex>

                  {m.desc && (
                    <Tooltip title={m.desc} placement="topLeft" mouseEnterDelay={0.4}>
                      <div
                        style={{
                          fontSize: 12,
                          lineHeight: "18px",
                          color: token.colorTextSecondary,
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {m.desc}
                      </div>
                    </Tooltip>
                  )}

                  <Tooltip title={m.transport} placement="topLeft" mouseEnterDelay={0.4}>
                    <div
                      style={{
                        fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
                        fontSize: 12,
                        lineHeight: "18px",
                        color: token.colorTextTertiary,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {m.transport}
                    </div>
                  </Tooltip>

                  {enabledAgents.length > 0 && (
                    <Flex align="center" gap={6} wrap style={{ marginTop: 4 }}>
                      {enabledAgents.map((a) => {
                        const on = !!m.targets?.[a.id];
                        return (
                          <Tooltip
                            key={a.id}
                            title={`${a.name}${on ? "（已同步）" : "（未同步）"}`}
                            mouseEnterDelay={0.15}
                          >
                            <button
                              type="button"
                              aria-label={a.name}
                              onClick={() => run(() => api.toggleMcpTarget(m.id, a.id))}
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                justifyContent: "center",
                                width: 30,
                                height: 30,
                                padding: 0,
                                borderRadius: 7,
                                border: "none",
                                cursor: "pointer",
                                transition: "background 0.15s ease, opacity 0.15s ease",
                                background: on ? token.colorPrimary : token.colorFillTertiary,
                                opacity: on ? 1 : 0.7,
                              }}
                            >
                              <Icon
                                name={a.id}
                                glyph={a.glyph}
                                color={on ? "#ffffff" : offIconColor}
                                size={16}
                              />
                            </button>
                          </Tooltip>
                        );
                      })}
                    </Flex>
                  )}
                </Flex>
              </div>
            );
          })}
        </div>
      )}

      <Modal open={open} title={editing ? "编辑 MCP" : "添加 MCP"} onCancel={() => setOpen(false)} onOk={save} confirmLoading={saving} okText="保存" cancelText="取消" width={520}>
        <Form form={form} layout="vertical" style={{ marginTop: 12 }}>
          <Form.Item label="服务类型">
            <Segmented
              value={isRemote ? "remote" : "local"}
              onChange={(v) => {
                setIsRemote(v === "remote");
                setError("");
              }}
              options={[{ label: "本地命令", value: "local" }, { label: "远程服务器", value: "remote" }]}
            />
          </Form.Item>
          <Form.Item name="name" label="名称" rules={[{ required: true, message: "请填写名称" }]}>
            <Input placeholder="例如: filesystem / context7" onChange={() => setError("")} />
          </Form.Item>
          <Form.Item
            name="transport"
            label={isRemote ? "服务器 URL" : "启动命令"}
            rules={[{ required: true, message: isRemote ? "请填写服务器 URL" : "请填写启动命令" }]}
          >
            <Input
              placeholder={isRemote ? "https://mcp.example.com/mcp" : "npx -y @modelcontextprotocol/server-filesystem /path"}
              onChange={() => setError("")}
            />
          </Form.Item>
          <Form.Item name="desc" label="描述">
            <Input placeholder="可选：简短说明该 MCP 的用途" />
          </Form.Item>
          {error && <Alert type="error" showIcon message={error} />}
        </Form>
      </Modal>
      </Flex>
    </div>
  );
}




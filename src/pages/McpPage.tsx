import { useState } from "react";
import {
  Alert,
  Button,
  Card,
  Flex,
  Form,
  Input,
  List,
  Modal,
  Popconfirm,
  Segmented,
  Space,
  Tag,
  Typography,
} from "antd";
import { PlusOutlined } from "@ant-design/icons";
import { useApp } from "../store";
import { api, type McpServer } from "../api";

const { Text, Title } = Typography;

function isRemoteTransport(t: string) {
  const s = (t || "").trim().toLowerCase();
  return s.startsWith("http://") || s.startsWith("https://") || s.startsWith("sse");
}

export default function McpPage() {
  const { mcpServers, agents, run, reload, toast } = useApp();
  const [editing, setEditing] = useState<McpServer | null>(null);
  const [open, setOpen] = useState(false);
  const [isRemote, setIsRemote] = useState(false);
  const [error, setError] = useState("");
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
  };

  return (
    <Flex vertical style={{ flex: 1, overflow: "auto", padding: 16 }} gap={16}>
      <Flex align="flex-start" gap={12}>
        <Flex vertical flex={1}>
          <Title level={4} style={{ margin: 0 }}>统一 MCP 服务器池</Title>
          <Text type="secondary">集中维护本地命令或远程 MCP 服务器，可编辑、删除并同步至对应 Agent</Text>
        </Flex>
        <Button onClick={() => run(() => api.scanMcp())}>扫描本地</Button>
        <Button type="primary" icon={<PlusOutlined />} onClick={openNew}>添加 MCP</Button>
      </Flex>

      {mcpServers.length === 0 ? (
        <Card>
          <Flex vertical align="center" gap={12}>
            <Text strong>暂无 MCP 服务器</Text>
            <Text type="secondary">点击「添加 MCP」配置本地命令（stdio）或远程服务器（HTTP / SSE）</Text>
            <Button type="primary" icon={<PlusOutlined />} onClick={openNew}>添加 MCP</Button>
          </Flex>
        </Card>
      ) : (
        <List
          dataSource={mcpServers}
          renderItem={(m) => {
            const isRemote = isRemoteTransport(m.transport);
            return (
              <Card size="small" style={{ marginBottom: 8 }}>
                <Flex align="center" gap={16} wrap>
                  <Flex vertical flex={1} style={{ minWidth: 220 }}>
                    <Space>
                      <Text strong>{m.name}</Text>
                      <Tag color={isRemote ? "purple" : "default"}>{isRemote ? "远程服务器" : "本地命令"}</Tag>
                    </Space>
                    <Text code type="secondary" ellipsis style={{ maxWidth: 560 }}>{m.transport}</Text>
                    {m.desc && <Text type="secondary" style={{ fontSize: 12 }}>{m.desc}</Text>}
                  </Flex>

                  <Space size={4} wrap>
                    {agents.map((a) => {
                      const on = !!m.targets?.[a.id];
                      return (
                        <Tag.CheckableTag
                          key={a.id}
                          checked={on}
                          onChange={() => run(() => api.toggleMcpTarget(m.id, a.id))}
                          style={on ? { background: "#1677ff", color: "#fff" } : undefined}
                        >
                          {on ? "✓ " : ""}{a.name}
                        </Tag.CheckableTag>
                      );
                    })}
                  </Space>

                  <Space>
                    <Button size="small" onClick={() => openEdit(m)}>编辑</Button>
                    <Popconfirm title={`删除 MCP「${m.name}」？`} okText="删除" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={() => run(() => api.deleteMcp(m.id))}>
                      <Button size="small" danger>删除</Button>
                    </Popconfirm>
                  </Space>
                </Flex>
              </Card>
            );
          }}
        />
      )}

      <Modal open={open} title={editing ? "编辑 MCP" : "添加 MCP"} onCancel={() => setOpen(false)} onOk={save} okText="保存" cancelText="取消" width={520}>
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
  );
}




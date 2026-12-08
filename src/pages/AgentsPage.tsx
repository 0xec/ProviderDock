import { useMemo, useRef, useState } from "react";
import {
  Button,
  Card,
  Checkbox,
  Divider,
  Dropdown,
  Empty,
  Flex,
  List,
  Modal,
  Segmented,
  Space,
  Switch,
  Tag,
  Tooltip,
  Typography,
} from "antd";
import {
  StarFilled,
  StarOutlined,
  CloseOutlined,
  CheckOutlined,
  HolderOutlined,
  ArrowUpOutlined,
  ArrowDownOutlined,
} from "@ant-design/icons";
import { useApp, useQuotaView } from "../store";
import { BrandAvatar } from "../ui";
import { api, type Subscription } from "../api";

const { Text, Title } = Typography;

export default function AgentsPage({
  onOpenPool,
  onOpenMcp,
}: {
  onOpenPool: () => void;
  onOpenMcp: () => void;
}) {
  const { agents, subscriptions, mcpServers, selectedAgentId, setSelectedAgentId, run } = useApp();
  const [preview, setPreview] = useState<string | null>(null);
  const [showPreview, setShowPreview] = useState(false);
  // Enabled-model ordering is the gateway's routing priority, so the list is
  // reorderable by drag; indices are tracked here to avoid a DnD dependency.
  const dragFrom = useRef(-1);
  const dragOver = useRef(-1);

  const sorted = useMemo(
    () => [...agents].sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase())),
    [agents]
  );
  const agent = agents.find((a) => a.id === selectedAgentId) ?? agents[0];
  const enabled = agent?.enabled ?? false;

  const boundFor = (subId: string) =>
    agent?.bindings.filter((b) => b.subId === subId).map((b) => b.modelId) ?? [];

  const openPreview = async () => {
    if (!agent) return;
    setPreview(await api.previewAgentConfig(agent.id));
    setShowPreview(true);
  };

  return (
    <Flex style={{ height: "100%", width: "100%" }}>
      <Card
        variant="borderless"
        style={{ width: 260, height: "100%", borderRadius: 0, overflow: "auto" }}
        styles={{ body: { padding: 8 } }}
        title={`已安装 Agent (${agents.length})`}
        extra={<Text type="secondary" style={{ fontSize: 12 }}>多模型模式</Text>}
      >
        <List
          dataSource={sorted}
          renderItem={(a) => (
            <List.Item
              onClick={() => setSelectedAgentId(a.id)}
              style={{
                cursor: "pointer",
                padding: "8px 10px",
                borderRadius: 8,
                background: a.id === agent?.id ? "rgba(22,119,255,0.12)" : undefined,
              }}
            >
              <List.Item.Meta
                avatar={<BrandAvatar name={a.id} glyph={a.glyph} color="currentColor" size={32} />}
                title={a.name}
                description={a.enabled ? `已启用 ${a.bindingCount} 个模型` : "未启用 · 默认配置"}
              />
            </List.Item>
          )}
        />
      </Card>

      <Flex vertical gap={16} style={{ flex: 1, overflow: "auto", padding: 16, minWidth: 0 }}>
        {!agent ? (
          <Empty />
        ) : (
          <>
            <Card>
              <Flex align="center" gap={12} wrap>
                <BrandAvatar name={agent.id} glyph={agent.glyph} color="currentColor" size={44} />
                <Flex vertical flex={1} style={{ minWidth: 200 }}>
                  <Space>
                    <Title level={5} style={{ margin: 0 }}>{agent.name}</Title>
                    <Tag color={enabled ? "success" : "default"}>
                      {enabled ? `已启用 ${agent.bindingCount} 个模型` : "已恢复默认配置"}
                    </Tag>
                  </Space>
                  <Tooltip title={agent.configPath}>
                    <Text type="secondary" ellipsis style={{ fontSize: 12, maxWidth: 520 }}>
                      {agent.configPath}
                    </Text>
                  </Tooltip>
                </Flex>
                <Space>
                  <Text type="secondary">{enabled ? "已启用" : "未启用"}</Text>
                  <Switch checked={enabled} onChange={() => run(() => api.toggleAgentEnabled(agent.id))} />
                </Space>
              </Flex>

              <Divider style={{ margin: "12px 0" }} />

              <Flex align="center" gap={12} wrap>
                <Segmented
                  disabled={!enabled}
                  value={agent.routeMode === "proxy" ? "proxy" : "direct"}
                  onChange={(v) => run(() => api.setAgentRouteMode(agent.id, String(v)))}
                  options={[
                    { label: "直写配置", value: "direct" },
                    { label: "本地路由", value: "proxy" },
                  ]}
                />
                <Text type={agent.routeMode === "proxy" && enabled ? undefined : "secondary"} style={{ flex: 1 }} ellipsis>
                  {!enabled
                    ? "已还原默认配置，开启开关即可接管"
                    : agent.routeMode === "proxy"
                    ? "本地网关 · 自动分流 + 精确统计"
                    : "直连服务商真实端点"}
                </Text>
                <Button disabled={!enabled} onClick={openPreview}>预览文件</Button>
              </Flex>
            </Card>

            <Card
              title="已启用模型"
              extra={
                <Text type="secondary" style={{ fontSize: 12 }}>
                  点击 ★ 设为默认，点 × 移除，修改实时写入配置
                </Text>
              }
            >
              {agent.bindings.length === 0 ? (
                <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="尚未启用任何模型" />
              ) : (
                <List
                  dataSource={agent.bindings}
                  renderItem={(b, index) => (
                    <List.Item
                      draggable
                      onDragStart={(e) => {
                        e.dataTransfer.effectAllowed = "move";
                        dragFrom.current = index;
                        dragOver.current = index;
                        (e.currentTarget as HTMLElement).style.opacity = "0.4";
                      }}
                      onDragEnd={(e) => {
                        (e.currentTarget as HTMLElement).style.opacity = "1";
                      }}
                      onDragEnter={() => {
                        dragOver.current = index;
                      }}
                      onDragOver={(e) => e.preventDefault()}
                      onDrop={(e) => {
                        e.preventDefault();
                        const from = dragFrom.current;
                        const to = dragOver.current;
                        if (from >= 0 && to >= 0 && from !== to) {
                          run(() => api.moveModelBinding(agent.id, from, to));
                        }
                        dragFrom.current = -1;
                        dragOver.current = -1;
                      }}
                      style={{ cursor: "grab" }}
                      actions={[
                        <Tooltip title="上移（提高路由优先级）" key="up">
                          <Button
                            type="text"
                            size="small"
                            icon={<ArrowUpOutlined />}
                            disabled={index === 0}
                            onClick={() => run(() => api.moveModelBinding(agent.id, index, index - 1))}
                          />
                        </Tooltip>,
                        <Tooltip title="下移" key="down">
                          <Button
                            type="text"
                            size="small"
                            icon={<ArrowDownOutlined />}
                            disabled={index === agent.bindings.length - 1}
                            onClick={() => run(() => api.moveModelBinding(agent.id, index, index + 1))}
                          />
                        </Tooltip>,
                        <Tooltip title={b.isDefault ? "默认模型" : "设为默认"} key="star">
                          <Button
                            type="text"
                            icon={b.isDefault ? <StarFilled style={{ color: "#faad14" }} /> : <StarOutlined />}
                            onClick={() => run(() => api.setDefaultModel(agent.id, b.subId, b.modelId))}
                          />
                        </Tooltip>,
                        <Button
                          key="rm"
                          type="text"
                          danger
                          icon={<CloseOutlined />}
                          onClick={() => run(() => api.toggleModelBinding(agent.id, b.subId, b.modelId))}
                        />,
                      ]}
                    >
                      <Space>
                        <HolderOutlined style={{ color: "rgba(128,128,128,0.7)" }} />
                        <Tag>{b.subName}</Tag>
                        <Text code>{b.modelId}</Text>
                        {b.isDefault && <Tag color="gold">默认</Tag>}
                      </Space>
                    </List.Item>
                  )}
                />
              )}
            </Card>

            <Card
              title="从订阅池多选模型"
              extra={<Button type="link" onClick={onOpenPool}>管理订阅池</Button>}
            >
              {subscriptions.length === 0 ? (
                <Flex align="center" justify="space-between">
                  <Text type="secondary">订阅池暂无可用订阅，请先前往「订阅池」添加账号与模型</Text>
                  <Button type="primary" onClick={onOpenPool}>前往订阅池</Button>
                </Flex>
              ) : (
                <Flex vertical gap={8}>
                  {subscriptions.map((s) => (
                    <SubRow
                      key={s.id}
                      sub={s}
                      bound={boundFor(s.id)}
                      disabled={!enabled}
                      onToggle={(mid) => run(() => api.toggleModelBinding(agent.id, s.id, mid))}
                      onToggleAll={() => run(() => api.toggleAllModelsForSub(agent.id, s.id))}
                    />
                  ))}
                </Flex>
              )}
            </Card>

            <Card
              title="MCP 服务器"
              extra={<Button type="link" onClick={onOpenMcp}>管理 MCP</Button>}
            >
              {mcpServers.length === 0 ? (
                <Flex align="center" justify="space-between">
                  <Text type="secondary">暂未添加 MCP 服务器，请先前往「MCP」页面添加</Text>
                  <Button type="primary" onClick={onOpenMcp}>前往 MCP</Button>
                </Flex>
              ) : (
                <Flex vertical gap={8}>
                  {mcpServers.map((m) => {
                    const on = !!m.targets?.[agent.id];
                    return (
                      <Card key={m.id} size="small" styles={{ body: { padding: 10 } }}>
                        <Flex align="center" gap={12}>
                          <Checkbox
                            checked={on}
                            disabled={!enabled}
                            onChange={() => run(() => api.toggleMcpTarget(m.id, agent.id))}
                          >
                            <Space direction="vertical" size={0}>
                              <Text strong>{m.name}</Text>
                              <Text type="secondary" code style={{ fontSize: 12 }}>{m.transport}</Text>
                            </Space>
                          </Checkbox>
                          <div style={{ flex: 1 }} />
                          {on && <Tag icon={<CheckOutlined />} color="success">已同步</Tag>}
                        </Flex>
                      </Card>
                    );
                  })}
                </Flex>
              )}
            </Card>
          </>
        )}
      </Flex>

      <Modal
        open={showPreview}
        title="配置预览"
        onCancel={() => setShowPreview(false)}
        footer={null}
        width={760}
      >
        <Typography.Paragraph>
          <pre style={{ margin: 0, whiteSpace: "pre-wrap", wordBreak: "break-all", fontFamily: "Menlo, monospace" }}>
            {preview || "（暂无内容）"}
          </pre>
        </Typography.Paragraph>
      </Modal>
    </Flex>
  );
}

function SubRow({
  sub,
  bound,
  disabled,
  onToggle,
  onToggleAll,
}: {
  sub: Subscription;
  bound: string[];
  disabled: boolean;
  onToggle: (modelId: string) => void;
  onToggleAll: () => void;
}) {
  const { display, label } = useQuotaView();
  const total = sub.models.length;
  const metrics = sub.cardMetrics ?? [];
  const firstWindow = sub.windows?.[0];

  const items = sub.models.map((m) => ({
    key: m.id,
    label: (
      <Checkbox checked={bound.includes(m.id)} onChange={() => onToggle(m.id)}>
        <Text code>{m.id}</Text>
      </Checkbox>
    ),
  }));

  return (
    <Card size="small" style={{ opacity: disabled ? 0.5 : 1 }}>
      <Flex align="center" gap={12} wrap>
        <BrandAvatar name={sub.providerId} glyph={sub.glyph} color="currentColor" size={32} />
        <Flex vertical style={{ minWidth: 160 }}>
          <Space>
            <Text strong>{sub.name}</Text>
            <Tag color={bound.length > 0 ? "processing" : "default"}>
              {bound.length > 0 ? `${bound.length}/${total}` : `${total}`} 个模型
            </Tag>
          </Space>
          <Text type="secondary" style={{ fontSize: 12 }} ellipsis>
            {sub.isWindowMode
              ? sub.protocol
              : `${sub.protocol} · 按量计费 · ${sub.refreshText}自动刷新`}
          </Text>
        </Flex>

        <Flex vertical align="flex-end" style={{ flex: 1 }}>
          <Space size={12}>
            {metrics.length > 0 ? (
              metrics.map((m, i) =>
                m.kind === "percent" && m.remainingPercent >= 0 ? (
                  <Text key={i} strong style={{ fontSize: 12 }}>
                    {m.label ? `${m.label} ` : ""}{label} {display(m.remainingPercent)}%
                  </Text>
                ) : (
                  <Text key={i} strong style={{ fontSize: 12 }}>
                    {m.label ? `${m.label} ` : ""}{m.value}
                  </Text>
                )
              )
            ) : (
              <Text type="secondary" strong style={{ fontSize: 12 }}>
                {sub.isNoQuota
                  ? "自定义接口"
                  : sub.isWindowMode
                  ? firstWindow && firstWindow.remainingPercent >= 0
                    ? `${firstWindow.label}${label} ${display(firstWindow.remainingPercent)}%`
                    : "待刷新"
                  : sub.balanceText || "待查询"}
              </Text>
            )}
          </Space>
          {!sub.isNoQuota && sub.windows?.length > 0 && (
            <Space size={8} style={{ fontSize: 12 }}>
              {sub.windows.map((w, i) => (
                <Text key={i} type="secondary">
                  {w.label} {w.remainingPercent >= 0 ? `${display(w.remainingPercent)}%` : "--"}
                </Text>
              ))}
            </Space>
          )}
        </Flex>

        <Dropdown
          trigger={["click"]}
          disabled={disabled || total === 0}
          dropdownRender={() => (
            <Card size="small" style={{ minWidth: 240, maxHeight: 320, overflow: "auto" }}>
              <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
                <Button type="link" size="small" onClick={onToggleAll}>
                  {bound.length < total ? "全选" : "取消全选"}
                </Button>
                <Text type="secondary" style={{ fontSize: 12 }}>{sub.name}</Text>
              </Flex>
              {items.length > 0 ? (
                <Flex vertical gap={6}>{items.map((it) => <div key={it.key}>{it.label}</div>)}</Flex>
              ) : (
                <Text type="secondary">无可用模型</Text>
              )}
            </Card>
          )}
        >
          <Button disabled={disabled || total === 0} type={bound.length > 0 ? "primary" : "default"} ghost={bound.length > 0}>
            {total === 0 ? "无可用模型" : bound.length > 0 ? `已选 ${bound.length} 个模型` : "选择模型"}
          </Button>
        </Dropdown>
      </Flex>
    </Card>
  );
}




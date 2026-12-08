import { useEffect, useState } from "react";
import {
  Button,
  Card,
  Checkbox,
  Col,
  Divider,
  Empty,
  Flex,
  Form,
  Input,
  InputNumber,
  List,
  Modal,
  Popconfirm,
  Progress,
  Row,
  Select,
  Space,
  Statistic,
  Tag,
  Tooltip,
  Typography,
  Descriptions,
  Alert,
  theme as antdTheme,
} from "antd";
import { PlusOutlined, ReloadOutlined, DeleteOutlined, EditOutlined, ThunderboltOutlined } from "@ant-design/icons";
import { useApp, useQuotaView } from "../store";
import { BrandAvatar } from "../ui";
import { api, type ModelSpec, type Subscription } from "../api";

const { Text, Title } = Typography;

export default function PoolPage({ sidebarOpen }: { sidebarOpen: boolean }) {
  const { subscriptions, agents, selectedSubId, setSelectedSubId, run, reload, toast } = useApp();
  const { token } = antdTheme.useToken();
  const [editorOpen, setEditorOpen] = useState(false);
  const [editSub, setEditSub] = useState<Subscription | null>(null);
  const [addModelOpen, setAddModelOpen] = useState(false);
  const [paramModel, setParamModel] = useState<ModelSpec | null>(null);

  const sub = subscriptions.find((s) => s.id === selectedSubId) ?? subscriptions[0];

  return (
    <Flex style={{ height: "100%", width: "100%" }}>
      {sidebarOpen && (
        <Card
          size="small"
          variant="borderless"
          style={{
            width: 236,
            height: "100%",
            borderRadius: 0,
            overflow: "auto",
            flex: "0 0 auto",
            borderRight: `1px solid ${token.colorBorderSecondary}`,
          }}
          styles={{ body: { padding: 6 } }}
          title={`已添加的 Plan (${subscriptions.length})`}
          extra={<Button size="small" type="primary" icon={<PlusOutlined />} onClick={() => { setEditSub(null); setEditorOpen(true); }}>添加</Button>}
        >
          {subscriptions.length === 0 ? (
            <Empty description="尚未添加任何模型订阅或 API Key" />
          ) : (
            <List
              size="small"
              dataSource={subscriptions}
              split={false}
              renderItem={(s) => {
                const selected = s.id === sub?.id;
                return (
                  <List.Item
                    onClick={() => setSelectedSubId(s.id)}
                    style={{
                      cursor: "pointer",
                      padding: "6px 8px",
                      marginBottom: 2,
                      borderRadius: 6,
                      background: selected ? token.colorPrimary : undefined,
                    }}
                  >
                    <Flex align="center" gap={10} style={{ width: "100%", minWidth: 0 }}>
                      <BrandAvatar
                        name={s.providerId}
                        glyph={s.glyph}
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
                          {s.name}
                        </Text>
                        <Text
                          ellipsis
                          style={{
                            fontSize: 11,
                            lineHeight: "15px",
                            color: selected ? "rgba(255,255,255,0.85)" : token.colorTextSecondary,
                          }}
                        >
                          <SubSummary sub={s} />
                        </Text>
                      </Flex>
                    </Flex>
                  </List.Item>
                );
              }}
            />
          )}
        </Card>
      )}

      <Flex vertical gap={16} style={{ flex: 1, overflow: "auto", padding: 16, minWidth: 0 }}>
        {!sub ? (
          <Card>
            <Empty description="尚未添加任何模型订阅或 API Key">
              <Button type="primary" icon={<PlusOutlined />} onClick={() => { setEditSub(null); setEditorOpen(true); }}>
                添加模型 Plan Token
              </Button>
            </Empty>
          </Card>
        ) : (
          <>
            <Card>
              <Flex align="center" gap={12} wrap>
                <BrandAvatar name={sub.providerId} glyph={sub.glyph} color="currentColor" size={44} />
                <Flex vertical flex={1} style={{ minWidth: 200 }}>
                  <Space>
                    <Title level={5} style={{ margin: 0 }}>{sub.name}</Title>
                    <Tag>{sub.protocol || "OpenAI Chat"}</Tag>
                  </Space>
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    最后刷新 {sub.lastQuotaRefreshText || "—"} · 每 {sub.refreshIntervalMinutes} 分钟
                  </Text>
                </Flex>
                <Space>
                  <Button icon={<EditOutlined />} onClick={() => { setEditSub(sub); setEditorOpen(true); }}>编辑</Button>
                  <Button
                    icon={<ReloadOutlined />}
                    onClick={() => run(async () => {
                      const r = await api.refreshQuota(sub.id);
                      toast(r.toast);
                      return "";
                    })}
                  >
                    刷新
                  </Button>
                  <Popconfirm
                    title={`删除订阅「${sub.name}」？`}
                    okText="删除"
                    cancelText="取消"
                    okButtonProps={{ danger: true }}
                    onConfirm={() => run(() => api.deleteSubscription(sub.id))}
                  >
                    <Button danger icon={<DeleteOutlined />}>删除</Button>
                  </Popconfirm>
                </Space>
              </Flex>
            </Card>

            <QuotaSection sub={sub} />

            <Card title={`正在使用此订阅的 Agent (${sub.usedByAgents.length})`}>
              {sub.usedByAgents.length === 0 ? (
                <Text type="secondary">可在「Agent」页选择此订阅的模型</Text>
              ) : (
                <Space size={8}>
                  {sub.usedByAgents.map((u, i) => {
                    const ag = agents.find((a) => a.name === u.agentName);
                    return (
                      <Tooltip key={i} title={`${u.agentName}: ${u.models}`}>
                        <BrandAvatar name={ag?.id ?? ""} glyph={ag?.glyph} color="currentColor" size={36} />
                      </Tooltip>
                    );
                  })}
                </Space>
              )}
            </Card>

            <Card
              title="模型能力与参数配置"
              extra={<Button icon={<PlusOutlined />} onClick={() => setAddModelOpen(true)}>添加模型</Button>}
            >
              <Text type="secondary" style={{ fontSize: 12 }}>
                支持自定义上下文长度、最大输出 Token、多模态输入（图片/PDF/视频）与思考强度，一次配置所有 Agent 继承。
              </Text>
              <Divider style={{ margin: "12px 0" }} />
              {sub.models.length === 0 ? (
                <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="暂无模型" />
              ) : (
                <List
                  dataSource={sub.models}
                  renderItem={(m) => (
                    <List.Item
                      actions={[
                        <Button key="param" size="small" onClick={() => setParamModel(m)}>参数</Button>,
                        <Tooltip key="enrich" title="从 models.dev 重新匹配该模型的上下文与价格">
                          <Button
                            size="small"
                            icon={<ThunderboltOutlined />}
                            onClick={() => run(async () => (await api.enrichModel(sub.id, m.id)) || "已重新匹配 models.dev")}
                          />
                        </Tooltip>,
                        <Popconfirm
                          key="del"
                          title={`删除模型 ${m.id}？`}
                          okText="删除"
                          cancelText="取消"
                          okButtonProps={{ danger: true }}
                          onConfirm={() => run(() => api.removeModels(sub.id, [m.id]))}
                        >
                          <Button size="small" danger>删除</Button>
                        </Popconfirm>,
                      ]}
                    >
                      <Flex vertical style={{ flex: 1 }}>
                        <Text code strong>{m.id}</Text>
                        <Space size={12} style={{ fontSize: 12 }} wrap>
                          <Text type="secondary">上下文 {m.contextLimitK >= 1000 ? "1M" : `${m.contextLimitK}K`}</Text>
                          <Text type="secondary">输出 {m.maxOutputTokensK}K</Text>
                          <Tag color="green">输入 {m.inputModalities.join(", ")}</Tag>
                          <Tag color="blue">思考 {m.reasoningLevels.length ? m.reasoningLevels.join(", ") : "不支持"}</Tag>
                        </Space>
                      </Flex>
                    </List.Item>
                  )}
                />
              )}
            </Card>
          </>
        )}
      </Flex>

      <SubEditor open={editorOpen} sub={editSub} onClose={() => setEditorOpen(false)} onSaved={async (msg) => { setEditorOpen(false); toast(msg); await reload(); }} />
      {sub && (
        <AddModelModal open={addModelOpen} sub={sub} onClose={() => setAddModelOpen(false)} onDone={async (msg) => { setAddModelOpen(false); toast(msg); await reload(); }} />
      )}
      {sub && paramModel && (
        <ParamModal sub={sub} model={paramModel} onClose={() => setParamModel(null)} onDone={async (msg) => { toast(msg); await reload(); }} />
      )}
    </Flex>
  );
}

function SubSummary({ sub }: { sub: Subscription }) {
  const { display, label } = useQuotaView();
  if (sub.cardMetrics?.length) {
    const m = sub.cardMetrics[0];
    if (m.kind === "percent" && m.remainingPercent >= 0) return <>{m.label} {label} {display(m.remainingPercent)}%</>;
    if (m.value) return <>{m.value}</>;
  }
  if (sub.windows?.length && sub.windows[0].remainingPercent >= 0) {
    return <>{sub.windows[0].label} {label} {display(sub.windows[0].remainingPercent)}%</>;
  }
  return <>{sub.balanceText || "待查询"}</>;
}

function QuotaSection({ sub }: { sub: Subscription }) {
  const { display, label, remaining } = useQuotaView();
  if (sub.isNoQuota) {
    return (
      <Card>
        <Descriptions column={1} size="small">
          <Descriptions.Item label="计费模式">自定义接口（不查询额度）</Descriptions.Item>
        </Descriptions>
      </Card>
    );
  }

  const windows = sub.windows.length
    ? sub.windows
    : [
        { label: "5小时窗口", remainingPercent: -1, resetText: "配置 API Key 后点击「刷新」获取" },
        { label: "本周 / 月窗口", remainingPercent: -1, resetText: "配置 API Key 后点击「刷新」获取" },
      ];

  const color = (p: number) =>
    remaining ? (p >= 60 ? "#52c41a" : p >= 25 ? "#faad14" : "#ff4d4f") : p <= 60 ? "#52c41a" : p <= 75 ? "#faad14" : "#ff4d4f";

  return (
    <Row gutter={12}>
      {windows.map((w, i) => {
        const has = w.remainingPercent >= 0;
        const p = has ? display(w.remainingPercent) : 0;
        return (
          <Col key={i} span={8}>
            <Card size="small">
              <Flex justify="space-between">
                <Text type="secondary">{w.label}</Text>
                <Text strong style={{ color: has ? color(p) : undefined }}>
                  {has ? `${label} ${p}%` : "待刷新"}
                </Text>
              </Flex>
              <Progress percent={has ? p : 0} showInfo={false} strokeColor={has ? color(p) : undefined} status={has ? "normal" : "exception"} />
              <Text type="secondary" style={{ fontSize: 12 }}>{w.resetText || "—"}</Text>
            </Card>
          </Col>
        );
      })}
      {!sub.isWindowMode && sub.balanceText && (
        <Col span={8}>
          <Card size="small">
            <Statistic title="当前可用余额" value={sub.balanceText} />
          </Card>
        </Col>
      )}
      {sub.statusMetrics.length > 0 && (
        <Col span={24}>
          <Card size="small">
            <Flex gap={24} wrap>
              {sub.statusMetrics.map((m, i) => (
                <Flex key={i} vertical>
                  <Text type="secondary" style={{ fontSize: 12 }}>{m.label}</Text>
                  <Text strong>{m.value}</Text>
                </Flex>
              ))}
            </Flex>
          </Card>
        </Col>
      )}
    </Row>
  );
}

function SubEditor({ open, sub, onClose, onSaved }: { open: boolean; sub: Subscription | null; onClose: () => void; onSaved: (msg: string) => void }) {
  const { providers } = useApp();
  const [form] = Form.useForm();
  const subIdKey = sub?.id ?? "";

  useEffect(() => {
    if (!open) return;
    if (sub) {
      form.setFieldsValue({
        providerId: sub.providerId,
        name: sub.name,
        endpoint: sub.endpoint,
        quotaEndpoint: sub.quotaEndpoint,
        apiKey: sub.apiKey,
        teamId: sub.teamId,
        projectId: sub.projectId,
        refreshMinutes: sub.refreshIntervalMinutes,
        quotaMode: sub.quotaMode,
        protocol: undefined,
      });
    } else {
      form.resetFields();
      const prov = providers[0];
      form.setFieldsValue({
        providerId: prov?.id ?? "deepseek",
        endpoint: prov?.endpoint ?? "",
        refreshMinutes: 15,
        quotaMode: prov?.defaultQuotaMode ?? "balance",
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, subIdKey]);

  const selectedProvider = Form.useWatch("providerId", form) ?? providers[0]?.id;
  const prov = providers.find((p) => p.id === selectedProvider);

  const submit = async () => {
    const v = await form.validateFields();
    const res = await api.saveSubscription({
      subId: sub?.id ?? "",
      providerId: v.providerId,
      name: v.name ?? "",
      endpoint: v.endpoint ?? "",
      quotaEndpoint: v.quotaEndpoint ?? "",
      apiKey: v.apiKey ?? "",
      teamId: v.teamId ?? "",
      projectId: v.projectId ?? "",
      refreshMinutes: v.refreshMinutes ?? 15,
      quotaMode: v.quotaMode ?? "balance",
      protocol: v.protocol ?? "",
    });
    onSaved(res.toast);
  };

  return (
    <Modal open={open} title={sub ? "编辑订阅" : "添加模型 Plan Token"} onCancel={onClose} onOk={submit} okText="保存" cancelText="取消" width={560}>
      <Form form={form} layout="vertical" style={{ marginTop: 12 }}>
        <Form.Item name="providerId" label="模型 / 平台" rules={[{ required: true }]}>
          <Select
            options={providers.map((p) => ({ label: p.name, value: p.id }))}
            onChange={(id) => {
              const np = providers.find((p) => p.id === id);
              if (np && !sub) form.setFieldsValue({ endpoint: np.endpoint, quotaMode: np.defaultQuotaMode });
            }}
          />
        </Form.Item>
        <Form.Item name="name" label="显示名称">
          <Input placeholder={prov?.name} />
        </Form.Item>
        <Row gutter={12}>
          <Col span={12}>
            <Form.Item name="quotaMode" label="额度统计维度">
              <Select options={[
                { label: "窗口（5小时/周/月）", value: "window" },
                { label: "余额", value: "balance" },
                { label: "不查询", value: "none" },
              ]} />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item name="refreshMinutes" label="刷新频率（分钟）">
              <InputNumber min={1} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
        </Row>
        <Form.Item name="protocol" label="接口协议（留空使用默认）">
          <Select allowClear placeholder={prov?.protocols} options={[
            { label: "OpenAI Chat", value: "openai-completions" },
            { label: "OpenAI Responses", value: "openai-responses" },
            { label: "Anthropic", value: "anthropic-messages" },
          ]} />
        </Form.Item>
        <Form.Item name="apiKey" label="Token / Key">
          <Input.Password placeholder="sk-..." autoComplete="off" />
        </Form.Item>
        <Row gutter={12}>
          <Col span={12}>
            <Form.Item name="projectId" label="Project ID">
              <Input placeholder="可选，个人版留空" />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item name="teamId" label="Team ID">
              <Input placeholder="可选，团队版填写" />
            </Form.Item>
          </Col>
        </Row>
        <Form.Item name="endpoint" label="API Base URL">
          <Input placeholder={prov?.endpoint} />
        </Form.Item>
        <Form.Item name="quotaEndpoint" label="额度查询 URL">
          <Input placeholder="留空使用默认额度端点" />
        </Form.Item>
      </Form>
    </Modal>
  );
}

function AddModelModal({ open, sub, onClose, onDone }: { open: boolean; sub: Subscription; onClose: () => void; onDone: (msg: string) => void }) {
  const [remote, setRemote] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState("");
  const [custom, setCustom] = useState("");
  const [selected, setSelected] = useState<string[]>([]);

  useEffect(() => {
    if (!open) return;
    setSelected([]);
    setCustom("");
    setErr("");
    api.remoteCatalog(sub.id).then(setRemote).catch(() => {});
  }, [open, sub.id]);

  const fetchRemote = async () => {
    setLoading(true);
    setErr("");
    try {
      const r = await api.fetchRemoteModels(sub.id);
      if (!r.ok) setErr(r.error ?? "拉取失败");
      setRemote(await api.remoteCatalog(sub.id));
    } finally {
      setLoading(false);
    }
  };

  const existing = new Set(sub.models.map((m) => m.id));
  const available = remote.filter((id) => !existing.has(id));

  const add = async () => {
    const ids = [...selected];
    if (custom.trim()) ids.push(custom.trim());
    if (ids.length === 0) return onClose();
    onDone((await api.addModels(sub.id, ids)) || "已添加模型");
  };

  const toggleAll = () => {
    setSelected(selected.length === available.length ? [] : available);
  };

  return (
    <Modal open={open} title={`向「${sub.name}」添加模型`} onCancel={onClose} onOk={add} okText="添加" cancelText="取消" width={600}>
      <Space.Compact style={{ width: "100%", marginBottom: 12 }}>
        <Input placeholder="搜索远端模型或输入自定义模型 ID..." value={custom} onChange={(e) => setCustom(e.target.value)} onPressEnter={add} />
        <Button loading={loading} onClick={fetchRemote}>拉取 /models</Button>
      </Space.Compact>
      {err && <Alert type="warning" showIcon message={err} style={{ marginBottom: 12 }} />}
      {remote.length > 0 && (
        <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
          <Checkbox
            checked={available.length > 0 && selected.length === available.length}
            indeterminate={selected.length > 0 && selected.length < available.length}
            disabled={available.length === 0}
            onChange={toggleAll}
          >
            全选可添加项（{available.length}）
          </Checkbox>
          <Text type="secondary" style={{ fontSize: 12 }}>已添加的模型会显示为「已存在」</Text>
        </Flex>
      )}
      <div style={{ maxHeight: 360, overflow: "auto" }}>
        {remote.length === 0 ? (
          <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="暂无远端列表，可拉取或直接输入自定义 ID" />
        ) : (
          <Checkbox.Group value={selected} onChange={(v) => setSelected(v as string[])} style={{ width: "100%" }}>
            <Flex vertical gap={6}>
              {remote.map((id) => (
                <Checkbox key={id} value={id} disabled={existing.has(id)}>
                  <Text code>{id}</Text>
                  {existing.has(id) && <Tag style={{ marginLeft: 8 }}>已存在</Tag>}
                </Checkbox>
              ))}
            </Flex>
          </Checkbox.Group>
        )}
      </div>
      {custom.trim() && <Text type="success" style={{ fontSize: 12 }}>将添加自定义模型：{custom.trim()}</Text>}
    </Modal>
  );
}

function ParamModal({ sub, model, onClose, onDone }: { sub: Subscription; model: ModelSpec; onClose: () => void; onDone: (msg: string) => void }) {
  const [ctx, setCtx] = useState(model.contextLimitK);
  const [out, setOut] = useState(model.maxOutputTokensK);
  const [modalities, setModalities] = useState<string[]>(model.inputModalities);
  const [reasoning, setReasoning] = useState<string[]>(model.reasoningLevels);

  const save = async () => {
    let msg = await api.updateModelLimits(sub.id, model.id, ctx, out);
    for (const md of ["text", "image", "pdf", "video"]) {
      if (model.inputModalities.includes(md) !== modalities.includes(md)) {
        msg = (await api.toggleModelModality(sub.id, model.id, md)) || msg;
      }
    }
    for (const lv of ["low", "medium", "high", "xhigh", "max"]) {
      if (model.reasoningLevels.includes(lv) !== reasoning.includes(lv)) {
        msg = (await api.toggleModelReasoning(sub.id, model.id, lv)) || msg;
      }
    }
    onDone(msg || "已保存参数");
    onClose();
  };

  return (
    <Modal open title={`模型参数 · ${model.id}`} onCancel={onClose} onOk={save} okText="保存" width={520}>
      <Form layout="vertical" style={{ marginTop: 12 }}>
        <Row gutter={12}>
          <Col span={12}>
            <Form.Item label="上下文 (K)">
              <InputNumber min={1} value={ctx} onChange={(v) => setCtx(Number(v) || 200)} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item label="输出 (K)">
              <InputNumber min={1} value={out} onChange={(v) => setOut(Number(v) || 16)} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
        </Row>
        <Form.Item label="输入模态">
          <Checkbox.Group
            value={modalities}
            onChange={(v) => setModalities(v as string[])}
            options={["text", "image", "pdf", "video"]}
          />
        </Form.Item>
        <Form.Item label="思考强度">
          <Checkbox.Group
            value={reasoning}
            onChange={(v) => setReasoning(v as string[])}
            options={["low", "medium", "high", "xhigh", "max"]}
          />
        </Form.Item>
      </Form>
    </Modal>
  );
}



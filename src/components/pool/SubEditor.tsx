import { useEffect, useRef, useState } from "react";
import { Alert, Button, Flex, Form, Input, InputNumber, Modal, Segmented, Select, Switch, Typography } from "antd";
import { useSnapshot, useToast } from "../../store";
import { api, type Subscription } from "../../api";
import { MacFormRow, useMacSurface } from "./surface";

const { Text } = Typography;

function protocolLabelToOption(protocol: string | undefined, providerDefault: string | undefined): string {
  const p = (protocol || "").trim();
  if (!p || p.includes("/") || (providerDefault && p === providerDefault)) {
    return "__default__";
  }
  const low = p.toLowerCase();
  if (low === "openai chat" || low === "openai-completions") return "openai-completions";
  if (low === "openai responses" || low === "openai-responses") return "openai-responses";
  if (low === "anthropic" || low === "anthropic-messages") return "anthropic-messages";
  return "__default__";
}

export function SubEditor({ open, sub, onClose, onSaved }: { open: boolean; sub: Subscription | null; onClose: () => void; onSaved: (msg: string) => void }) {
  const { providers } = useSnapshot();
  const toast = useToast();
  const { groupStyle } = useMacSurface();
  const [form] = Form.useForm();
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; message: string } | null>(null);
  const testSeqRef = useRef(0);
  const subIdKey = sub?.id ?? "";

  useEffect(() => {
    testSeqRef.current += 1;
    if (!open) return;
    setSaving(false);
    setTesting(false);
    setTestResult(null);
    if (sub) {
      const prov = providers.find((p) => p.id === sub.providerId);
      const provDefaultProto = prov?.protocols;
      form.setFieldsValue({
        providerId: sub.providerId,
        name: sub.name,
        endpoint: sub.endpoint,
        quotaEndpoint: sub.quotaEndpoint,
        apiKey: "",
        teamId: sub.teamId,
        projectId: sub.projectId,
        refreshMinutes: sub.refreshIntervalMinutes,
        quotaMode: sub.quotaMode,
        protocol: protocolLabelToOption(sub.protocol, provDefaultProto),
        showInFloating: sub.showInFloating,
      });
    } else {
      form.resetFields();
      const prov = providers[0];
      form.setFieldsValue({
        providerId: prov?.id ?? "deepseek",
        endpoint: prov?.endpoint ?? "",
        refreshMinutes: 15,
        quotaMode: prov?.defaultQuotaMode ?? "balance",
        protocol: "__default__",
        showInFloating: true,
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, subIdKey]);

  const selectedProvider = Form.useWatch("providerId", form) ?? providers[0]?.id;
  const selectedQuotaMode = Form.useWatch("quotaMode", form) ?? "balance";
  const prov = providers.find((p) => p.id === selectedProvider);
  const modeEndpointPlaceholder =
    prov?.endpointsByMode?.[selectedQuotaMode as "window" | "balance" | "none"] || prov?.endpoint;

  const submit = async () => {
    if (saving || testing) return;
    setSaving(true);
    try {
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
        refreshMinutes: Math.min(10080, Math.max(1, Math.round(Number(v.refreshMinutes ?? 15)))),
        quotaMode: v.quotaMode ?? "balance",
        protocol: v.protocol ?? "__default__",
        showInFloating: v.showInFloating ?? true,
      });
      if (!res?.id) {
        toast(`⚠ ${res?.toast || "保存订阅失败"}`);
        return;
      }
      onSaved(res.toast);
    } catch (e: any) {
      if (e?.errorFields) return;
      toast(`⚠ 保存订阅失败: ${String(e?.message ?? e)}`);
    } finally {
      setSaving(false);
    }
  };

  const testConnection = async () => {
    if (testing || saving) return;
    const seq = ++testSeqRef.current;
    setTesting(true);
    setTestResult(null);
    try {
      const v = await form.validateFields(["providerId"]);
      const values = { ...form.getFieldsValue(), ...v };
      const res = await api.testSubscriptionConnection({
        subId: sub?.id ?? "",
        providerId: values.providerId,
        endpoint: values.endpoint ?? "",
        apiKey: values.apiKey ?? "",
        quotaMode: values.quotaMode ?? "balance",
        protocol: values.protocol ?? "__default__",
      });
      if (seq !== testSeqRef.current) return;
      setTestResult({ ok: res.ok, message: res.message });
    } catch (e: any) {
      if (seq !== testSeqRef.current) return;
      if (e?.errorFields) return;
      setTestResult({
        ok: false,
        message: `测试失败: ${String(e?.message ?? e)}`,
      });
    } finally {
      if (seq === testSeqRef.current) {
        setTesting(false);
      }
    }
  };

  return (
    <Modal
      open={open}
      title={sub ? "编辑订阅" : "添加模型 Plan Token"}
      onCancel={onClose}
      width={520}
      centered
      footer={
        <Flex justify="space-between" align="center">
          <Button onClick={() => void testConnection()} loading={testing} disabled={saving}>
            测试
          </Button>
          <Flex gap={8}>
            <Button onClick={onClose} disabled={saving || testing}>
              取消
            </Button>
            <Button type="primary" onClick={() => void submit()} loading={saving} disabled={testing}>
              保存
            </Button>
          </Flex>
        </Flex>
      }
    >
      <Form
        form={form}
        style={{ marginTop: 12 }}
        onValuesChange={() => {
          if (testResult) setTestResult(null);
        }}
      >
        <Flex vertical gap={12}>
          <div style={{ ...groupStyle, overflow: "hidden" }}>
            <MacFormRow label="模型 / 平台">
              <Form.Item name="providerId" rules={[{ required: true }]} style={{ marginBottom: 0 }}>
                <Select
                  size="small"
                  style={{ width: 220 }}
                  options={providers.map((p) => ({ label: p.name, value: p.id }))}
                  onChange={(id) => {
                    const np = providers.find((p) => p.id === id);
                    if (!np) return;
                    const mode = np.defaultQuotaMode as "window" | "balance" | "none";
                    const ep = np.endpointsByMode?.[mode] ?? np.endpoint;
                    const switched = !!sub && sub.providerId !== id;
                    form.setFieldsValue({
                      endpoint: ep,
                      quotaMode: np.defaultQuotaMode,
                      quotaEndpoint: "",
                      protocol: "__default__",
                      teamId: "",
                      projectId: "",
                      ...(switched ? { apiKey: "" } : {}),
                    });
                  }}
                />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="显示名称">
              <Form.Item name="name" style={{ marginBottom: 0 }}>
                <Input size="small" style={{ width: 220 }} placeholder={prov?.name} />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="Token / Key" last>
              <Form.Item name="apiKey" style={{ marginBottom: 0 }}>
                <Input.Password
                  size="small"
                  style={{ width: 280 }}
                  placeholder={
                    sub && selectedProvider === sub.providerId && sub.hasApiKey
                      ? `已保存 (${sub.apiKeyMask || "••••"})，留空保持不变`
                      : sub && sub.hasApiKey
                        ? "切换平台后需要重新填写 Token"
                        : "sk-..."
                  }
                  autoComplete="off"
                />
              </Form.Item>
            </MacFormRow>
          </div>

          <div style={{ ...groupStyle, overflow: "hidden" }}>
            <MacFormRow label="额度模式">
              <Form.Item name="quotaMode" style={{ marginBottom: 0 }}>
                <Segmented
                  size="small"
                  options={[
                    { label: "窗口", value: "window" },
                    { label: "余额", value: "balance" },
                    { label: "不查询", value: "none" },
                  ]}
                  onChange={(nextMode) => {
                    if (!prov?.endpointsByMode) return;
                    const cur = String(form.getFieldValue("endpoint") ?? "").trim();
                    const known = new Set(
                      [
                        "",
                        prov.endpoint,
                        prov.endpointsByMode.window,
                        prov.endpointsByMode.balance,
                        prov.endpointsByMode.none,
                      ].filter((v) => v !== undefined)
                    );
                    const nextEp = prov.endpointsByMode[nextMode as "window" | "balance" | "none"];
                    if (nextEp !== undefined && known.has(cur)) {
                      form.setFieldValue("endpoint", nextEp);
                    }
                  }}
                />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="接口协议">
              <Form.Item name="protocol" style={{ marginBottom: 0 }}>
                <Segmented
                  size="small"
                  options={[
                    { label: "默认", value: "__default__" },
                    { label: "Chat", value: "openai-completions" },
                    { label: "Responses", value: "openai-responses" },
                    { label: "Anthropic", value: "anthropic-messages" },
                  ]}
                />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="刷新频率">
              <Flex align="center" gap={6}>
                <Form.Item name="refreshMinutes" style={{ marginBottom: 0 }}>
                  <InputNumber size="small" min={1} max={10080} precision={0} style={{ width: 72 }} />
                </Form.Item>
                <Text type="secondary" style={{ fontSize: 12 }}>分钟</Text>
              </Flex>
            </MacFormRow>
            <MacFormRow label="悬浮窗显示" last>
              <Form.Item name="showInFloating" valuePropName="checked" style={{ marginBottom: 0 }}>
                <Switch size="small" />
              </Form.Item>
            </MacFormRow>
          </div>

          <div style={{ ...groupStyle, overflow: "hidden" }}>
            <MacFormRow label="API Base URL">
              <Form.Item name="endpoint" style={{ marginBottom: 0 }}>
                <Input size="small" style={{ width: 280 }} placeholder={modeEndpointPlaceholder} />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="额度查询 URL">
              <Form.Item name="quotaEndpoint" style={{ marginBottom: 0 }}>
                <Input size="small" style={{ width: 280 }} placeholder="留空使用默认额度端点" />
              </Form.Item>
            </MacFormRow>
            <MacFormRow label="Project / Team ID" last>
              <Flex gap={8} style={{ width: 280 }}>
                <Form.Item name="projectId" style={{ marginBottom: 0, flex: 1 }}>
                  <Input size="small" placeholder="Project ID (可选)" />
                </Form.Item>
                <Form.Item name="teamId" style={{ marginBottom: 0, flex: 1 }}>
                  <Input size="small" placeholder="Team ID (可选)" />
                </Form.Item>
              </Flex>
            </MacFormRow>
          </div>

          {testResult && (
            <Alert
              type={testResult.ok ? "success" : "error"}
              showIcon
              message={testResult.ok ? "测试通过" : "测试未通过"}
              description={testResult.message}
            />
          )}
        </Flex>
      </Form>
    </Modal>
  );
}

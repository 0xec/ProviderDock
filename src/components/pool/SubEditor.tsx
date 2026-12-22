import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Alert, Button, Col, Flex, Form, Input, InputNumber, Modal, Row, Segmented, Select, Space, Switch, Tooltip } from "antd";
import { CopyOutlined } from "@ant-design/icons";
import { useSnapshot, useToast } from "../../store";
import { api, type Subscription } from "../../api";
import { localizeProviderName } from "../../i18n/backendLabels";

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
  const { t } = useTranslation();
  const { providers } = useSnapshot();
  const toast = useToast();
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
    let cancelled = false;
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
      if (sub.hasApiKey) {
        void api
          .getSubscriptionApiKey(sub.id)
          .then((key) => {
            if (!cancelled && key) {
              form.setFieldValue("apiKey", key);
            }
          })
          .catch(() => {});
      }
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
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, subIdKey]);

  const selectedProvider = Form.useWatch("providerId", form) ?? providers[0]?.id;
  const selectedQuotaMode = Form.useWatch("quotaMode", form) ?? "balance";
  const currentApiKey = String(Form.useWatch("apiKey", form) ?? "");
  const prov = providers.find((p) => p.id === selectedProvider);
  const modeEndpointPlaceholder =
    prov?.endpointsByMode?.[selectedQuotaMode as "window" | "balance" | "none"] || prov?.endpoint;

  const copyApiKey = async () => {
    const val = currentApiKey.trim();
    if (!val) return;
    try {
      await navigator.clipboard.writeText(val);
      toast(t("pool.editor.apiKeyCopied"));
    } catch {
      toast(t("common.copyFailed"));
    }
  };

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
        toast(`⚠ ${res?.toast || t("pool.editor.saveFailed")}`);
        return;
      }
      onSaved(res.toast);
    } catch (e: any) {
      if (e?.errorFields) return;
      toast(`⚠ ${t("pool.editor.saveFailed")}: ${String(e?.message ?? e)}`);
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
        message: t("pool.editor.testError", { error: String(e?.message ?? e) }),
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
      title={sub ? t("pool.editor.editTitle") : t("pool.editor.addTitle")}
      onCancel={onClose}
      width={600}
      centered
      footer={
        <Flex justify="space-between" align="center">
          <Button onClick={() => void testConnection()} loading={testing} disabled={saving}>
            {t("common.test")}
          </Button>
          <Flex gap={8}>
            <Button onClick={onClose} disabled={saving || testing}>
              {t("common.cancel")}
            </Button>
            <Button type="primary" onClick={() => void submit()} loading={saving} disabled={testing}>
              {t("common.save")}
            </Button>
          </Flex>
        </Flex>
      }
    >
      <Form
        form={form}
        layout="vertical"
        style={{ marginTop: 12 }}
        onValuesChange={() => {
          if (testResult) setTestResult(null);
        }}
      >
        <Row gutter={12}>
          <Col span={12}>
            <Form.Item
              name="providerId"
              label={t("pool.editor.providerLabel")}
              rules={[{ required: true, message: t("pool.editor.providerRequired") }]}
              style={{ marginBottom: 14 }}
            >
              <Select
                options={providers.map((p) => ({
                  label: localizeProviderName(p.id, p.name, t),
                  value: p.id,
                }))}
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
          </Col>
          <Col span={12}>
            <Form.Item name="name" label={t("pool.editor.displayName")} style={{ marginBottom: 14 }}>
              <Input placeholder={prov ? localizeProviderName(prov.id, prov.name, t) : undefined} />
            </Form.Item>
          </Col>
        </Row>

        <Form.Item label={t("pool.editor.apiKeyLabel")} style={{ marginBottom: 14 }}>
          <Space.Compact style={{ width: "100%" }}>
            <Form.Item name="apiKey" noStyle>
              <Input.Password
                placeholder={
                  sub && selectedProvider === sub.providerId && sub.hasApiKey
                    ? t("pool.editor.apiKeySavedPlaceholder", { mask: sub.apiKeyMask || "••••" })
                    : sub && sub.hasApiKey
                      ? t("pool.editor.apiKeySwitchPlaceholder")
                      : "sk-..."
                }
                autoComplete="off"
                style={{ flex: 1 }}
              />
            </Form.Item>
            <Tooltip title={t("pool.editor.copyApiKey")}>
              <Button
                icon={<CopyOutlined />}
                aria-label={t("pool.editor.copyApiKey")}
                disabled={!currentApiKey.trim()}
                onClick={() => void copyApiKey()}
              />
            </Tooltip>
          </Space.Compact>
        </Form.Item>

        <Row gutter={12}>
          <Col span={8}>
            <Form.Item name="quotaMode" label={t("pool.editor.quotaMode")} style={{ marginBottom: 14 }}>
              <Segmented
                block
                options={[
                  { label: t("pool.editor.quotaWindow"), value: "window" },
                  { label: t("pool.editor.quotaBalance"), value: "balance" },
                  { label: t("pool.editor.quotaNone"), value: "none" },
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
          </Col>
          <Col span={16}>
            <Form.Item name="protocol" label={t("pool.editor.protocol")} style={{ marginBottom: 14 }}>
              <Segmented
                block
                options={[
                  { label: t("common.default"), value: "__default__" },
                  { label: "Chat", value: "openai-completions" },
                  { label: "Responses", value: "openai-responses" },
                  { label: "Anthropic", value: "anthropic-messages" },
                ]}
              />
            </Form.Item>
          </Col>
        </Row>

        <Form.Item name="endpoint" label={t("pool.editor.endpoint")} style={{ marginBottom: 14 }}>
          <Input placeholder={modeEndpointPlaceholder} />
        </Form.Item>

        <Form.Item name="quotaEndpoint" label={t("pool.editor.quotaEndpoint")} style={{ marginBottom: 14 }}>
          <Input placeholder={t("pool.editor.quotaEndpointPlaceholder")} />
        </Form.Item>

        <Row gutter={12}>
          <Col span={12}>
            <Form.Item name="projectId" label={t("pool.editor.projectId")} style={{ marginBottom: 14 }}>
              <Input placeholder={t("common.optional")} />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item name="teamId" label={t("pool.editor.teamId")} style={{ marginBottom: 14 }}>
              <Input placeholder={t("common.optional")} />
            </Form.Item>
          </Col>
        </Row>

        <Row gutter={12} align="bottom">
          <Col span={12}>
            <Form.Item name="refreshMinutes" label={t("pool.editor.refreshInterval")} style={{ marginBottom: testResult ? 14 : 0 }}>
              <InputNumber min={1} max={10080} precision={0} suffix={t("common.minutes")} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item
              name="showInFloating"
              label={t("pool.editor.showInFloating")}
              valuePropName="checked"
              style={{ marginBottom: testResult ? 14 : 0 }}
            >
              <Switch />
            </Form.Item>
          </Col>
        </Row>

        {testResult && (
          <Alert
            type={testResult.ok ? "success" : "error"}
            showIcon
            message={testResult.ok ? t("pool.editor.testPassed") : t("pool.editor.testFailed")}
            description={testResult.message}
          />
        )}
      </Form>
    </Modal>
  );
}

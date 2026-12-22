import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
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
import {
  CheckCircleOutlined,
  CheckOutlined,
  CodeOutlined,
  CopyOutlined,
  DeleteOutlined,
  EditOutlined,
  LinkOutlined,
  LoadingOutlined,
  MinusCircleOutlined,
  PlusOutlined,
} from "@ant-design/icons";
import { useMcpTests, useSnapshot, useToast, type McpTestState } from "../store";
import { api, type McpServer } from "../api";
import { Icon } from "../components/Icon";
import { Collapsible, Pill, staggerDelay, toHex } from "../components/ui";
import { cardSurface, isDarkMode } from "../theme";
import { localizeMcpDesc } from "../i18n/backendLabels";

const { Text, Title } = Typography;

function isRemoteTransport(t: string) {
  const s = (t || "").trim().toLowerCase();
  return s.startsWith("http://") || s.startsWith("https://") || s.startsWith("sse ") || s.startsWith("sse:");
}

function isSourceDesc(desc: string) {
  return desc.trim().startsWith("扫描自 ");
}

function formatTestTooltip(state: McpTestState, t: TFunction): string {
  if (state.status === "testing") {
    return t("mcp.testingTooltip");
  }
  const serverInfo = [
    state.serverName?.trim() || "",
    state.serverVersion?.trim() ? `v${state.serverVersion.trim()}` : "",
  ]
    .filter(Boolean)
    .join(" ");
  if (state.status === "ok") {
    const ms = state.latencyMs != null ? ` (${state.latencyMs}ms)` : "";
    return t("mcp.testOk", { ms, info: serverInfo ? ` · ${serverInfo}` : "" });
  }
  const ms = state.latencyMs != null ? ` (${state.latencyMs}ms)` : "";
  return t("mcp.testFail", { ms, reason: state.message || t("mcp.cannotConnect") });
}

export default function McpPage() {
  const { t } = useTranslation();
  const { token } = theme.useToken();
  const offIconColor = toHex(token.colorTextSecondary, token.colorBgBase);
  const { settings, mcpServers, agents, run, reload } = useSnapshot();
  const toast = useToast();
  const { mcpTestStates, testingAllMcp, testMcp, testAllMcp, clearMcpTest } = useMcpTests();
  const surface = cardSurface(isDarkMode(settings), !!settings.highContrast, token);
  const [editing, setEditing] = useState<McpServer | null>(null);
  const [open, setOpen] = useState(false);
  const [isRemote, setIsRemote] = useState(false);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const copyTimerRef = useRef<number | null>(null);
  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);
  // 远程 MCP 请求头：KEY:VALUE 行列表，保存时随表单一起写入
  const nextKvIdRef = useRef(1);
  const makeKvRow = (key = "", value = "") => ({ id: nextKvIdRef.current++, key, value });
  const [headerRows, setHeaderRows] = useState<{ id: number; key: string; value: string }[]>([]);
  // 本地命令环境变量：KEY:VALUE 行列表
  const [envRows, setEnvRows] = useState<{ id: number; key: string; value: string }[]>([]);
  const [form] = Form.useForm();

  const copyTransport = async (id: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedId(id);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedId((cur) => (cur === id ? null : cur));
        copyTimerRef.current = null;
      }, 1500);
    } catch {
      toast(t("mcp.copyFailed"));
    }
  };

  const openNew = () => {
    setEditing(null);
    setIsRemote(false);
    setError("");
    setHeaderRows([]);
    setEnvRows([]);
    form.resetFields();
    setOpen(true);
  };
  const openEdit = (m: McpServer) => {
    setEditing(m);
    setIsRemote(isRemoteTransport(m.transport));
    setError("");
    const rows = Object.entries(m.headers ?? {}).map(([key, value]) => makeKvRow(key, value));
    setHeaderRows(rows);
    const env = Object.entries(m.env ?? {}).map(([key, value]) => makeKvRow(key, value));
    setEnvRows(env);
    form.setFieldsValue({ name: m.name, transport: m.transport, desc: m.desc });
    setOpen(true);
  };

  // 解析 KEY:VALUE 行 → 对象；返回 null 表示存在格式错误
  const rowsToRecord = (
    rows: { key: string; value: string }[],
    caseInsensitive: boolean,
    trimValue: boolean,
  ): Record<string, string> | null => {
    const out: Record<string, string> = {};
    const seen = new Set<string>();
    for (const row of rows) {
      const key = row.key.trim();
      const value = trimValue ? row.value.trim() : row.value;
      if (!key && !row.value.trim()) continue;
      if (!key || key === "__proto__" || key === "constructor" || key === "prototype") return null;
      const cmp = caseInsensitive ? key.toLowerCase() : key;
      if (seen.has(cmp)) return null;
      seen.add(cmp);
      out[key] = value;
    }
    return out;
  };

  const save = async () => {
    if (saving) return;
    setSaving(true);
    try {
      const v = await form.validateFields();
      const name = (v.name ?? "").trim();
      const transport = (v.transport ?? "").trim();
      if (!name) {
        setError(t("mcp.errNameRequired"));
        return;
      }
      if (!transport) {
        setError(isRemote ? t("mcp.errUrlRequired") : t("mcp.errCommandRequired"));
        return;
      }
      if (isRemote && !isRemoteTransport(transport)) {
        setError(t("mcp.errRemoteScheme"));
        return;
      }
      if (!isRemote && isRemoteTransport(transport)) {
        setError(t("mcp.errLocalScheme"));
        return;
      }
      let headers: Record<string, string> | undefined;
      if (isRemote && headerRows.some((r) => r.key.trim() || r.value.trim())) {
        const parsed = rowsToRecord(headerRows, true, true);
        if (!parsed) {
          setError(t("mcp.errHeadersFormat"));
          return;
        }
        headers = parsed;
      }
      let env: Record<string, string> | undefined;
      if (!isRemote && envRows.some((r) => r.key.trim() || r.value.trim())) {
        const parsed = rowsToRecord(envRows, false, false);
        if (!parsed) {
          setError(t("mcp.errEnvFormat"));
          return;
        }
        env = parsed;
      }
      const msg = await api.saveMcp(editing?.id ?? "", name, transport, v.desc ?? "", headers, env);
      if (!msg || msg.trim().startsWith("⚠") || msg.includes("失败")) {
        setError(msg || t("mcp.errSaveFailed"));
        return;
      }
      if (editing?.id) clearMcpTest(editing.id);
      setOpen(false);
      toast(msg);
      await reload();
    } catch (e: any) {
      if (e?.errorFields) return;
      setError(t("mcp.errSaveException", { error: String(e?.message ?? e) }));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      style={{ flex: 1, minWidth: 0, height: "100%", overflow: "auto", padding: "16px 20px" }}
    >
      <Flex vertical gap={16}>
      <Flex align="center" gap={12}>
        <Flex vertical flex={1} gap={2}>
          <Title level={4} style={{ margin: 0, fontWeight: 600 }}>{t("mcp.title")}</Title>
          <Text type="secondary" style={{ fontSize: 12 }}>
            {t("mcp.subtitle")}
          </Text>
        </Flex>
        {mcpServers.length >= 2 && (
          <Button
            icon={<CheckCircleOutlined />}
            loading={testingAllMcp}
            onClick={() => void testAllMcp()}
          >
            {t("mcp.testAll")}
          </Button>
        )}
        <Button onClick={() => run(() => api.scanMcp())}>{t("mcp.scanLocal")}</Button>
        <Button type="primary" icon={<PlusOutlined />} onClick={openNew}>{t("mcp.addMcp")}</Button>
      </Flex>

      {mcpServers.length === 0 ? (
        <div
          style={{
            ...surface,
            padding: "32px 16px",
          }}
        >
          <Flex vertical align="center" gap={10}>
            <Text strong>{t("mcp.emptyTitle")}</Text>
            <Text type="secondary" style={{ fontSize: 12 }}>
              {t("mcp.emptyDesc")}
            </Text>
            <Button type="primary" icon={<PlusOutlined />} onClick={openNew} style={{ marginTop: 4 }}>
              {t("mcp.addMcp")}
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
            const trimmedDesc = (m.desc ?? "").trim();
            const sourceLabel = isSourceDesc(trimmedDesc) ? localizeMcpDesc(trimmedDesc, t) : "";
            const customDesc = sourceLabel ? "" : trimmedDesc;
            const testState = mcpTestStates[m.id];
            return (
              <div
                key={m.id}
                className="ui-list-item"
                style={{
                  padding: "14px 16px",
                  borderTop: idx > 0 ? `1px solid ${token.colorSplit}` : undefined,
                  ...staggerDelay(idx),
                }}
              >
                <Flex vertical gap={6}>
                  <Flex align="center" justify="space-between" gap={12}>
                    <Flex align="center" gap={8} wrap style={{ minWidth: 0, flex: 1 }}>
                      {testState && (
                        <Tooltip title={formatTestTooltip(testState, t)} mouseEnterDelay={0.15}>
                          <span
                            aria-label={formatTestTooltip(testState, t)}
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              justifyContent: "center",
                              flexShrink: 0,
                              cursor: "default",
                            }}
                          >
                            {testState.status === "testing" ? (
                              <LoadingOutlined
                                spin
                                style={{ fontSize: 13, color: token.colorPrimary }}
                              />
                            ) : (
                              <span
                                key={testState.status}
                                className="ui-pop-in"
                                style={{
                                  width: 8,
                                  height: 8,
                                  borderRadius: "50%",
                                  background:
                                    testState.status === "ok"
                                      ? token.colorSuccess
                                      : token.colorError,
                                  boxShadow: `0 0 0 3px ${
                                    testState.status === "ok"
                                      ? token.colorSuccessBg
                                      : token.colorErrorBg
                                  }`,
                                }}
                              />
                            )}
                          </span>
                        </Tooltip>
                      )}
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
                        {remote ? t("mcp.remoteBadge") : t("mcp.localBadge")}
                        {remote && m.headers && Object.keys(m.headers).length > 0
                          ? t("mcp.headersCount", { count: Object.keys(m.headers).length })
                          : ""}
                        {!remote && m.env && Object.keys(m.env).length > 0
                          ? t("mcp.envCount", { count: Object.keys(m.env).length })
                          : ""}
                      </span>
                      {sourceLabel && <Pill tone="accent">{sourceLabel}</Pill>}
                    </Flex>

                    <Space size={2} style={{ flexShrink: 0 }}>
                      <Button
                        type="text"
                        size="small"
                        icon={<CheckCircleOutlined />}
                        loading={testState?.status === "testing"}
                        onClick={() => void testMcp(m.id)}
                      >
                        {t("common.test")}
                      </Button>
                      <Button type="text" size="small" icon={<EditOutlined />} onClick={() => openEdit(m)}>
                        {t("common.edit")}
                      </Button>
                      <Popconfirm
                        title={t("mcp.deleteConfirmTitle", { name: m.name })}
                        okText={t("common.delete")}
                        cancelText={t("common.cancel")}
                        okButtonProps={{ danger: true }}
                        onConfirm={() => {
                          clearMcpTest(m.id);
                          return run(() => api.deleteMcp(m.id));
                        }}
                      >
                        <Button type="text" size="small" danger icon={<DeleteOutlined />}>
                          {t("common.delete")}
                        </Button>
                      </Popconfirm>
                    </Space>
                  </Flex>

                  {customDesc && (
                    <Tooltip title={customDesc} placement="topLeft" mouseEnterDelay={0.4}>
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
                        {customDesc}
                      </div>
                    </Tooltip>
                  )}

                  <Tooltip title={m.transport} placement="topLeft" mouseEnterDelay={0.4}>
                    <Input
                      readOnly
                      size="small"
                      value={m.transport}
                      aria-label={remote ? t("mcp.remoteAria") : t("mcp.localAria")}
                      prefix={
                        remote ? (
                          <LinkOutlined style={{ color: token.colorTextTertiary, fontSize: 12 }} />
                        ) : (
                          <CodeOutlined style={{ color: token.colorTextTertiary, fontSize: 12 }} />
                        )
                      }
                      suffix={
                        <Tooltip title={copiedId === m.id ? t("common.copied") : t("common.copy")}>
                          <Button
                            type="text"
                            size="small"
                            aria-label={copiedId === m.id ? t("common.copied") : t("common.copy")}
                            icon={
                              copiedId === m.id ? (
                                <CheckOutlined style={{ fontSize: 12, color: token.colorSuccess }} />
                              ) : (
                                <CopyOutlined style={{ fontSize: 12, color: token.colorTextTertiary }} />
                              )
                            }
                            onClick={() => void copyTransport(m.id, m.transport)}
                            style={{ width: 22, height: 22, minWidth: 22, padding: 0 }}
                          />
                        </Tooltip>
                      }
                      styles={{
                        input: {
                          fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
                          fontSize: 12,
                          color: token.colorText,
                        },
                      }}
                      style={{
                        background: isDarkMode(settings)
                          ? "rgba(255, 255, 255, 0.035)"
                          : token.colorFillQuaternary,
                        borderColor: token.colorBorderSecondary,
                        borderRadius: 6,
                        paddingBlock: 3,
                        paddingInline: 9,
                      }}
                    />
                  </Tooltip>

                  {agents.length > 0 && (
                    <Flex align="center" gap={6} wrap style={{ marginTop: 4 }}>
                      {agents.map((a) => {
                        const on = !!m.targets?.[a.id];
                        return (
                          <Tooltip
                            key={a.id}
                            title={on ? t("mcp.syncedTooltip", { name: a.name }) : t("mcp.unsyncedTooltip", { name: a.name })}
                            mouseEnterDelay={0.15}
                          >
                            <button
                              type="button"
                              aria-label={a.name}
                              className="ui-toggle-chip"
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

      <Modal open={open} title={editing ? t("mcp.modalEditTitle") : t("mcp.modalAddTitle")} onCancel={() => setOpen(false)} onOk={save} confirmLoading={saving} okText={t("common.save")} cancelText={t("common.cancel")} width={520}>
        <Form form={form} layout="vertical" style={{ marginTop: 12 }}>
          <Form.Item label={t("mcp.serviceType")}>
            <Segmented
              value={isRemote ? "remote" : "local"}
              onChange={(v) => {
                setIsRemote(v === "remote");
                setError("");
              }}
              options={[{ label: t("mcp.localBadge"), value: "local" }, { label: t("mcp.remoteBadge"), value: "remote" }]}
            />
          </Form.Item>
          <Form.Item name="name" label={t("mcp.nameLabel")} rules={[{ required: true, message: t("mcp.nameRequired") }]}>
            <Input placeholder={t("mcp.namePlaceholder")} onChange={() => setError("")} />
          </Form.Item>
          <Form.Item
            name="transport"
            label={isRemote ? t("mcp.urlLabel") : t("mcp.commandLabel")}
            rules={[{ required: true, message: isRemote ? t("mcp.urlRequired") : t("mcp.commandRequired") }]}
          >
            <Input
              placeholder={isRemote ? "https://mcp.example.com/mcp" : "npx -y @modelcontextprotocol/server-filesystem /path"}
              onChange={() => setError("")}
            />
          </Form.Item>
          <Form.Item name="desc" label={t("mcp.descLabel")}>
            <Input placeholder={t("mcp.descPlaceholder")} />
          </Form.Item>
          <Collapsible open={!isRemote}>
            <Form.Item
              label={t("mcp.envLabel")}
              extra={t("mcp.envExtra")}
              style={{ marginBottom: 12 }}
            >
              <Flex vertical gap={8}>
                {envRows.map((row, index) => (
                  <Flex key={row.id} align="center" gap={8}>
                    <Input
                      value={row.key}
                      onChange={(e) =>
                        setEnvRows((prev) =>
                          prev.map((r, i) => (i === index ? { ...r, key: e.target.value } : r)),
                        )
                      }
                      placeholder="KEY"
                      spellCheck={false}
                      style={{ flex: 1, minWidth: 0 }}
                    />
                    <Text type="secondary" style={{ flexShrink: 0 }}>:</Text>
                    <Input
                      value={row.value}
                      onChange={(e) =>
                        setEnvRows((prev) =>
                          prev.map((r, i) => (i === index ? { ...r, value: e.target.value } : r)),
                        )
                      }
                      placeholder="VALUE"
                      spellCheck={false}
                      style={{ flex: 2, minWidth: 0 }}
                    />
                    <Button
                      type="text"
                      danger
                      icon={<MinusCircleOutlined />}
                      aria-label={t("mcp.deleteEnvAria")}
                      onClick={() => setEnvRows((prev) => prev.filter((_, i) => i !== index))}
                    />
                  </Flex>
                ))}
                <Button
                  type="dashed"
                  size="small"
                  icon={<PlusOutlined />}
                  onClick={() => setEnvRows((prev) => [...prev, makeKvRow()])}
                >
                  {t("mcp.addEnv")}
                </Button>
              </Flex>
            </Form.Item>
          </Collapsible>
          <Collapsible open={isRemote}>
            <Form.Item
              label={t("mcp.headersLabel")}
              extra={t("mcp.headersExtra")}
              style={{ marginBottom: 12 }}
            >
              <Flex vertical gap={8}>
                {headerRows.map((row, index) => (
                  <Flex key={row.id} align="center" gap={8}>
                    <Input
                      value={row.key}
                      onChange={(e) =>
                        setHeaderRows((prev) =>
                          prev.map((r, i) => (i === index ? { ...r, key: e.target.value } : r)),
                        )
                      }
                      placeholder="KEY"
                      spellCheck={false}
                      style={{ flex: 1, minWidth: 0 }}
                    />
                    <Text type="secondary" style={{ flexShrink: 0 }}>:</Text>
                    <Input
                      value={row.value}
                      onChange={(e) =>
                        setHeaderRows((prev) =>
                          prev.map((r, i) => (i === index ? { ...r, value: e.target.value } : r)),
                        )
                      }
                      placeholder="VALUE"
                      spellCheck={false}
                      style={{ flex: 2, minWidth: 0 }}
                    />
                    <Button
                      type="text"
                      danger
                      icon={<MinusCircleOutlined />}
                      aria-label={t("mcp.deleteHeaderAria")}
                      onClick={() => setHeaderRows((prev) => prev.filter((_, i) => i !== index))}
                    />
                  </Flex>
                ))}
                <Button
                  type="dashed"
                  size="small"
                  icon={<PlusOutlined />}
                  onClick={() => setHeaderRows((prev) => [...prev, makeKvRow()])}
                >
                  {t("mcp.addHeader")}
                </Button>
              </Flex>
            </Form.Item>
          </Collapsible>
          {error && <Alert type="error" showIcon message={error} />}
        </Form>
      </Modal>
      </Flex>
    </div>
  );
}




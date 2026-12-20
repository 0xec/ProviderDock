import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Alert,
  Button,
  Flex,
  Input,
  InputNumber,
  Popconfirm,
  Select,
  Space,
  Switch,
  Tag,
  Typography,
  theme,
} from "antd";
import {
  CloudDownloadOutlined,
  CloudUploadOutlined,
  DeleteOutlined,
  FolderOpenOutlined,
  LinkOutlined,
  SaveOutlined,
} from "@ant-design/icons";
import {
  api,
  type CloudSyncConfigInput,
  type CloudSyncProvider,
  type CloudSyncState,
} from "../api";
import { useSnapshot, useToast } from "../store";
import { SurfaceCard } from "./ui";

const { Text, Title } = Typography;

type FormDraft = {
  provider: CloudSyncProvider;
  enabled: boolean;
  autoSync: boolean;
  syncIntervalSeconds: number | null;
  profile: string;
  encryptionKey: string;
  clearEncryptionKey: boolean;
  region: string;
  bucket: string;
  accessKeyId: string;
  secretAccessKey: string;
  endpoint: string;
  rootDir: string;
};

const DEFAULT_DRAFT: FormDraft = {
  provider: "s3",
  enabled: false,
  autoSync: false,
  syncIntervalSeconds: 1800,
  profile: "default",
  encryptionKey: "",
  clearEncryptionKey: false,
  region: "",
  bucket: "",
  accessKeyId: "",
  secretAccessKey: "",
  endpoint: "",
  rootDir: "providerdock-sync",
};

function draftFromState(state: CloudSyncState): FormDraft {
  return {
    provider: state.config.provider,
    enabled: state.config.enabled,
    autoSync: state.config.autoSync,
    syncIntervalSeconds: state.config.syncIntervalSeconds ?? 1800,
    profile: state.config.profile || "default",
    encryptionKey: "",
    clearEncryptionKey: false,
    region: state.config.s3.region || "",
    bucket: state.config.s3.bucket || "",
    accessKeyId: state.config.s3.accessKeyId || "",
    secretAccessKey: "",
    endpoint: state.config.s3.endpoint || "",
    rootDir: state.config.s3.rootDir || "providerdock-sync",
  };
}

function formatIntervalHint(seconds: number | null): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 30) {
    return "最低 30 秒";
  }
  if (seconds % 3600 === 0) {
    return `每 ${seconds / 3600} 小时`;
  }
  if (seconds % 60 === 0) {
    return `每 ${seconds / 60} 分钟`;
  }
  const mins = Math.floor(seconds / 60);
  const rem = seconds % 60;
  return mins > 0 ? `每 ${mins} 分 ${rem} 秒` : `每 ${seconds} 秒`;
}

function FormRow({
  label,
  hint,
  align = "center",
  children,
}: {
  label: string;
  hint?: ReactNode;
  align?: "center" | "start";
  children: ReactNode;
}) {
  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "minmax(148px, 190px) minmax(0, 1fr)",
        gap: 16,
        alignItems: align,
        padding: "8px 0",
      }}
    >
      <Flex vertical gap={2} style={{ minWidth: 0 }}>
        <Text>{label}</Text>
        {hint && (
          <Text type="secondary" style={{ fontSize: 12, lineHeight: 1.4 }}>
            {hint}
          </Text>
        )}
      </Flex>
      <div style={{ minWidth: 0 }}>{children}</div>
    </div>
  );
}

export default function CloudSyncSection() {
  const { reload } = useSnapshot();
  const toast = useToast();
  const { token } = theme.useToken();
  const [serverState, setServerState] = useState<CloudSyncState | null>(null);
  const [draft, setDraft] = useState<FormDraft>(DEFAULT_DRAFT);
  const [dirty, setDirty] = useState(false);
  const dirtyRef = useRef(false);
  dirtyRef.current = dirty;

  const [testing, setTesting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [downloading, setDownloading] = useState(false);

  const loadSeqRef = useRef(0);
  const disposedRef = useRef(false);

  const loadState = useCallback(async (forceResetDraft = false) => {
    const seq = ++loadSeqRef.current;
    try {
      const s = await api.getCloudSyncState();
      if (disposedRef.current || seq !== loadSeqRef.current) return;
      setServerState(s);
      if (forceResetDraft && !dirtyRef.current) {
        setDraft(draftFromState(s));
        setDirty(false);
      } else if (!dirtyRef.current) {
        setDraft(draftFromState(s));
        setDirty(false);
      }
    } catch (e) {
      if (!disposedRef.current && seq === loadSeqRef.current) {
        toast(`⚠ 读取云同步配置失败: ${String(e)}`);
      }
    }
  }, [toast]);

  useEffect(() => {
    disposedRef.current = false;
    void loadState(true);
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen("cloud-sync-updated", () => {
      if (!disposed) void loadState(false);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      disposedRef.current = true;
      unlisten?.();
    };
  }, [loadState]);

  const patchDraft = (patch: Partial<FormDraft>) => {
    setDraft((prev) => ({ ...prev, ...patch }));
    setDirty(true);
  };

  const buildInput = (): CloudSyncConfigInput | null => {
    const interval = draft.syncIntervalSeconds;
    if (interval === null || !Number.isInteger(interval) || interval < 30) {
      toast("⚠ 定时同步间隔需为大于等于 30 的整数（单位：秒）");
      return null;
    }
    const encKeyTrimmed = draft.encryptionKey.trim();
    const secretTrimmed = draft.secretAccessKey.trim();
    if (draft.encryptionKey.length > 0 && !encKeyTrimmed) {
      toast("⚠ 端到端加密口令不能全为空白字符");
      return null;
    }
    if (draft.secretAccessKey.length > 0 && !secretTrimmed) {
      toast("⚠ Secret Access Key 不能全为空白字符");
      return null;
    }
    return {
      provider: draft.provider,
      enabled: draft.enabled,
      autoSync: draft.autoSync,
      syncIntervalSeconds: interval,
      profile: draft.profile.trim() || "default",
      encryptionKey: encKeyTrimmed,
      clearEncryptionKey: draft.clearEncryptionKey,
      s3: {
        region: draft.region.trim(),
        bucket: draft.bucket.trim(),
        accessKeyId: draft.accessKeyId.trim(),
        secretAccessKey: secretTrimmed,
        endpoint: draft.endpoint.trim(),
        rootDir: draft.rootDir.trim() || "providerdock-sync",
      },
    };
  };

  const handleTest = async () => {
    const input = buildInput();
    if (!input) return;
    setTesting(true);
    try {
      const msg = await api.testCloudSyncConnection(input);
      toast(msg);
    } catch (e) {
      toast(`⚠ ${String(e)}`);
    } finally {
      setTesting(false);
    }
  };

  const handleSave = async () => {
    const input = buildInput();
    if (!input) return;
    setSaving(true);
    try {
      const msg = await api.saveCloudSyncConfig(input);
      toast(msg);
      await loadState(true);
    } catch (e) {
      toast(`⚠ ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const handleClear = async () => {
    setClearing(true);
    try {
      const msg = await api.clearCloudSyncConfig();
      toast(msg);
      await loadState(true);
    } catch (e) {
      toast(`⚠ ${String(e)}`);
    } finally {
      setClearing(false);
    }
  };

  const handleUpload = async () => {
    if (dirty) {
      toast("⚠ 配置有未保存修改，请先点击「保存配置」");
      return;
    }
    setUploading(true);
    try {
      const msg = await api.uploadCloudSync();
      toast(msg);
      await loadState(false);
    } catch (e) {
      toast(`⚠ ${String(e)}`);
      await loadState(false);
    } finally {
      setUploading(false);
    }
  };

  const handleDownload = async () => {
    if (dirty) {
      toast("⚠ 配置有未保存修改，请先点击「保存配置」");
      return;
    }
    setDownloading(true);
    try {
      const msg = await api.downloadCloudSync();
      toast(msg);
      await loadState(false);
      await reload();
    } catch (e) {
      toast(`⚠ ${String(e)}`);
      await loadState(false);
    } finally {
      setDownloading(false);
    }
  };

  const hasSavedSecret = serverState?.config.s3.hasSecretAccessKey ?? false;
  const hasSavedEncKey = serverState?.config.hasEncryptionKey ?? false;
  const icloudAvailable = serverState?.icloudAvailable ?? false;

  const icloudPreviewDir = useMemo(() => {
    const base = serverState?.icloudServiceDir || "";
    if (!base) return "";
    const prof = draft.profile.trim() || "default";
    const sep = base.includes("\\") ? "\\" : "/";
    return `${base.replace(/[\\/]+$/, "")}${sep}${prof}`;
  }, [serverState?.icloudServiceDir, draft.profile]);

  const busy =
    testing || saving || clearing || uploading || downloading || Boolean(serverState?.syncing);
  const canTransfer = Boolean(serverState?.config.enabled) && !dirty;

  const lastSyncText = serverState?.status.lastSyncAt
    ? `${serverState.status.lastSyncAt}${
        serverState.status.lastDirection === "upload"
          ? "（已上传）"
          : serverState.status.lastDirection === "download"
          ? "（已拉取）"
          : ""
      }`
    : "暂无";

  return (
    <SurfaceCard
      size="small"
      style={{ marginTop: 18 }}
      styles={{
        header: { padding: "12px 16px" },
        title: { whiteSpace: "normal", overflow: "visible" },
      }}
      title={
        <Flex vertical gap={4} style={{ whiteSpace: "normal", fontWeight: "normal" }}>
          <Title level={4} style={{ margin: 0, fontSize: 18, lineHeight: 1.35 }}>
            云端同步
          </Title>
          <Text type="secondary" style={{ fontSize: 12, lineHeight: 1.5 }}>
            通过 S3 兼容存储或 iCloud 跨设备备份与同步订阅池、Agent 模型与排序（不含各 Agent 本地启用开关）、MCP、Skills、外部插件及应用设置；支持端到端加密、定时自动拉取与配置变更自动上传，覆盖本地前自动保留最近一次本地回滚备份。
          </Text>
        </Flex>
      }
    >
      <FormRow label="同步方式">
        <Select<CloudSyncProvider>
          value={draft.provider}
          onChange={(v) => patchDraft({ provider: v })}
          options={[
            { value: "s3", label: "S3 兼容存储" },
            { value: "icloud", label: "iCloud" },
          ]}
          style={{ width: "100%" }}
        />
      </FormRow>
      {draft.provider === "s3" ? (
        <>
          <FormRow label="区域 (Region)">
            <Input
              value={draft.region}
              onChange={(e) => patchDraft({ region: e.target.value })}
              placeholder="如 ap-chengdu、us-east-1"
            />
          </FormRow>

          <FormRow label="存储桶 (Bucket)">
            <Input
              value={draft.bucket}
              onChange={(e) => patchDraft({ bucket: e.target.value })}
              placeholder="如 providerdock-1253774131"
            />
          </FormRow>

          <FormRow label="Access Key ID">
            <Input
              value={draft.accessKeyId}
              onChange={(e) => patchDraft({ accessKeyId: e.target.value })}
              placeholder="输入 Access Key ID"
            />
          </FormRow>

          <FormRow label="Secret Access Key">
            <Input.Password
              value={draft.secretAccessKey}
              onChange={(e) => patchDraft({ secretAccessKey: e.target.value })}
              placeholder={hasSavedSecret ? "留空则保持现有密钥" : "输入 Secret Access Key"}
            />
          </FormRow>

          <FormRow
            label="Endpoint (接入点)"
            hint="腾讯云 COS 示例: https://cos.<region>.myqcloud.com"
          >
            <Input
              value={draft.endpoint}
              onChange={(e) => patchDraft({ endpoint: e.target.value })}
              placeholder="https://cos.<region>.myqcloud.com 或自定义 S3 接入点"
            />
          </FormRow>

          <FormRow label="远程根目录">
            <Input
              value={draft.rootDir}
              onChange={(e) => patchDraft({ rootDir: e.target.value })}
              placeholder="providerdock-sync"
            />
          </FormRow>
        </>
      ) : (
          <>
            <FormRow label="iCloud 服务目录" align="start">
              <Flex vertical gap={8}>
                {icloudAvailable ? (
                  <Flex align="center" justify="space-between" gap={8} wrap="wrap">
                    <Space size={6} wrap>
                      <Tag color="success" style={{ marginInlineEnd: 0 }}>
                        已检测到 iCloud Drive
                      </Tag>
                      <Text code style={{ fontSize: 12, wordBreak: "break-all" }}>
                        {icloudPreviewDir}
                      </Text>
                    </Space>
                    <Button
                      size="small"
                      icon={<FolderOpenOutlined />}
                      disabled={dirty}
                      title={dirty ? "请先保存当前更改后再打开同步目录" : undefined}
                      onClick={async () => {
                        try {
                          await api.openIcloudSyncDir();
                        } catch (e) {
                          toast(`⚠ ${String(e)}`);
                        }
                      }}
                    >
                      打开目录
                    </Button>
                  </Flex>
                ) : (
                  <Alert
                    type="warning"
                    showIcon
                    title="未检测到本地 iCloud Drive 目录"
                    description="请在系统设置中登录 Apple ID 并开启「iCloud 云盘（iCloud Drive）」后使用，启用后将在其中自动创建 ProviderDock 服务目录。"
                  />
                )}
              </Flex>
            </FormRow>
          </>
        )}

        <FormRow label="同步配置名">
          <Input
            value={draft.profile}
            onChange={(e) => patchDraft({ profile: e.target.value })}
            placeholder="default"
          />
        </FormRow>

        <FormRow
          label="云数据加密密钥"
          hint="上传前加密云端同步数据；留空则以明文存储"
          align="start"
        >
          <Flex vertical gap={4}>
            <Flex gap={8} align="center">
              <Input.Password
                value={draft.encryptionKey}
                disabled={draft.clearEncryptionKey}
                onChange={(e) =>
                  patchDraft({ encryptionKey: e.target.value, clearEncryptionKey: false })
                }
                placeholder={
                  draft.clearEncryptionKey
                    ? "保存后将清除加密密钥（改为明文存储）"
                    : hasSavedEncKey
                    ? "已设置加密密钥，留空保持不变"
                    : "留空则以明文存储"
                }
                style={{ flex: 1 }}
              />
              {hasSavedEncKey && !draft.clearEncryptionKey && (
                <Button
                  size="small"
                  onClick={() => patchDraft({ encryptionKey: "", clearEncryptionKey: true })}
                >
                  清除密钥
                </Button>
              )}
              {draft.clearEncryptionKey && (
                <Button
                  size="small"
                  onClick={() => patchDraft({ clearEncryptionKey: false })}
                >
                  保留原密钥
                </Button>
              )}
            </Flex>
          </Flex>
        </FormRow>

        <FormRow
          label="定时同步间隔（秒）"
          hint="定时从云端检查并同步最新备份，默认 1800 秒（30 分钟），最低 30 秒"
        >
          <Flex align="center" gap={10}>
            <InputNumber
              min={30}
              max={86400}
              precision={0}
              value={draft.syncIntervalSeconds}
              onChange={(v) =>
                patchDraft({
                  syncIntervalSeconds: typeof v === "number" && Number.isFinite(v) ? v : null,
                })
              }
              style={{ width: 150 }}
            />
            <Text type="secondary" style={{ fontSize: 12 }}>
              {formatIntervalHint(draft.syncIntervalSeconds)}
            </Text>
          </Flex>
        </FormRow>

        <FormRow label="自动同步" hint="开启后每次配置或 Skills 变更都会自动上传到云端。">
          <Switch
            checked={draft.autoSync}
            onChange={(v) => patchDraft({ autoSync: v })}
          />
        </FormRow>

        <FormRow
          label={draft.provider === "icloud" ? "启用 iCloud 同步" : "启用 S3 同步"}
          hint="开启后可使用本地/云端覆盖同步、定时拉取和自动同步。"
        >
          <Switch
            checked={draft.enabled}
            onChange={(v) => patchDraft({ enabled: v })}
          />
        </FormRow>

        <div
          style={{
            marginTop: 10,
            paddingTop: 12,
            borderTop: `1px solid ${token.colorBorderSecondary}`,
          }}
        >
          <Flex vertical gap={4} style={{ marginBottom: 12 }}>
            <Text type="secondary" style={{ fontSize: 12 }}>
              上次同步：{lastSyncText}
              {serverState?.syncing ? " · 正在同步…" : ""}
              {dirty ? " · 有未保存配置修改" : ""}
            </Text>
            {serverState?.status.lastError && (
              <Text type="warning" style={{ fontSize: 12 }}>
                最近同步异常：{serverState.status.lastError}
              </Text>
            )}
          </Flex>

          <Flex vertical gap={10}>
            <Space wrap>
              <Button
                icon={<LinkOutlined />}
                loading={testing}
                disabled={busy && !testing}
                onClick={() => void handleTest()}
              >
                测试连接
              </Button>
              <Button
                icon={<SaveOutlined />}
                loading={saving}
                disabled={busy && !saving}
                onClick={() => void handleSave()}
              >
                保存配置
              </Button>
              <Popconfirm
                title="确认清除云同步配置？"
                description="将清空当前保存的连接信息并停止后台云同步，不会删除本地数据或云端既有文件。"
                okText="确认清除"
                cancelText="取消"
                onConfirm={() => void handleClear()}
              >
                <Button
                  icon={<DeleteOutlined />}
                  loading={clearing}
                  disabled={busy && !clearing}
                >
                  清除配置
                </Button>
              </Popconfirm>
            </Space>

            <Space wrap>
              <Popconfirm
                title="确认使用本地配置覆盖云端备份？"
                description="将用本机当前的订阅池、Agent 方案、MCP、Skills 及配置覆盖云端现有备份。"
                okText="确认覆盖"
                cancelText="取消"
                onConfirm={() => void handleUpload()}
              >
                <Button
                  type="primary"
                  icon={<CloudUploadOutlined />}
                  loading={uploading}
                  disabled={!canTransfer || (busy && !uploading)}
                >
                  本地覆盖云端配置
                </Button>
              </Popconfirm>
              <Popconfirm
                title="确认使用云端备份覆盖本地配置？"
                description="将覆盖本地订阅池、Agent 方案、MCP、Skills 与配置；覆盖前会自动在本地保留最近一次回滚备份。"
                okText="确认覆盖"
                cancelText="取消"
                onConfirm={() => void handleDownload()}
              >
                <Button
                  icon={<CloudDownloadOutlined />}
                  loading={downloading}
                  disabled={!canTransfer || (busy && !downloading)}
                >
                  云端覆盖本地配置
                </Button>
              </Popconfirm>
            </Space>
          </Flex>
        </div>
    </SurfaceCard>
  );
}

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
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

function formatIntervalHint(seconds: number | null, t: TFunction): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 30) {
    return t("cloudSync.intervalMin");
  }
  if (seconds % 3600 === 0) {
    return t("cloudSync.intervalHours", { count: seconds / 3600 });
  }
  if (seconds % 60 === 0) {
    return t("cloudSync.intervalMinutes", { count: seconds / 60 });
  }
  const mins = Math.floor(seconds / 60);
  const rem = seconds % 60;
  return mins > 0
    ? t("cloudSync.intervalMinSec", { mins, secs: rem })
    : t("cloudSync.intervalSeconds", { count: seconds });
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
  const { t } = useTranslation();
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
      if (forceResetDraft || !dirtyRef.current) {
        setDraft(draftFromState(s));
        setDirty(false);
      }
    } catch (e) {
      if (!disposedRef.current && seq === loadSeqRef.current) {
        toast(t("cloudSync.loadFailed", { error: String(e) }));
      }
    }
  }, [toast, t]);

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
      toast(t("cloudSync.intervalInvalid"));
      return null;
    }
    const encKeyTrimmed = draft.encryptionKey.trim();
    const secretTrimmed = draft.secretAccessKey.trim();
    if (draft.encryptionKey.length > 0 && !encKeyTrimmed) {
      toast(t("cloudSync.encKeyWhitespace"));
      return null;
    }
    if (draft.secretAccessKey.length > 0 && !secretTrimmed) {
      toast(t("cloudSync.secretWhitespace"));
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
      toast(t("cloudSync.dirtyWarning"));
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
      toast(t("cloudSync.dirtyWarning"));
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
          ? t("cloudSync.dirUpload")
          : serverState.status.lastDirection === "download"
          ? t("cloudSync.dirDownload")
          : ""
      }`
    : t("common.none");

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
            {t("cloudSync.title")}
          </Title>
          <Text type="secondary" style={{ fontSize: 12, lineHeight: 1.5 }}>
            {t("cloudSync.desc")}
          </Text>
        </Flex>
      }
    >
      <FormRow label={t("cloudSync.provider")}>
        <Select<CloudSyncProvider>
          value={draft.provider}
          onChange={(v) => patchDraft({ provider: v })}
          options={[
            { value: "s3", label: t("cloudSync.providerS3") },
            { value: "icloud", label: t("cloudSync.providerIcloud") },
          ]}
          style={{ width: "100%" }}
        />
      </FormRow>
      {draft.provider === "s3" ? (
        <>
          <FormRow label={t("cloudSync.region")}>
            <Input
              value={draft.region}
              onChange={(e) => patchDraft({ region: e.target.value })}
              placeholder={t("cloudSync.regionPlaceholder")}
            />
          </FormRow>

          <FormRow label={t("cloudSync.bucket")}>
            <Input
              value={draft.bucket}
              onChange={(e) => patchDraft({ bucket: e.target.value })}
              placeholder={t("cloudSync.bucketPlaceholder")}
            />
          </FormRow>

          <FormRow label="Access Key ID">
            <Input
              value={draft.accessKeyId}
              onChange={(e) => patchDraft({ accessKeyId: e.target.value })}
              placeholder={t("cloudSync.accessKeyPlaceholder")}
            />
          </FormRow>

          <FormRow label="Secret Access Key">
            <Input.Password
              value={draft.secretAccessKey}
              onChange={(e) => patchDraft({ secretAccessKey: e.target.value })}
              placeholder={hasSavedSecret ? t("cloudSync.secretSavedPlaceholder") : t("cloudSync.secretPlaceholder")}
            />
          </FormRow>

          <FormRow
            label={t("cloudSync.endpointLabel")}
            hint={t("cloudSync.endpointHint")}
          >
            <Input
              value={draft.endpoint}
              onChange={(e) => patchDraft({ endpoint: e.target.value })}
              placeholder={t("cloudSync.endpointPlaceholder")}
            />
          </FormRow>

          <FormRow label={t("cloudSync.rootDir")}>
            <Input
              value={draft.rootDir}
              onChange={(e) => patchDraft({ rootDir: e.target.value })}
              placeholder="providerdock-sync"
            />
          </FormRow>
        </>
      ) : (
          <>
            <FormRow label={t("cloudSync.icloudDir")} align="start">
              <Flex vertical gap={8}>
                {icloudAvailable ? (
                  <Flex align="center" justify="space-between" gap={8} wrap="wrap">
                    <Space size={6} wrap>
                      <Tag color="success" style={{ marginInlineEnd: 0 }}>
                        {t("cloudSync.icloudDetected")}
                      </Tag>
                      <Text code style={{ fontSize: 12, wordBreak: "break-all" }}>
                        {icloudPreviewDir}
                      </Text>
                    </Space>
                    <Button
                      size="small"
                      icon={<FolderOpenOutlined />}
                      disabled={dirty}
                      title={dirty ? t("cloudSync.openDirDirtyHint") : undefined}
                      onClick={async () => {
                        try {
                          await api.openIcloudSyncDir();
                        } catch (e) {
                          toast(`⚠ ${String(e)}`);
                        }
                      }}
                    >
                      {t("cloudSync.openDir")}
                    </Button>
                  </Flex>
                ) : (
                  <Alert
                    type="warning"
                    showIcon
                    title={t("cloudSync.icloudMissingTitle")}
                    description={t("cloudSync.icloudMissingDesc")}
                  />
                )}
              </Flex>
            </FormRow>
          </>
        )}

        <FormRow label={t("cloudSync.profile")}>
          <Input
            value={draft.profile}
            onChange={(e) => patchDraft({ profile: e.target.value })}
            placeholder="default"
          />
        </FormRow>

        <FormRow
          label={t("cloudSync.encryptionKey")}
          hint={t("cloudSync.encryptionKeyHint")}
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
                    ? t("cloudSync.encryptionKeyClearPlaceholder")
                    : hasSavedEncKey
                    ? t("cloudSync.encryptionKeySavedPlaceholder")
                    : t("cloudSync.encryptionKeyEmptyPlaceholder")
                }
                style={{ flex: 1 }}
              />
              {hasSavedEncKey && !draft.clearEncryptionKey && (
                <Button
                  size="small"
                  onClick={() => patchDraft({ encryptionKey: "", clearEncryptionKey: true })}
                >
                  {t("cloudSync.clearKey")}
                </Button>
              )}
              {draft.clearEncryptionKey && (
                <Button
                  size="small"
                  onClick={() => patchDraft({ clearEncryptionKey: false })}
                >
                  {t("cloudSync.keepKey")}
                </Button>
              )}
            </Flex>
          </Flex>
        </FormRow>

        <FormRow
          label={t("cloudSync.interval")}
          hint={t("cloudSync.intervalHint")}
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
              {formatIntervalHint(draft.syncIntervalSeconds, t)}
            </Text>
          </Flex>
        </FormRow>

        <FormRow label={t("cloudSync.autoSync")} hint={t("cloudSync.autoSyncHint")}>
          <Switch
            checked={draft.autoSync}
            onChange={(v) => patchDraft({ autoSync: v })}
          />
        </FormRow>

        <FormRow
          label={draft.provider === "icloud" ? t("cloudSync.enableIcloud") : t("cloudSync.enableS3")}
          hint={t("cloudSync.enableHint")}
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
              {t("cloudSync.lastSync", { text: lastSyncText })}
              {serverState?.syncing ? t("cloudSync.syncing") : ""}
              {dirty ? t("cloudSync.dirtyHint") : ""}
            </Text>
            {serverState?.status.lastError && (
              <Text type="warning" style={{ fontSize: 12 }}>
                {t("cloudSync.lastError", { error: serverState.status.lastError })}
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
                {t("cloudSync.testConnection")}
              </Button>
              <Button
                icon={<SaveOutlined />}
                loading={saving}
                disabled={busy && !saving}
                onClick={() => void handleSave()}
              >
                {t("cloudSync.saveConfig")}
              </Button>
              <Popconfirm
                title={t("cloudSync.clearConfigTitle")}
                description={t("cloudSync.clearConfigDesc")}
                okText={t("cloudSync.clearConfigOk")}
                cancelText={t("common.cancel")}
                onConfirm={() => void handleClear()}
              >
                <Button
                  icon={<DeleteOutlined />}
                  loading={clearing}
                  disabled={busy && !clearing}
                >
                  {t("cloudSync.clearConfig")}
                </Button>
              </Popconfirm>
            </Space>

            <Space wrap>
              <Popconfirm
                title={t("cloudSync.uploadTitle")}
                description={t("cloudSync.uploadDesc")}
                okText={t("cloudSync.overwriteOk")}
                cancelText={t("common.cancel")}
                onConfirm={() => void handleUpload()}
              >
                <Button
                  type="primary"
                  icon={<CloudUploadOutlined />}
                  loading={uploading}
                  disabled={!canTransfer || (busy && !uploading)}
                >
                  {t("cloudSync.uploadButton")}
                </Button>
              </Popconfirm>
              <Popconfirm
                title={t("cloudSync.downloadTitle")}
                description={t("cloudSync.downloadDesc")}
                okText={t("cloudSync.overwriteOk")}
                cancelText={t("common.cancel")}
                onConfirm={() => void handleDownload()}
              >
                <Button
                  icon={<CloudDownloadOutlined />}
                  loading={downloading}
                  disabled={!canTransfer || (busy && !downloading)}
                >
                  {t("cloudSync.downloadButton")}
                </Button>
              </Popconfirm>
            </Space>
          </Flex>
        </div>
    </SurfaceCard>
  );
}

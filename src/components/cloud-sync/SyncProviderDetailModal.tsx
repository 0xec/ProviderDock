import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  Alert,
  Button,
  Col,
  Flex,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Row,
  Space,
  Switch,
  Tag,
  Tooltip,
  Typography,
  theme,
} from "antd";
import {
  CloudDownloadOutlined,
  CloudOutlined,
  CloudServerOutlined,
  CloudUploadOutlined,
  DeleteOutlined,
  FolderOpenOutlined,
  QuestionCircleOutlined,
  SaveOutlined,
} from "@ant-design/icons";
import {
  api,
  type CloudSyncConfigInput,
  type CloudSyncProvider,
  type CloudSyncState,
} from "../../api";
import { useSnapshot, useToast } from "../../store";
import { isDarkMode } from "../../theme";
import { Pill } from "../ui";
import {
  draftFromServerState,
  formatIntervalHint,
  formatLastSyncDisplay,
  SYNC_PROVIDERS,
  type FormDraft,
} from "./types";

const { Text } = Typography;

type SyncProviderDetailModalProps = {
  open: boolean;
  provider: CloudSyncProvider | null;
  serverState: CloudSyncState | null;
  initialEnableDraft?: boolean;
  onClose: () => void;
  onRefreshState: (force?: boolean) => Promise<void>;
  onReloadSnapshot: () => Promise<void>;
};

function FieldBlock({
  label,
  tooltip,
  extra,
  children,
}: {
  label: string;
  tooltip?: string;
  extra?: ReactNode;
  children: ReactNode;
}) {
  const { token } = theme.useToken();
  return (
    <Flex vertical gap={6} style={{ minWidth: 0 }}>
      <Flex justify="space-between" align="center" gap={8}>
        <Flex align="center" gap={5} style={{ minWidth: 0 }}>
          <Text style={{ fontSize: 12.5, fontWeight: 500 }}>{label}</Text>
          {tooltip && (
            <Tooltip title={tooltip}>
              <QuestionCircleOutlined
                style={{ fontSize: 12, color: token.colorTextTertiary, cursor: "help" }}
              />
            </Tooltip>
          )}
        </Flex>
        {extra}
      </Flex>
      {children}
    </Flex>
  );
}

export function SyncProviderDetailModal({
  open,
  provider,
  serverState,
  initialEnableDraft = false,
  onClose,
  onRefreshState,
  onReloadSnapshot,
}: SyncProviderDetailModalProps) {
  const { t } = useTranslation();
  const { settings } = useSnapshot();
  const toast = useToast();
  const { token } = theme.useToken();
  const dark = isDarkMode(settings);

  const [draft, setDraft] = useState<FormDraft | null>(null);
  const [dirty, setDirty] = useState(false);
  const dirtyRef = useRef(false);
  dirtyRef.current = dirty;
  const sessionKeyRef = useRef<string | null>(null);

  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [downloading, setDownloading] = useState(false);

  useEffect(() => {
    if (!open || !provider || !serverState) {
      sessionKeyRef.current = null;
      return;
    }
    const nextKey = `${provider}:${initialEnableDraft ? "1" : "0"}`;
    const sessionChanged = sessionKeyRef.current !== nextKey;
    if (sessionChanged) {
      sessionKeyRef.current = nextKey;
      const base = draftFromServerState(provider, serverState);
      if (initialEnableDraft && !base.enabled) {
        setDraft({ ...base, enabled: true });
        setDirty(true);
      } else {
        setDraft(base);
        setDirty(false);
      }
      return;
    }
    if (!dirtyRef.current) {
      setDraft(draftFromServerState(provider, serverState));
      setDirty(false);
    }
  }, [open, provider, serverState, initialEnableDraft]);

  const icloudPreviewDir = useMemo(() => {
    if (!serverState || !draft || draft.provider !== "icloud") return "";
    const base = serverState.icloudServiceDir || "";
    if (!base) return "";
    const prof = draft.profile.trim() || "default";
    const sep = base.includes("\\") ? "\\" : "/";
    return `${base.replace(/[\\/]+$/, "")}${sep}${prof}`;
  }, [serverState, draft]);

  if (!provider || !serverState || !draft) {
    return null;
  }

  const meta = SYNC_PROVIDERS.find((p) => p.id === provider) ?? SYNC_PROVIDERS[0];
  const isIcloud = provider === "icloud";
  const providerTitle = isIcloud ? t("cloudSync.providerIcloud") : t("cloudSync.providerS3");
  const otherLabel = isIcloud ? t("cloudSync.providerS3") : t("cloudSync.providerIcloud");
  const providerState = isIcloud ? serverState.providers.icloud : serverState.providers.s3;
  const hasSavedSecret = serverState.providers.s3.s3.hasSecretAccessKey;
  const hasSavedEncKey = providerState.hasEncryptionKey;
  const icloudAvailable = serverState.icloudAvailable;
  const otherIsActive = serverState.enabled && serverState.activeProvider !== provider;

  const busy = saving || clearing || uploading || downloading || serverState.syncing;
  const canTransfer = providerState.enabled && !dirty;
  const lastSyncText = formatLastSyncDisplay(providerState.status, t);

  const patchDraft = (patch: Partial<FormDraft>) => {
    setDraft((prev) => (prev ? { ...prev, ...patch } : prev));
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
    if (!isIcloud && draft.secretAccessKey.length > 0 && !secretTrimmed) {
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

  const handleSave = async () => {
    const input = buildInput();
    if (!input) return;
    setSaving(true);
    try {
      const msg = await api.saveCloudSyncConfig(input);
      toast(msg);
      setDirty(false);
      await onRefreshState(true);
      onClose();
    } catch (e) {
      toast(`⚠ ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const handleClear = async () => {
    setClearing(true);
    try {
      const msg = await api.clearCloudSyncConfig(provider);
      toast(msg);
      setDirty(false);
      await onRefreshState(true);
      onClose();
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
      await onRefreshState(false);
    } catch (e) {
      toast(`⚠ ${String(e)}`);
      await onRefreshState(false);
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
      await onRefreshState(false);
      await onReloadSnapshot();
    } catch (e) {
      toast(`⚠ ${String(e)}`);
      await onRefreshState(false);
    } finally {
      setDownloading(false);
    }
  };

  const encKeyField = (
    <FieldBlock label={t("cloudSync.encryptionKey")} tooltip={t("cloudSync.encryptionKeyHint")}>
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
          autoComplete="off"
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
    </FieldBlock>
  );

  const intervalField = (
    <FieldBlock
      label={t("cloudSync.interval")}
      tooltip={t("cloudSync.intervalHint")}
      extra={
        <Text type="secondary" style={{ fontSize: 11.5, whiteSpace: "nowrap" }}>
          {formatIntervalHint(draft.syncIntervalSeconds, t)}
        </Text>
      }
    >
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
        style={{ width: "100%" }}
      />
    </FieldBlock>
  );

  return (
    <Modal
      open={open}
      onCancel={onClose}
      width={620}
      centered
      styles={{ body: { maxHeight: "78vh", overflowY: "auto", paddingTop: 12, paddingBottom: 4 } }}
      title={
        <Flex align="center" gap={10}>
          <div
            style={{
              width: 30,
              height: 30,
              borderRadius: 8,
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              background: dark ? meta.accentBgDark : meta.accentBgLight,
              color: meta.accentColor,
              fontSize: 16,
              flexShrink: 0,
            }}
          >
            {isIcloud ? <CloudOutlined /> : <CloudServerOutlined />}
          </div>
          <span>{providerTitle}</span>
          <Pill tone={providerState.enabled ? "success" : "neutral"}>
            {providerState.enabled ? t("cloudSync.statusEnabled") : t("cloudSync.statusDisabled")}
          </Pill>
        </Flex>
      }
      footer={
        <Flex
          justify="space-between"
          align="center"
          wrap="wrap"
          gap={8}
          style={{ paddingTop: 12, borderTop: `1px solid ${token.colorBorderSecondary}` }}
        >
          <Popconfirm
            title={t("cloudSync.clearProviderTitle", { provider: providerTitle })}
            description={t("cloudSync.clearProviderDesc", { provider: providerTitle })}
            okText={t("cloudSync.deleteAndDisable")}
            okButtonProps={{ danger: true }}
            cancelText={t("common.cancel")}
            onConfirm={() => void handleClear()}
          >
            <Button
              type="text"
              danger
              icon={<DeleteOutlined />}
              loading={clearing}
              disabled={busy && !clearing}
            >
              {t("cloudSync.deleteAndDisable")}
            </Button>
          </Popconfirm>
          <Space size={8}>
            <Button onClick={onClose} disabled={saving}>
              {t("common.cancel")}
            </Button>
            <Button
              type="primary"
              icon={<SaveOutlined />}
              loading={saving}
              disabled={busy && !saving}
              onClick={() => void handleSave()}
            >
              {t("cloudSync.saveAndClose")}
            </Button>
          </Space>
        </Flex>
      }
    >
      <Flex vertical gap={14}>
        {isIcloud ? (
          <>
            <FieldBlock
              label={t("cloudSync.icloudDir")}
              extra={
                icloudAvailable ? (
                  <Space size={6} align="center">
                    <Tag color="success" style={{ marginInlineEnd: 0 }}>
                      {t("cloudSync.icloudDetected")}
                    </Tag>
                    <Button
                      size="small"
                      icon={<FolderOpenOutlined />}
                      disabled={dirty}
                      title={dirty ? t("cloudSync.openDirDirtyHint") : undefined}
                      onClick={() => {
                        void api.openIcloudSyncDir().catch((e) => {
                          toast(`⚠ ${String(e)}`);
                        });
                      }}
                    >
                      {t("cloudSync.openDir")}
                    </Button>
                  </Space>
                ) : null
              }
            >
              {icloudAvailable ? (
                <div
                  style={{
                    padding: "7px 11px",
                    borderRadius: 6,
                    background: token.colorFillQuaternary,
                    border: `1px solid ${token.colorBorderSecondary}`,
                  }}
                >
                  <Text
                    ellipsis={{ tooltip: icloudPreviewDir }}
                    style={{
                      fontFamily:
                        "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
                      fontSize: 12,
                      display: "block",
                      width: "100%",
                      color: token.colorTextSecondary,
                    }}
                  >
                    {icloudPreviewDir}
                  </Text>
                </div>
              ) : (
                <Alert
                  type="warning"
                  showIcon
                  title={t("cloudSync.icloudMissingTitle")}
                  description={t("cloudSync.icloudMissingDesc")}
                />
              )}
            </FieldBlock>

            <Row gutter={12}>
              <Col span={12}>
                <FieldBlock label={t("cloudSync.profile")}>
                  <Input
                    value={draft.profile}
                    onChange={(e) => patchDraft({ profile: e.target.value })}
                    placeholder="default"
                  />
                </FieldBlock>
              </Col>
              <Col span={12}>{intervalField}</Col>
            </Row>

            {encKeyField}
          </>
        ) : (
          <>
            <Row gutter={12}>
              <Col span={12}>
                <FieldBlock label={t("cloudSync.region")}>
                  <Input
                    value={draft.region}
                    onChange={(e) => patchDraft({ region: e.target.value })}
                    placeholder={t("cloudSync.regionPlaceholder")}
                  />
                </FieldBlock>
              </Col>
              <Col span={12}>
                <FieldBlock label={t("cloudSync.bucket")}>
                  <Input
                    value={draft.bucket}
                    onChange={(e) => patchDraft({ bucket: e.target.value })}
                    placeholder={t("cloudSync.bucketPlaceholder")}
                  />
                </FieldBlock>
              </Col>
            </Row>

            <Row gutter={12}>
              <Col span={12}>
                <FieldBlock label="Access Key ID">
                  <Input
                    value={draft.accessKeyId}
                    onChange={(e) => patchDraft({ accessKeyId: e.target.value })}
                    placeholder={t("cloudSync.accessKeyPlaceholder")}
                    autoComplete="off"
                  />
                </FieldBlock>
              </Col>
              <Col span={12}>
                <FieldBlock label="Secret Access Key">
                  <Input.Password
                    value={draft.secretAccessKey}
                    onChange={(e) => patchDraft({ secretAccessKey: e.target.value })}
                    placeholder={
                      hasSavedSecret
                        ? t("cloudSync.secretSavedPlaceholder")
                        : t("cloudSync.secretPlaceholder")
                    }
                    autoComplete="off"
                  />
                </FieldBlock>
              </Col>
            </Row>

            <FieldBlock label={t("cloudSync.endpointLabel")} tooltip={t("cloudSync.endpointHint")}>
              <Input
                value={draft.endpoint}
                onChange={(e) => patchDraft({ endpoint: e.target.value })}
                placeholder={t("cloudSync.endpointPlaceholder")}
              />
            </FieldBlock>

            <Row gutter={12}>
              <Col span={12}>
                <FieldBlock label={t("cloudSync.rootDir")}>
                  <Input
                    value={draft.rootDir}
                    onChange={(e) => patchDraft({ rootDir: e.target.value })}
                    placeholder="providerdock-sync"
                  />
                </FieldBlock>
              </Col>
              <Col span={12}>
                <FieldBlock label={t("cloudSync.profile")}>
                  <Input
                    value={draft.profile}
                    onChange={(e) => patchDraft({ profile: e.target.value })}
                    placeholder="default"
                  />
                </FieldBlock>
              </Col>
            </Row>

            <Row gutter={12}>
              <Col span={14}>{encKeyField}</Col>
              <Col span={10}>{intervalField}</Col>
            </Row>
          </>
        )}

        <Flex vertical style={{ marginTop: 2 }}>
          <Flex
            vertical
            gap={6}
            style={{
              padding: "12px 0",
              borderTop: `1px solid ${token.colorBorderSecondary}`,
            }}
          >
            <Flex justify="space-between" align="center" gap={16}>
              <Flex vertical gap={2} style={{ minWidth: 0, flex: 1 }}>
                <Text style={{ fontSize: 13 }}>
                  {isIcloud ? t("cloudSync.enableIcloud") : t("cloudSync.enableS3")}
                </Text>
                <Text type="secondary" style={{ fontSize: 11.5 }}>
                  {t("cloudSync.enableHint")}
                </Text>
              </Flex>
              <Switch
                checked={draft.enabled}
                onChange={(v) => patchDraft({ enabled: v })}
              />
            </Flex>
            {draft.enabled && otherIsActive && (
              <Alert
                type="info"
                showIcon
                title={t("cloudSync.switchActiveHint", { other: otherLabel })}
                style={{ marginTop: 2 }}
              />
            )}
          </Flex>

          <Flex
            justify="space-between"
            align="center"
            gap={16}
            style={{
              padding: "12px 0",
              borderTop: `1px solid ${token.colorBorderSecondary}`,
            }}
          >
            <Flex vertical gap={2} style={{ minWidth: 0, flex: 1 }}>
              <Text style={{ fontSize: 13 }}>{t("cloudSync.autoSync")}</Text>
              <Text type="secondary" style={{ fontSize: 11.5 }}>
                {t("cloudSync.autoSyncHint")}
              </Text>
            </Flex>
            <Switch
              checked={draft.autoSync}
              onChange={(v) => patchDraft({ autoSync: v })}
            />
          </Flex>

          <Flex
            justify="space-between"
            align="center"
            wrap="wrap"
            gap={12}
            style={{
              padding: "12px 0 6px",
              borderTop: `1px solid ${token.colorBorderSecondary}`,
            }}
          >
            <Flex vertical gap={2} style={{ minWidth: 0, flex: 1 }}>
              <Text style={{ fontSize: 13 }}>{t("cloudSync.manualSyncTitle")}</Text>
              <Text type="secondary" style={{ fontSize: 11.5 }}>
                {t("cloudSync.lastSync", { text: lastSyncText })}
                {serverState.syncing && serverState.activeProvider === provider
                  ? t("cloudSync.syncing")
                  : ""}
                {dirty ? t("cloudSync.dirtyHint") : ""}
              </Text>
              {providerState.status.lastError && (
                <Text type="warning" style={{ fontSize: 11.5 }}>
                  {t("cloudSync.lastError", { error: providerState.status.lastError })}
                </Text>
              )}
            </Flex>
            <Space size={8} wrap>
              <Popconfirm
                title={t("cloudSync.uploadTitle")}
                description={t("cloudSync.uploadDesc")}
                okText={t("cloudSync.overwriteOk")}
                cancelText={t("common.cancel")}
                onConfirm={() => void handleUpload()}
              >
                <Button
                  size="small"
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
                  size="small"
                  icon={<CloudDownloadOutlined />}
                  loading={downloading}
                  disabled={!canTransfer || (busy && !downloading)}
                >
                  {t("cloudSync.downloadButton")}
                </Button>
              </Popconfirm>
            </Space>
          </Flex>
        </Flex>
      </Flex>
    </Modal>
  );
}

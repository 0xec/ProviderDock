import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { listen } from "@tauri-apps/api/event";
import { Flex, Typography } from "antd";
import { SyncOutlined } from "@ant-design/icons";
import { api, type CloudSyncProvider, type CloudSyncState } from "../api";
import { useSnapshot, useToast } from "../store";
import { Pill } from "./ui";
import { SyncProviderCard } from "./cloud-sync/SyncProviderCard";
import { SyncProviderDetailModal } from "./cloud-sync/SyncProviderDetailModal";
import { SYNC_PROVIDERS } from "./cloud-sync/types";

const { Text, Title } = Typography;

export default function CloudSyncSection() {
  const { t } = useTranslation();
  const { reload } = useSnapshot();
  const toast = useToast();

  const [serverState, setServerState] = useState<CloudSyncState | null>(null);
  const [editingProvider, setEditingProvider] = useState<CloudSyncProvider | null>(null);
  const [initialEnableDraft, setInitialEnableDraft] = useState(false);
  const [togglingProvider, setTogglingProvider] = useState<CloudSyncProvider | null>(null);

  const loadSeqRef = useRef(0);
  const disposedRef = useRef(false);

  const loadState = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    try {
      const s = await api.getCloudSyncState();
      if (disposedRef.current || seq !== loadSeqRef.current) return;
      setServerState(s);
    } catch (e) {
      if (!disposedRef.current && seq === loadSeqRef.current) {
        toast(t("cloudSync.loadFailed", { error: String(e) }));
      }
    }
  }, [toast, t]);

  useEffect(() => {
    disposedRef.current = false;
    void loadState();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen("cloud-sync-updated", () => {
      if (!disposed) void loadState();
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

  const openDetail = (provider: CloudSyncProvider, enableDraft = false) => {
    setInitialEnableDraft(enableDraft);
    setEditingProvider(provider);
  };

  const closeDetail = () => {
    setEditingProvider(null);
    setInitialEnableDraft(false);
  };

  const handleToggle = async (provider: CloudSyncProvider, nextEnabled: boolean) => {
    if (!serverState) return;
    const providerLabel =
      provider === "icloud" ? t("cloudSync.providerIcloud") : t("cloudSync.providerS3");

    if (nextEnabled) {
      if (provider === "icloud" && !serverState.icloudAvailable) {
        toast(t("cloudSync.icloudMissingTitle"));
        openDetail(provider, false);
        return;
      }
      if (provider === "s3" && !serverState.providers.s3.configured) {
        toast(t("cloudSync.configureBeforeEnable", { provider: providerLabel }));
        openDetail(provider, true);
        return;
      }
    }

    setTogglingProvider(provider);
    try {
      const msg = await api.toggleCloudSyncProvider(provider, nextEnabled);
      toast(msg);
      await loadState();
    } catch (e) {
      toast(`⚠ ${String(e)}`);
      if (nextEnabled) {
        openDetail(provider, true);
      }
    } finally {
      setTogglingProvider(null);
    }
  };

  return (
    <Flex vertical gap={12} style={{ marginTop: 6 }}>
      <Flex vertical gap={4}>
        <Flex align="center" gap={8} wrap="wrap">
          <Title level={4} style={{ margin: 0, fontSize: 18, lineHeight: 1.35 }}>
            {t("cloudSync.title")}
          </Title>
          {serverState?.syncing && (
            <Pill tone="accent">
              <SyncOutlined spin />
              {t("cloudSync.syncingBadge")}
            </Pill>
          )}
        </Flex>
        <Text type="secondary" style={{ fontSize: 12, lineHeight: 1.5 }}>
          {t("cloudSync.desc")}
        </Text>
      </Flex>

      <div className="cloud-sync-grid">
        {SYNC_PROVIDERS.map((meta) => (
          <SyncProviderCard
            key={meta.id}
            meta={meta}
            serverState={serverState}
            toggling={togglingProvider === meta.id}
            onOpenDetail={() => openDetail(meta.id, false)}
            onToggle={(nextEnabled) => void handleToggle(meta.id, nextEnabled)}
          />
        ))}
      </div>

      <SyncProviderDetailModal
        open={editingProvider !== null}
        provider={editingProvider}
        serverState={serverState}
        initialEnableDraft={initialEnableDraft}
        onClose={closeDetail}
        onRefreshState={loadState}
        onReloadSnapshot={reload}
      />
    </Flex>
  );
}

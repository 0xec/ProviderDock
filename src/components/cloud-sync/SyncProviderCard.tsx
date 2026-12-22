import type { CSSProperties, KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { Flex, Switch, Typography, theme } from "antd";
import {
  ClockCircleOutlined,
  CloudOutlined,
  CloudServerOutlined,
  LockOutlined,
  RightOutlined,
  SyncOutlined,
} from "@ant-design/icons";
import type { CloudSyncState } from "../../api";
import { useSnapshot } from "../../store";
import { isDarkMode } from "../../theme";
import { Pill, SurfaceCard } from "../ui";
import { formatLastSyncDisplay, type SyncProviderMeta } from "./types";

const { Text } = Typography;

type SyncProviderCardProps = {
  meta: SyncProviderMeta;
  serverState: CloudSyncState | null;
  toggling: boolean;
  onOpenDetail: () => void;
  onToggle: (nextEnabled: boolean) => void;
};

export function SyncProviderCard({
  meta,
  serverState,
  toggling,
  onOpenDetail,
  onToggle,
}: SyncProviderCardProps) {
  const { t } = useTranslation();
  const { settings } = useSnapshot();
  const { token } = theme.useToken();
  const dark = isDarkMode(settings);

  const isIcloud = meta.id === "icloud";
  const providerState = serverState
    ? isIcloud
      ? serverState.providers.icloud
      : serverState.providers.s3
    : null;
  const s3State = serverState?.providers.s3 ?? null;

  const enabled = Boolean(providerState?.enabled);
  const configured = Boolean(providerState?.configured);
  const unavailable = isIcloud && serverState !== null && !serverState.icloudAvailable;
  const isSyncing = Boolean(serverState?.syncing && serverState?.activeProvider === meta.id);
  const autoSync = Boolean(providerState?.autoSync);
  const hasEncKey = Boolean(providerState?.hasEncryptionKey);
  const lastError = providerState?.status.lastError ?? "";

  const displayTitle = isIcloud ? t("cloudSync.providerIcloud") : t("cloudSync.providerS3");
  const subtitle = isIcloud
    ? unavailable
      ? t("cloudSync.cardIcloudUnavailable")
      : providerState?.profile
        ? `iCloud Drive · ${providerState.profile}`
        : t("cloudSync.cardIcloudDesc")
    : configured && s3State?.s3.bucket
      ? `${s3State.s3.bucket} · ${s3State.profile}`
      : t("cloudSync.cardS3Desc");

  const statusPill = isSyncing
    ? { tone: "accent" as const, label: t("cloudSync.syncingBadge"), icon: <SyncOutlined spin /> }
    : enabled
      ? { tone: "success" as const, label: t("cloudSync.statusEnabled"), icon: null }
      : unavailable
        ? { tone: "neutral" as const, label: t("cloudSync.statusUnavailable"), icon: null }
        : !configured
          ? { tone: "neutral" as const, label: t("cloudSync.statusNotConfigured"), icon: null }
          : { tone: "neutral" as const, label: t("cloudSync.statusDisabled"), icon: null };

  const lastSyncText = formatLastSyncDisplay(providerState?.status, t);

  const cardStyle = {
    borderColor: enabled ? token.colorPrimary : undefined,
    "--cloud-sync-card-hover-border": enabled
      ? token.colorPrimary
      : token.colorPrimaryBorderHover,
    "--cloud-sync-card-focus": token.colorPrimary,
  } as CSSProperties;

  const handleCardKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onOpenDetail();
    }
  };

  return (
    <SurfaceCard
      size="small"
      className="cloud-sync-card"
      role="button"
      tabIndex={0}
      onClick={onOpenDetail}
      onKeyDown={handleCardKeyDown}
      style={cardStyle}
      styles={{ body: { padding: "14px 16px" } }}
    >
      <Flex vertical gap={12} style={{ height: "100%" }}>
        <Flex align="center" justify="space-between" gap={12}>
          <Flex align="center" gap={12} style={{ minWidth: 0, flex: 1 }}>
            <div
              style={{
                width: 38,
                height: 38,
                borderRadius: 10,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                flexShrink: 0,
                background: dark ? meta.accentBgDark : meta.accentBgLight,
                color: meta.accentColor,
                fontSize: 19,
              }}
            >
              {isIcloud ? <CloudOutlined /> : <CloudServerOutlined />}
            </div>
            <Flex vertical gap={2} style={{ minWidth: 0, flex: 1 }}>
              <Flex align="center" gap={6} style={{ minWidth: 0 }}>
                <Text strong ellipsis={{ tooltip: displayTitle }} style={{ fontSize: 14, lineHeight: 1.3 }}>
                  {displayTitle}
                </Text>
                {enabled && autoSync && <Pill tone="accent">{t("cloudSync.autoSync")}</Pill>}
                {hasEncKey && (
                  <Pill tone="neutral">
                    <LockOutlined style={{ fontSize: 10 }} />
                    {t("cloudSync.encryptedTag")}
                  </Pill>
                )}
              </Flex>
              <Text
                type="secondary"
                ellipsis={{ tooltip: subtitle }}
                style={{ fontSize: 12, lineHeight: 1.35 }}
              >
                {subtitle}
              </Text>
            </Flex>
          </Flex>
          <Flex vertical align="flex-end" gap={4} style={{ flexShrink: 0 }}>
            <span
              onClick={(e) => e.stopPropagation()}
              onKeyDown={(e) => e.stopPropagation()}
              style={{ display: "inline-flex", alignItems: "center" }}
            >
              <Switch
                size="small"
                checked={enabled}
                loading={toggling}
                disabled={!serverState || (unavailable && !enabled)}
                onChange={onToggle}
                aria-label={displayTitle}
              />
            </span>
            <Pill tone={statusPill.tone}>
              {statusPill.icon}
              {statusPill.label}
            </Pill>
          </Flex>
        </Flex>

        {lastError && (
          <Text
            type="warning"
            ellipsis={{ tooltip: lastError }}
            style={{ fontSize: 11.5, lineHeight: 1.35 }}
          >
            {lastError}
          </Text>
        )}

        <Flex
          align="center"
          justify="space-between"
          gap={8}
          style={{
            marginTop: "auto",
            paddingTop: 10,
            borderTop: `1px solid ${token.colorBorderSecondary}`,
          }}
        >
          <Flex align="center" gap={5} style={{ minWidth: 0, flex: 1 }}>
            <ClockCircleOutlined style={{ fontSize: 11.5, color: token.colorTextTertiary, flexShrink: 0 }} />
            <Text
              type="secondary"
              ellipsis={{ tooltip: lastSyncText }}
              style={{ fontSize: 11.5 }}
            >
              {lastSyncText}
            </Text>
          </Flex>
          <Flex
            align="center"
            gap={3}
            className="cloud-sync-card-action"
            style={{ fontSize: 12, color: token.colorTextSecondary, flexShrink: 0 }}
          >
            <span>{t("cloudSync.configure")}</span>
            <RightOutlined style={{ fontSize: 10 }} />
          </Flex>
        </Flex>
      </Flex>
    </SurfaceCard>
  );
}

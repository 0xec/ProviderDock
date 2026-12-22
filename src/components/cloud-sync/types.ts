import type { TFunction } from "i18next";
import type {
  CloudSyncProvider,
  CloudSyncProviderStatus,
  CloudSyncState,
} from "../../api";

export type FormDraft = {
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

export type SyncProviderMeta = {
  id: CloudSyncProvider;
  label: string;
  accentColor: string;
  accentBgLight: string;
  accentBgDark: string;
};

export const SYNC_PROVIDERS: SyncProviderMeta[] = [
  {
    id: "icloud",
    label: "iCloud",
    accentColor: "#0A84FF",
    accentBgLight: "rgba(10, 132, 255, 0.12)",
    accentBgDark: "rgba(10, 132, 255, 0.2)",
  },
  {
    id: "s3",
    label: "S3",
    accentColor: "#FF9F0A",
    accentBgLight: "rgba(255, 159, 10, 0.14)",
    accentBgDark: "rgba(255, 159, 10, 0.2)",
  },
];

export function draftFromServerState(
  provider: CloudSyncProvider,
  state: CloudSyncState,
): FormDraft {
  const s3State = state.providers.s3;
  const target = provider === "icloud" ? state.providers.icloud : s3State;
  return {
    provider,
    enabled: target.enabled,
    autoSync: target.autoSync,
    syncIntervalSeconds: target.syncIntervalSeconds ?? 1800,
    profile: target.profile || "default",
    encryptionKey: "",
    clearEncryptionKey: false,
    region: s3State.s3.region || "",
    bucket: s3State.s3.bucket || "",
    accessKeyId: s3State.s3.accessKeyId || "",
    secretAccessKey: "",
    endpoint: s3State.s3.endpoint || "",
    rootDir: s3State.s3.rootDir || "providerdock-sync",
  };
}

export function formatIntervalHint(seconds: number | null, t: TFunction): string {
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

export function formatLastSyncDisplay(
  status: CloudSyncProviderStatus | undefined,
  t: TFunction,
): string {
  if (!status?.lastSyncAt) {
    return t("cloudSync.neverSynced");
  }
  const dir =
    status.lastDirection === "upload"
      ? t("cloudSync.dirUpload")
      : status.lastDirection === "download"
        ? t("cloudSync.dirDownload")
        : "";
  return `${status.lastSyncAt}${dir}`;
}

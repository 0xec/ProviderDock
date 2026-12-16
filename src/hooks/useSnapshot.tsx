import { useCallback, useEffect, useRef, useState } from "react";
import { App as AntApp } from "antd";
import { listen } from "@tauri-apps/api/event";
import {
  api,
  FLOAT_EFFECTS,
  type Settings,
  type Snapshot,
  type UpdateInfo,
  type UsageLog,
} from "../api";

export const EMPTY_SETTINGS: Settings = {
  quotaDisplayMode: "used",
  widgetBarWidthStyle: "fullWidth",
  widgetSubOrder: [],
  widgetSubSelected: [],
  launchAtLogin: false,
  silentStart: false,
  gatewayAutoStart: false,
  gatewayPort: 18080,
  settingsCategory: 1,
  winWidgetMode: 0,
  floatOpacity: 1,
  floatVisible: true,
  floatEffect: FLOAT_EFFECTS.ACRYLIC,
  themeMode: "dark",
  lightPreset: "default",
  darkPreset: "default",
  highContrast: false,
  uiAnimations: true,
  customAccent: "",
  logDir: "",
  logFile: "",
  backupDir: "",
  centralSkillsDir: "",
  gatewayRunning: false,
  gatewayActivePort: 18080,
};

/**
 * Owns the app snapshot aggregate: one `get_snapshot` fetch, its 15s polling
 * cadence, the backend events that trigger refreshes, and the `run` wrapper
 * used by every page for mutation + toast + reload. Selection setters are
 * passed in (not owned here) so a reload can batch-correct them — the same
 * single-render batching the store has always relied on.
 */
export function useSnapshotState({
  toast,
  setSelectedAgentId,
  setSelectedSubId,
}: {
  toast: (msg: string) => void;
  setSelectedAgentId: React.Dispatch<React.SetStateAction<string | null>>;
  setSelectedSubId: React.Dispatch<React.SetStateAction<string>>;
}) {
  const { message } = AntApp.useApp();
  const [loading, setLoading] = useState(true);
  const [snap, setSnap] = useState<Snapshot>({
    agents: [],
    subscriptions: [],
    providers: [],
    mcpServers: [],
    skills: [],
    skillAgents: [],
    usageLogs: [],
    settings: EMPTY_SETTINGS,
    centralSkillsDir: "",
  });

  const reloadSeqRef = useRef(0);

  const reload = useCallback(async () => {
    const seq = ++reloadSeqRef.current;
    try {
      const s = await api.snapshot();
      if (seq < reloadSeqRef.current) return;
      setSnap(s);
      setSelectedSubId((prev) => {
        if (prev && s.subscriptions.some((x) => x.id === prev)) return prev;
        return s.subscriptions[0]?.id ?? "";
      });
      // Keep the selected agent valid as the snapshot changes; once agents have
      // loaded, auto-select the first enabled agent so a fresh launch lands on
      // real content instead of the empty state.
      setSelectedAgentId((prev) => {
        if (s.agents.length === 0) return prev;
        if (prev && s.agents.some((x) => x.id === prev)) return prev;
        const enabledAgent = [...s.agents]
          .sort(
            (a, b) =>
              Number(b.installed) - Number(a.installed) ||
              Number(b.enabled) - Number(a.enabled) ||
              a.name.toLowerCase().localeCompare(b.name.toLowerCase())
          )
          .find((x) => x.installed && x.enabled);
        return enabledAgent ? enabledAgent.id : null;
      });
    } catch (e) {
      console.error(e);
    } finally {
      if (seq >= reloadSeqRef.current) {
        setLoading(false);
      }
    }
  }, [setSelectedAgentId, setSelectedSubId]);

  const run = useCallback(
    async (fn: () => Promise<string | void>, opts?: { refresh?: boolean }) => {
      try {
        const msg = await fn();
        if (typeof msg === "string" && msg) toast(msg);
        if (opts?.refresh !== false) await reload();
      } catch (e: any) {
        message.error(String(e?.message ?? e));
      }
    },
    [reload, toast, message]
  );

  useEffect(() => {
    reload();
    const t = window.setInterval(() => reload(), 15000);
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let refreshTimer: number | undefined;
    const scheduleReload = () => {
      if (refreshTimer !== undefined) window.clearTimeout(refreshTimer);
      refreshTimer = window.setTimeout(() => {
        refreshTimer = undefined;
        reload();
      }, 150);
    };
    listen<UsageLog | null>("usage-updated", (event) => {
      const entry = event.payload;
      if (entry) {
        setSnap((prev) => {
          if (entry.id != null && prev.usageLogs.some((l) => l.id === entry.id)) {
            return prev;
          }
          return {
            ...prev,
            usageLogs: [entry, ...prev.usageLogs].slice(0, 1000),
          };
        });
      }
      scheduleReload();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    // Listen for float widget changes to update settings UI
    listen("float-widget-changed", () => {
      reload();
    })
    // Listen for update-available events from the backend
    let unlistenUpdate: (() => void) | undefined;
    listen<UpdateInfo>("update-available", (event) => {
      const info = event.payload;
      if (info?.hasUpdate) {
        message.info({
          content: (
            <span>
              发现新版本 {info.latestVersion}（当前 {info.currentVersion}）
              <a
                href={info.downloadUrl}
                target="_blank"
                rel="noreferrer"
                style={{ marginLeft: 8, fontWeight: 500 }}
              >
                前往下载 →
              </a>
            </span>
          ),
          duration: 10,
        });
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenUpdate = fn;
      })
      .catch(() => {});
    // Listen for cloud sync updates to refresh snapshot in UI
    let unlistenCloudSync: (() => void) | undefined;
    listen("cloud-sync-updated", () => {
      scheduleReload();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenCloudSync = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      window.clearInterval(t);
      if (refreshTimer !== undefined) window.clearTimeout(refreshTimer);
      unlisten?.();
      unlistenUpdate?.();
      unlistenCloudSync?.();
    };
  }, [reload]);

  return { snap, loading, reload, run };
}

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { App as AntApp } from "antd";
import { listen } from "@tauri-apps/api/event";
import {
  api,
  FLOAT_EFFECTS,
  type AgentInfo,
  type McpServer,
  type ProviderInfo,
  type Settings,
  type Skill,
  type SkillAgent,
  type Snapshot,
  type Subscription,
  type UpdateInfo,
  type UsageLog,
} from "./api";

type AppCtx = {
  loading: boolean;
  agents: AgentInfo[];
  subscriptions: Subscription[];
  providers: ProviderInfo[];
  mcpServers: McpServer[];
  skills: Skill[];
  skillAgents: SkillAgent[];
  usageLogs: UsageLog[];
  settings: Settings;
  centralSkillsDir: string;
  selectedAgentId: string | null;
  selectedSubId: string;
  setSelectedAgentId: (id: string | null) => void;
  setSelectedSubId: (id: string) => void;
  reload: () => Promise<void>;
  toast: (msg: string) => void;
  run: (fn: () => Promise<string | void>, opts?: { refresh?: boolean }) => Promise<void>;
};

const Ctx = createContext<AppCtx | null>(null);

const EMPTY_SETTINGS: Settings = {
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
  customAccent: "",
  logDir: "",
  logFile: "",
  backupDir: "",
  centralSkillsDir: "",
  gatewayRunning: false,
  gatewayActivePort: 18080,
};

export function AppProvider({ children }: { children: ReactNode }) {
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
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [selectedSubId, setSelectedSubId] = useState("");

  const toast = useCallback(
    (msg: string) => {
      if (!msg) return;
      const clean = msg.replace(/^[✓⟳★↺⚠]\s*/u, "").trim() || msg;
      if (msg.startsWith("⚠") || msg.includes("失败")) {
        message.warning(clean);
      } else {
        message.success(clean);
      }
    },
    [message]
  );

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
  }, []);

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

  const value = useMemo<AppCtx>(
    () => ({
      loading,
      agents: snap.agents,
      subscriptions: snap.subscriptions,
      providers: snap.providers,
      mcpServers: snap.mcpServers,
      skills: snap.skills,
      skillAgents: snap.skillAgents,
      usageLogs: snap.usageLogs,
      settings: snap.settings ?? EMPTY_SETTINGS,
      centralSkillsDir: snap.centralSkillsDir,
      selectedAgentId,
      selectedSubId,
      setSelectedAgentId,
      setSelectedSubId,
      reload,
      toast,
      run,
    }),
    [loading, snap, selectedAgentId, selectedSubId, reload, toast, run]
  );

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useApp() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("useApp must be used inside AppProvider");
  return ctx;
}

export function useQuotaView() {
  const { settings } = useApp();
  const remaining = settings.quotaDisplayMode === "remaining";
  /** Turn a stored "remaining %" into the number shown, honouring the display mode. */
  const display = (remainingPercent: number) =>
    remaining ? remainingPercent : 100 - remainingPercent;
  const label = remaining ? "余" : "已用";
  return { remaining, display, label };
}

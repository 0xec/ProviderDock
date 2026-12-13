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
  type McpTestResult,
  type ProviderInfo,
  type Settings,
  type Skill,
  type SkillAgent,
  type Snapshot,
  type Subscription,
  type UpdateInfo,
  type UsageLog,
} from "./api";

export type McpTestState = {
  status: "testing" | "ok" | "error";
  message?: string;
  serverName?: string | null;
  serverVersion?: string | null;
  latencyMs?: number;
};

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
  mcpTestStates: Record<string, McpTestState>;
  testingAllMcp: boolean;
  testMcp: (mcpId: string) => Promise<McpTestResult | null>;
  testAllMcp: () => Promise<void>;
  clearMcpTest: (mcpId: string) => void;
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

  const [mcpTestStates, setMcpTestStates] = useState<Record<string, McpTestState>>({});
  const [testingAllMcp, setTestingAllMcp] = useState(false);
  const mcpTestSeqRef = useRef<Record<string, number>>({});
  const mcpBatchSeqRef = useRef(0);
  const mcpServersRef = useRef<McpServer[]>([]);
  mcpServersRef.current = snap.mcpServers;

  const clearMcpTest = useCallback((mcpId: string) => {
    mcpTestSeqRef.current[mcpId] = (mcpTestSeqRef.current[mcpId] ?? 0) + 1;
    setMcpTestStates((prev) => {
      if (!(mcpId in prev)) return prev;
      const next = { ...prev };
      delete next[mcpId];
      return next;
    });
  }, []);

  const testMcp = useCallback(async (mcpId: string): Promise<McpTestResult | null> => {
    const seq = (mcpTestSeqRef.current[mcpId] ?? 0) + 1;
    mcpTestSeqRef.current[mcpId] = seq;
    setMcpTestStates((prev) => ({
      ...prev,
      [mcpId]: { status: "testing" },
    }));
    try {
      const res = await api.testMcp(mcpId);
      if (mcpTestSeqRef.current[mcpId] !== seq) return null;
      setMcpTestStates((prev) => ({
        ...prev,
        [mcpId]: {
          status: res.ok ? "ok" : "error",
          message: res.message,
          serverName: res.serverName,
          serverVersion: res.serverVersion,
          latencyMs: res.latencyMs,
        },
      }));
      return res;
    } catch (e: unknown) {
      if (mcpTestSeqRef.current[mcpId] !== seq) return null;
      const msg = e instanceof Error ? e.message : String(e);
      const fallback: McpTestResult = { ok: false, message: msg, latencyMs: 0 };
      setMcpTestStates((prev) => ({
        ...prev,
        [mcpId]: { status: "error", message: msg, latencyMs: 0 },
      }));
      return fallback;
    }
  }, []);

  const testAllMcp = useCallback(async () => {
    const ids = mcpServersRef.current.map((m) => m.id);
    if (ids.length === 0) return;
    const batchSeq = ++mcpBatchSeqRef.current;
    setTestingAllMcp(true);
    try {
      const settled = await Promise.allSettled(ids.map((id) => testMcp(id)));
      if (mcpBatchSeqRef.current !== batchSeq) return;
      let okCount = 0;
      let failCount = 0;
      for (const item of settled) {
        if (item.status === "fulfilled" && item.value?.ok) {
          okCount += 1;
        } else {
          failCount += 1;
        }
      }
      if (failCount === 0) {
        toast(`✓ MCP 验证完成：全部 ${okCount} 个可用`);
      } else {
        toast(`⚠ MCP 验证完成：${okCount} 个可用，${failCount} 个不可用`);
      }
    } finally {
      if (mcpBatchSeqRef.current === batchSeq) {
        setTestingAllMcp(false);
      }
    }
  }, [testMcp, toast]);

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
      mcpTestStates,
      testingAllMcp,
      testMcp,
      testAllMcp,
      clearMcpTest,
    }),
    [
      loading,
      snap,
      selectedAgentId,
      selectedSubId,
      reload,
      toast,
      run,
      mcpTestStates,
      testingAllMcp,
      testMcp,
      testAllMcp,
      clearMcpTest,
    ]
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

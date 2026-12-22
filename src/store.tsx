import { useTranslation } from "react-i18next";
import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from "react";
import { listen } from "@tauri-apps/api/event";
import {
  api,
  type AgentInfo,
  McpServer,
  McpTestResult,
  ProviderInfo,
  Settings,
  Skill,
  SkillAgent,
  Subscription,
  SubscriptionSignal,
  UpdateInfo,
  UsageLog,
} from "./api";
import { useToastState } from "./hooks/useToast";
import { EMPTY_SETTINGS, useSnapshotState } from "./hooks/useSnapshot";
import { useMcpTestsState, type McpTestState } from "./hooks/useMcpTests";
import { useSubscriptionSignalsState } from "./hooks/useSubscriptionSignals";

export type { McpTestState };

/**
 * One provider, four narrow contexts. The provider owns all app state (state
 * transitions stay batched exactly as before); consumers subscribe only to the
 * domain they read, so a selection change or an MCP test result no longer
 * re-renders everything.
 */

type ToastFn = (msg: string) => void;

const ToastCtx = createContext<ToastFn | null>(null);

type SnapshotCtxT = {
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
  reload: () => Promise<void>;
  run: (fn: () => Promise<string | void>, opts?: { refresh?: boolean }) => Promise<void>;
};

const SnapshotCtx = createContext<SnapshotCtxT | null>(null);

type SelectionCtxT = {
  selectedAgentId: string | null;
  selectedSubId: string;
  setSelectedAgentId: Dispatch<SetStateAction<string | null>>;
  setSelectedSubId: Dispatch<SetStateAction<string>>;
};

const SelectionCtx = createContext<SelectionCtxT | null>(null);

type McpCtxT = {
  mcpTestStates: Record<string, McpTestState>;
  testingAllMcp: boolean;
  testMcp: (mcpId: string) => Promise<McpTestResult | null>;
  testAllMcp: () => Promise<void>;
  clearMcpTest: (mcpId: string) => void;
};

const McpCtx = createContext<McpCtxT | null>(null);

const SignalCtx = createContext<Record<string, SubscriptionSignal> | null>(null);

type UpdateCtxT = {
  updateInfo: UpdateInfo | null;
  setUpdateInfo: Dispatch<SetStateAction<UpdateInfo | null>>;
};

const UpdateCtx = createContext<UpdateCtxT | null>(null);

export function AppProvider({ children }: { children: ReactNode }) {
  const toast = useToastState();
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [selectedSubId, setSelectedSubId] = useState("");
  const { snap, loading, reload, run } = useSnapshotState({
    toast,
    setSelectedAgentId,
    setSelectedSubId,
  });
  const { mcpTestStates, testingAllMcp, testMcp, testAllMcp, clearMcpTest } = useMcpTestsState({
    toast,
    mcpServers: snap.mcpServers,
  });
  const subscriptionSignals = useSubscriptionSignalsState(snap.subscriptions.length);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);

  useEffect(() => {
    let disposed = false;
    api
      .getAvailableUpdate()
      .then((info) => {
        if (!disposed && info?.hasUpdate) setUpdateInfo(info);
      })
      .catch(() => {});
    let unlisten: (() => void) | undefined;
    listen<UpdateInfo>("update-available", (event) => {
      const info = event.payload;
      if (!disposed && info?.hasUpdate) setUpdateInfo(info);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const toastVal = useMemo(() => toast, [toast]);
  const snapVal = useMemo<SnapshotCtxT>(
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
      reload,
      run,
    }),
    [loading, snap, reload, run]
  );
  const selectionVal = useMemo<SelectionCtxT>(
    () => ({ selectedAgentId, selectedSubId, setSelectedAgentId, setSelectedSubId }),
    [selectedAgentId, selectedSubId]
  );
  const mcpVal = useMemo<McpCtxT>(
    () => ({ mcpTestStates, testingAllMcp, testMcp, testAllMcp, clearMcpTest }),
    [mcpTestStates, testingAllMcp, testMcp, testAllMcp, clearMcpTest]
  );
  const updateVal = useMemo<UpdateCtxT>(() => ({ updateInfo, setUpdateInfo }), [updateInfo]);

  return (
    <ToastCtx.Provider value={toastVal}>
      <SnapshotCtx.Provider value={snapVal}>
        <SelectionCtx.Provider value={selectionVal}>
          <McpCtx.Provider value={mcpVal}>
            <SignalCtx.Provider value={subscriptionSignals}>
              <UpdateCtx.Provider value={updateVal}>{children}</UpdateCtx.Provider>
            </SignalCtx.Provider>
          </McpCtx.Provider>
        </SelectionCtx.Provider>
      </SnapshotCtx.Provider>
    </ToastCtx.Provider>
  );
}

export function useToast(): ToastFn {
  const ctx = useContext(ToastCtx);
  if (!ctx) throw new Error("useToast must be used inside AppProvider");
  return ctx;
}

export function useSnapshot(): SnapshotCtxT {
  const ctx = useContext(SnapshotCtx);
  if (!ctx) throw new Error("useSnapshot must be used inside AppProvider");
  return ctx;
}

export function useSelection(): SelectionCtxT {
  const ctx = useContext(SelectionCtx);
  if (!ctx) throw new Error("useSelection must be used inside AppProvider");
  return ctx;
}

export function useMcpTests(): McpCtxT {
  const ctx = useContext(McpCtx);
  if (!ctx) throw new Error("useMcpTests must be used inside AppProvider");
  return ctx;
}

export function useSubscriptionSignals(): Record<string, SubscriptionSignal> {
  const ctx = useContext(SignalCtx);
  if (!ctx) throw new Error("useSubscriptionSignals must be used inside AppProvider");
  return ctx;
}

export function useUpdater(): UpdateCtxT {
  const ctx = useContext(UpdateCtx);
  if (!ctx) throw new Error("useUpdater must be used inside AppProvider");
  return ctx;
}

export function useQuotaView() {
  const { settings } = useSnapshot();
  const { t } = useTranslation();
  const remaining = settings.quotaDisplayMode === "remaining";
  /** Turn a stored "remaining %" into the number shown, honouring the display mode. */
  const display = (remainingPercent: number) =>
    remaining ? remainingPercent : 100 - remainingPercent;
  const label = remaining ? t("quota.remainingShort") : t("quota.usedShort");
  return { remaining, display, label };
}

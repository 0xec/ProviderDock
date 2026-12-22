import { useCallback, useRef, useState } from "react";
import { api, type McpServer, type McpTestResult } from "../api";
import i18n from "../i18n";

export type McpTestState = {
  status: "testing" | "ok" | "error";
  message?: string;
  serverName?: string | null;
  serverVersion?: string | null;
  latencyMs?: number;
};

/** Owns the MCP connectivity-test states; only the MCP page consumes them. */
export function useMcpTestsState({
  toast,
  mcpServers,
}: {
  toast: (msg: string) => void;
  mcpServers: McpServer[];
}) {
  const [mcpTestStates, setMcpTestStates] = useState<Record<string, McpTestState>>({});
  const [testingAllMcp, setTestingAllMcp] = useState(false);
  const mcpTestSeqRef = useRef<Record<string, number>>({});
  const mcpBatchSeqRef = useRef(0);
  const mcpServersRef = useRef<McpServer[]>([]);
  mcpServersRef.current = mcpServers;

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
        if (item.status === "fulfilled") {
          if (item.value === null) continue;
          if (item.value.ok) {
            okCount += 1;
          } else {
            failCount += 1;
          }
        } else {
          failCount += 1;
        }
      }
      if (failCount === 0) {
        toast(i18n.t("mcp.testAllOk", { ok: okCount }));
      } else {
        toast(i18n.t("mcp.testAllMixed", { ok: okCount, fail: failCount }));
      }
    } finally {
      if (mcpBatchSeqRef.current === batchSeq) {
        setTestingAllMcp(false);
      }
    }
  }, [testMcp, toast]);

  return { mcpTestStates, testingAllMcp, testMcp, testAllMcp, clearMcpTest };
}

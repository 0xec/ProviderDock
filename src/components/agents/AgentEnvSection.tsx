import { useEffect, useRef, useState } from "react";
import { Alert, Button, Flex, Input, Typography } from "antd";
import { DeleteOutlined, PlusOutlined } from "@ant-design/icons";
import { useSnapshot } from "../../store";
import { SurfaceCard } from "../ui";
import { api, type AgentInfo } from "../../api";

const { Text } = Typography;

type EnvRow = { id: number; key: string; value: string };
let nextEnvRowId = 1;
const makeEnvRow = (key = "", value = ""): EnvRow => ({ id: nextEnvRowId++, key, value });

export function AgentEnvSection({ agent }: { agent: AgentInfo }) {
  const { run } = useSnapshot();
  const [rows, setRows] = useState<EnvRow[]>(() => [makeEnvRow()]);
  const [error, setError] = useState("");
  const skipAutoSave = useRef(true);
  const lastSavedKeyRef = useRef("");
  const lastAgentIdRef = useRef("");
  const savedEnvKey = JSON.stringify(
    Object.entries(agent.env ?? {}).sort(([a], [b]) => a.localeCompare(b))
  );

  useEffect(() => {
    const agentChanged = lastAgentIdRef.current !== agent.id;
    lastAgentIdRef.current = agent.id;
    // Ignore reload echoes caused by our own auto-save so in-progress typing / new rows are preserved.
    if (!agentChanged && savedEnvKey === lastSavedKeyRef.current) {
      return;
    }
    lastSavedKeyRef.current = savedEnvKey;
    skipAutoSave.current = true;
    const entries = Object.entries(agent.env ?? {});
    setRows(entries.length ? entries.map(([key, value]) => makeEnvRow(key, value)) : [makeEnvRow()]);
    setError("");
  }, [agent.id, savedEnvKey]);

  const pendingEnvRef = useRef<{
    agentId: string;
    rows: EnvRow[];
    savedEnvKey: string;
  } | null>(null);

  const flushEnv = (
    targetAgentId: string,
    targetRows: EnvRow[],
    targetSavedKey: string,
    reportError: boolean
  ) => {
    // Invalid rows (empty/illegal/duplicate key) are skipped individually so a
    // single bad row never blocks or silently discards the valid rows' edits.
    const env: Record<string, string> = {};
    let skippedError = "";
    targetRows.forEach((row, index) => {
      const key = row.key.trim();
      if (!key && !row.value) return;
      if (!key) {
        if (!skippedError) skippedError = `第 ${index + 1} 行未保存：ENV 名称不能为空`;
        return;
      }
      if (key === "__proto__" || key === "constructor" || key === "prototype") {
        if (!skippedError) skippedError = `第 ${index + 1} 行未保存：非法 ENV 名称：${key}`;
        return;
      }
      if (Object.prototype.hasOwnProperty.call(env, key)) {
        if (!skippedError) skippedError = `第 ${index + 1} 行未保存：ENV 名称重复：${key}`;
        return;
      }
      env[key] = row.value;
    });
    if (reportError) setError(skippedError);
    const nextEnvKey = JSON.stringify(
      Object.entries(env).sort(([a], [b]) => a.localeCompare(b))
    );
    if (nextEnvKey === lastSavedKeyRef.current || nextEnvKey === targetSavedKey) return;
    run(async () => {
      const msg = await api.saveAgentEnv(targetAgentId, env);
      if (lastAgentIdRef.current === targetAgentId) {
        lastSavedKeyRef.current = nextEnvKey;
      }
      return msg;
    });
  };

  const flushEnvRef = useRef(flushEnv);
  flushEnvRef.current = flushEnv;

  useEffect(() => {
    if (skipAutoSave.current) {
      skipAutoSave.current = false;
      pendingEnvRef.current = null;
      return;
    }
    pendingEnvRef.current = { agentId: agent.id, rows, savedEnvKey };
    const timer = window.setTimeout(() => {
      pendingEnvRef.current = null;
      flushEnvRef.current(agent.id, rows, savedEnvKey, true);
    }, 500);
    return () => window.clearTimeout(timer);
  }, [rows, agent.id, savedEnvKey]);

  useEffect(() => {
    const currentId = agent.id;
    return () => {
      const pending = pendingEnvRef.current;
      if (pending && pending.agentId === currentId) {
        pendingEnvRef.current = null;
        flushEnvRef.current(pending.agentId, pending.rows, pending.savedEnvKey, false);
      }
    };
  }, [agent.id]);

  const updateRow = (index: number, patch: Partial<EnvRow>) => {
    setRows((prev) => prev.map((row, i) => (i === index ? { ...row, ...patch } : row)));
    setError("");
  };

  return (
    <SurfaceCard
      title="ENV"
      extra={<Text type="secondary" style={{ fontSize: 12 }}>修改后自动保存</Text>}
    >
      <Flex vertical gap={10}>
        {error && <Alert type="error" showIcon message={error} />}
        {rows.map((row, index) => (
          <Flex key={row.id} align="center" gap={8}>
            <Input
              value={row.key}
              onChange={(e) => updateRow(index, { key: e.target.value })}
              placeholder="KEY"
              spellCheck={false}
              style={{ flex: 1, minWidth: 0 }}
            />
            <Input
              value={row.value}
              onChange={(e) => updateRow(index, { value: e.target.value })}
              placeholder="VALUE"
              spellCheck={false}
              style={{ flex: 2, minWidth: 0 }}
            />
            <Button
              type="text"
              danger
              icon={<DeleteOutlined />}
              aria-label="删除 ENV 配置项"
              onClick={() => {
                setRows((prev) => prev.filter((_, i) => i !== index));
                setError("");
              }}
            />
          </Flex>
        ))}
        <Flex align="center" gap={12} wrap>
          <Button icon={<PlusOutlined />} onClick={() => setRows((prev) => [...prev, makeEnvRow()])}>
            添加配置项
          </Button>
          <Text type="secondary" style={{ fontSize: 12 }}>
            修改后自动保存到 {agent.configPath} 的 env；{agent.enabled ? "立即写入配置" : "启用 Agent 后写入配置"}
          </Text>
        </Flex>
      </Flex>
    </SurfaceCard>
  );
}

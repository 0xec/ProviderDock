import { useEffect, useMemo, useState } from "react";
import {
  App as AntApp,
  Button,
  Card,
  Col,
  Flex,
  Modal,
  Row,
  Segmented,
  Statistic,
  Table,
  Tabs,
  Typography,
} from "antd";
import { useApp } from "../store";
import { api } from "../api";

const { Text } = Typography;

type Analytics = {
  totalCost: string;
  totalRequests: string;
  totalTokens: string;
  avgCachePct: string;
  bySub: any[];
  byModel: any[];
  bars: { label: string; ratio: number; value: string; hasData: boolean }[];
};

const METRICS = ["成本", "请求数", "Tokens", "缓存命中率"];

export default function AnalyticsPage() {
  const { usageLogs, agents, reload } = useApp();
  const { modal } = AntApp.useApp();
  const [range, setRange] = useState("30");
  const [agentFilter, setAgentFilter] = useState("all");
  const [metricIdx, setMetricIdx] = useState(0);
  const [data, setData] = useState<Analytics | null>(null);
  const [errorBody, setErrorBody] = useState("");

  useEffect(() => {
    api.analytics(agentFilter, metricIdx).then(setData).catch(() => {});
  }, [agentFilter, metricIdx, usageLogs.length]);

  const filtered = useMemo(() => {
    let logs = usageLogs;
    if (agentFilter !== "all") {
      logs = logs.filter((l) => l.agent.toLowerCase().includes(agentFilter.toLowerCase()));
    }
    if (range !== "all") {
      const days = range === "today" ? 1 : Number(range);
      const cutoff = new Date();
      cutoff.setHours(0, 0, 0, 0);
      cutoff.setDate(cutoff.getDate() - (days - 1));
      logs = logs.filter((l) => {
        const d = l.date ? new Date(`${l.date}T00:00:00`) : new Date();
        return d >= cutoff;
      });
    }
    return logs;
  }, [usageLogs, agentFilter, range]);

  const agentOptions = useMemo(() => {
    const names = new Set(agents.map((a) => a.name));
    usageLogs.forEach((l) => l.agent && names.add(l.agent));
    return [{ label: "全部 Agent", value: "all" }, ...[...names].map((n) => ({ label: n, value: n }))];
  }, [agents, usageLogs]);

  const clearLogs = () => {
    modal.confirm({
      title: "确认清空统计数据？",
      content: `将永久删除本地保存的全部请求日志与用量统计（共 ${usageLogs.length} 条），此操作不可恢复。`,
      okText: "确认清空",
      okButtonProps: { danger: true },
      cancelText: "取消",
      onOk: async () => {
        await api.clearLogs();
        await reload();
      },
    });
  };

  const maxRatio = Math.max(...(data?.bars.map((b) => b.ratio) ?? [0]), 0.01);

  const logColumns = [
    { title: "时间", dataIndex: "time", width: 84 },
    { title: "Agent", dataIndex: "agent", width: 110, ellipsis: true },
    { title: "订阅", dataIndex: "sub", width: 120, ellipsis: true },
    { title: "模型", dataIndex: "model", ellipsis: true, render: (v: string) => <Text code>{v}</Text> },
    { title: "成本", dataIndex: "cost", width: 78, align: "right" as const },
    {
      title: "输入/输出",
      width: 120,
      align: "right" as const,
      render: (_: any, r: any) => `${r.input} / ${r.output}`,
    },
    {
      title: "缓存命中",
      width: 130,
      align: "right" as const,
      render: (_: any, r: any) => <Text type="success">{r.cache} ({r.cachePct})</Text>,
    },
    {
      title: "状态",
      dataIndex: "status",
      width: 96,
      align: "right" as const,
      render: (v: number, r: any) =>
        v >= 400 ? (
          <Button type="link" size="small" danger onClick={() => setErrorBody(r.errorBody || "（无内容）")}>
            HTTP {v}
          </Button>
        ) : (
          <Text type="success">HTTP {v}</Text>
        ),
    },
    { title: "速度", dataIndex: "speed", width: 92, align: "right" as const },
    { title: "首字", dataIndex: "ttft", width: 68, align: "right" as const },
  ];

  const aggColumns = [
    { title: "名称", dataIndex: "name", ellipsis: true },
    { title: "请求数", dataIndex: "requests", width: 100, align: "right" as const },
    { title: "总 Tokens", dataIndex: "tokens", width: 120, align: "right" as const },
    { title: "缓存命中率", dataIndex: "cachePct", width: 110, align: "right" as const },
    { title: "估算成本", dataIndex: "cost", width: 100, align: "right" as const },
  ];

  return (
    <Flex vertical gap={16} style={{ flex: 1, overflow: "auto", padding: 16 }}>
      <Flex gap={12} align="center" wrap>
        <Segmented
          value={range}
          onChange={(v) => setRange(String(v))}
          options={[
            { label: "今日", value: "today" },
            { label: "7 天", value: "7" },
            { label: "30 天", value: "30" },
          ]}
        />
        <Segmented value={agentFilter} onChange={(v) => setAgentFilter(String(v))} options={agentOptions} />
        <div style={{ flex: 1 }} />
        <Button onClick={clearLogs}>清空统计</Button>
      </Flex>

      <Row gutter={12}>
        <Col span={6}><Card><Statistic title="总成本" value={data?.totalCost ?? "$0.00"} suffix={<Text type="secondary" style={{ fontSize: 12 }}>估算</Text>} /></Card></Col>
        <Col span={6}><Card><Statistic title="总请求数" value={data?.totalRequests ?? "0"} /></Card></Col>
        <Col span={6}><Card><Statistic title="真实消耗 Tokens" value={data?.totalTokens ?? "0"} valueStyle={{ color: "#1677ff" }} /></Card></Col>
        <Col span={6}><Card><Statistic title="平均缓存命中率" value={data?.avgCachePct ?? "0.0%"} /></Card></Col>
      </Row>

      <Card
        title={`${METRICS[metricIdx]} · 按天`}
        extra={
          <Segmented size="small" value={metricIdx} onChange={(v) => setMetricIdx(Number(v))} options={METRICS.map((m, i) => ({ label: m, value: i }))} />
        }
      >
        <Flex align="flex-end" gap={4} style={{ height: 168 }}>
          {(data?.bars ?? []).map((b, i) => {
            const h = b.hasData ? Math.max(6, (b.ratio / maxRatio) * 128) : 2;
            return (
              <Flex key={i} vertical align="center" gap={4} flex={1}>
                <Text type="secondary" style={{ fontSize: 10, visibility: b.hasData ? "visible" : "hidden" }}>{b.value}</Text>
                <div style={{ width: "58%", maxWidth: 40, height: h, borderRadius: 4, background: b.hasData ? "#1677ff" : "rgba(128,128,128,0.25)" }} />
                <Text type="secondary" style={{ fontSize: 10.5 }}>{b.label}</Text>
              </Flex>
            );
          })}
          {(!data || data.bars.length === 0) && <Text type="secondary">暂无数据</Text>}
        </Flex>
      </Card>

      <Card>
        <Tabs
          defaultActiveKey="logs"
          items={[
            {
              key: "logs",
              label: `请求日志 (${filtered.length})`,
              children: (
                <Table
                  size="small"
                  rowKey="id"
                  dataSource={filtered}
                  columns={logColumns}
                  scroll={{ x: 960 }}
                  pagination={{ pageSize: 50, showSizeChanger: false }}
                />
              ),
            },
            {
              key: "sub",
              label: "按订阅",
              children: <Table size="small" rowKey="name" dataSource={data?.bySub ?? []} columns={aggColumns} pagination={false} />,
            },
            {
              key: "model",
              label: "按模型",
              children: <Table size="small" rowKey="name" dataSource={data?.byModel ?? []} columns={aggColumns} pagination={false} />,
            },
          ]}
        />
      </Card>

      <Modal open={!!errorBody} title="错误响应" onCancel={() => setErrorBody("")} footer={null} width={640}>
        <pre style={{ margin: 0, fontFamily: "Menlo, monospace", fontSize: 12, whiteSpace: "pre-wrap", wordBreak: "break-all", maxHeight: "50vh", overflow: "auto" }}>
          {errorBody}
        </pre>
      </Modal>
    </Flex>
  );
}


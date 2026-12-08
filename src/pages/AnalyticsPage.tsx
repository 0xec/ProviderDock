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
  type StatisticProps,
  Table,
  Tabs,
  Tooltip,
  Typography,
  theme,
} from "antd";
import CountUpPkg from "react-countup";
import { Column } from "@ant-design/charts";
import { useApp } from "../store";
import { api } from "../api";
import { Icon } from "../Icon";

const CountUp =
  ((CountUpPkg as unknown as { default?: typeof CountUpPkg }).default ?? CountUpPkg) as typeof CountUpPkg;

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

function parseStatValue(raw: string | undefined, fallback: string) {
  const m = /^([^0-9.-]*)(-?\d+(?:\.\d+)?)(.*)$/.exec((raw ?? fallback).trim());
  if (!m) return { prefix: "", value: 0, decimals: 0, suffix: "" };
  const dotIdx = m[2].indexOf(".");
  return {
    prefix: m[1],
    value: parseFloat(m[2]),
    decimals: dotIdx >= 0 ? m[2].length - dotIdx - 1 : 0,
    suffix: m[3],
  };
}

function makeCountUpFormatter(
  prefix: string,
  decimals: number,
  suffix: string,
): StatisticProps["formatter"] {
  return (value) => (
    <CountUp
      end={Number(value)}
      decimals={decimals}
      prefix={prefix}
      suffix={suffix}
      separator=","
      duration={0.8}
      preserveValue
    />
  );
}

function toHex(color: string, backdrop: string): string {
  const m = /^rgba?\(([^)]+)\)$/.exec(color.trim());
  if (!m) return color;
  const parts = m[1].split(",").map((p) => parseFloat(p.trim()));
  const alpha = parts.length > 3 ? parts[3] : 1;
  const bg = [1, 3, 5].map((i) => parseInt(backdrop.slice(i, i + 2), 16));
  const rgb = [0, 1, 2].map((i) => Math.round(parts[i] * alpha + bg[i] * (1 - alpha)));
  return "#" + rgb.map((v) => v.toString(16).padStart(2, "0")).join("");
}

export default function AnalyticsPage() {
  const { usageLogs, agents, reload } = useApp();
  const { modal } = AntApp.useApp();
  const { token } = theme.useToken();
  const iconColor = toHex(token.colorText, token.colorBgContainer);
  const isDarkBg = useMemo(() => {
    const hex = toHex(token.colorBgContainer, "#ffffff").replace("#", "");
    if (hex.length !== 6) return false;
    const r = parseInt(hex.slice(0, 2), 16);
    const g = parseInt(hex.slice(2, 4), 16);
    const b = parseInt(hex.slice(4, 6), 16);
    return (r * 299 + g * 587 + b * 114) / 1000 < 128;
  }, [token.colorBgContainer]);
  const [range, setRange] = useState("30");
  const [agentFilter, setAgentFilter] = useState("all");
  const [metricIdx, setMetricIdx] = useState(0);
  const [chartState, setChartState] = useState<{ data: Analytics | null; key: string }>({
    data: null,
    key: "",
  });
  const data = chartState.data;
  const [errorBody, setErrorBody] = useState("");

  useEffect(() => {
    let cancelled = false;
    api
      .analytics(agentFilter, metricIdx, range)
      .then((res) => {
        if (!cancelled) {
          setChartState({ data: res, key: `${range}-${metricIdx}-${agentFilter}` });
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [agentFilter, metricIdx, range, usageLogs.length, usageLogs[0]?.id]);

  const agentIndex = useMemo(() => {
    const byKey = new Map<string, { id: string; name: string; glyph?: string }>();
    for (const a of agents) {
      const info = { id: a.id, name: a.name, glyph: a.glyph };
      byKey.set(a.id.toLowerCase(), info);
      byKey.set(a.name.toLowerCase(), info);
    }
    return byKey;
  }, [agents]);

  const filtered = useMemo(() => {
    let logs = usageLogs;
    if (agentFilter !== "all") {
      const target = agentIndex.get(agentFilter.toLowerCase());
      logs = logs.filter((l) => {
        const raw = l.agent.toLowerCase();
        if (target) {
          return raw === target.id.toLowerCase() || raw === target.name.toLowerCase();
        }
        return raw === agentFilter.toLowerCase();
      });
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
  }, [usageLogs, agentFilter, range, agentIndex]);

  const agentOptions = useMemo(() => {
    const opts = new Map<string, { label: string; glyph?: string }>();
    for (const a of agents) {
      opts.set(a.id, { label: a.name, glyph: a.glyph });
    }
    for (const l of usageLogs) {
      if (!l.agent) continue;
      if (!agentIndex.has(l.agent.toLowerCase()) && !opts.has(l.agent)) {
        opts.set(l.agent, { label: l.agent });
      }
    }
    return [
      { label: "全部 Agent", value: "all" },
      ...[...opts.entries()].map(([value, { label, glyph }]) => ({
        value,
        label: (
          <Tooltip title={label}>
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                justifyContent: "center",
                padding: "0 2px",
                verticalAlign: "middle",
              }}
            >
              <Icon
                name={value}
                glyph={glyph ?? label.slice(0, 1)}
                color={iconColor}
                size={15}
              />
            </span>
          </Tooltip>
        ),
      })),
    ];
  }, [agents, usageLogs, agentIndex, iconColor]);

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

  const costStat = parseStatValue(data?.totalCost, "$0.00");
  const reqStat = parseStatValue(data?.totalRequests, "0");
  const tokenStat = parseStatValue(data?.totalTokens, "0");
  const cacheStat = parseStatValue(data?.avgCachePct, "0.0%");

  const logColumns = [
    { title: "时间", dataIndex: "time", width: 84 },
    {
      title: "Agent",
      dataIndex: "agent",
      width: 110,
      ellipsis: true,
      render: (v: string) => agentIndex.get(v?.toLowerCase())?.name ?? v,
    },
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
        <Col span={6}>
          <Card>
            <Statistic
              title="总成本"
              value={costStat.value}
              formatter={makeCountUpFormatter(costStat.prefix, costStat.decimals, costStat.suffix)}
              suffix={<Text type="secondary" style={{ fontSize: 12 }}>估算</Text>}
            />
          </Card>
        </Col>
        <Col span={6}>
          <Card>
            <Statistic
              title="总请求数"
              value={reqStat.value}
              formatter={makeCountUpFormatter(reqStat.prefix, reqStat.decimals, reqStat.suffix)}
            />
          </Card>
        </Col>
        <Col span={6}>
          <Card>
            <Statistic
              title="真实消耗 Tokens"
              value={tokenStat.value}
              formatter={makeCountUpFormatter(tokenStat.prefix, tokenStat.decimals, tokenStat.suffix)}
              valueStyle={{ color: "#1677ff" }}
            />
          </Card>
        </Col>
        <Col span={6}>
          <Card>
            <Statistic
              title="平均缓存命中率"
              value={cacheStat.value}
              formatter={makeCountUpFormatter(cacheStat.prefix, cacheStat.decimals, cacheStat.suffix)}
            />
          </Card>
        </Col>
      </Row>

      <Card
        title={`${METRICS[metricIdx]} · ${range === "today" ? "按小时" : "按天"}`}
        extra={
          <Segmented value={metricIdx} onChange={(v) => setMetricIdx(Number(v))} options={METRICS.map((m, i) => ({ label: m, value: i }))} />
        }
      >
        {data && data.bars.length > 0 ? (
          <Column
            key={chartState.key}
            data={data.bars}
            xField="label"
            yField="ratio"
            height={168}
            theme={isDarkBg ? "classicDark" : "classic"}
            paddingTop={24}
            paddingBottom={24}
            paddingLeft={8}
            paddingRight={8}
            scale={{ y: { domain: [0, 1.15] } }}
            style={{
              radiusTopLeft: 4,
              radiusTopRight: 4,
              maxWidth: 40,
              fill: token.colorPrimary,
            }}
            axis={{
              x: {
                title: false,
                tick: false,
                line: false,
                labelFill: token.colorTextSecondary,
                labelFontSize: 11,
                labelAutoHide: true,
                labelAutoRotate: false,
              },
              y: false,
            }}
            label={{
              text: (d: Analytics["bars"][number]) => (d.hasData ? d.value : ""),
              position: "top",
              style: {
                fill: token.colorTextSecondary,
                fontSize: 10,
                textBaseline: "bottom",
                dy: -4,
              },
            }}
            tooltip={{
              items: [
                (d: Analytics["bars"][number]) => ({
                  name: METRICS[metricIdx],
                  value: d.hasData ? d.value : "0",
                }),
              ],
            }}
            animate={{
              enter: {
                type: "growInY",
                duration: 600,
                easing: "cubic-bezier(0.22, 1, 0.36, 1)",
              },
              update: false,
            }}
          />
        ) : (
          <Flex align="center" justify="center" style={{ height: 168 }}>
            <Text type="secondary">暂无数据</Text>
          </Flex>
        )}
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


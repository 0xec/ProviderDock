import { useEffect, useMemo, useRef, useState } from "react";
import {
  Alert,
  App as AntApp,
  Button,
  Col,
  Dropdown,
  Flex,
  Modal,
  Row,
  Segmented,
  Space,
  Statistic,
  type StatisticProps,
  Table,
  Tabs,
  Tag,
  Tooltip,
  Typography,
  theme,
} from "antd";
import { ApiOutlined, DownOutlined, FileTextOutlined, ReloadOutlined, SyncOutlined } from "@ant-design/icons";
import CountUpPkg from "react-countup";
import { Column } from "@ant-design/charts";
import { useSnapshot, useToast } from "../store";
import { api, type UsageLog } from "../api";
import { Icon } from "../components/Icon";
import { SurfaceCard } from "../components/ui";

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

function formatCompactNumber(val: unknown): string {
  const n = Number(val);
  if (!Number.isFinite(n)) return String(val ?? 0);
  if (Math.abs(n) >= 1_000_000) {
    return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, "")}m`;
  }
  if (Math.abs(n) >= 1_000) {
    return `${(n / 1_000).toFixed(1).replace(/\.0$/, "")}k`;
  }
  return String(Math.round(n));
}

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

function ResizableTitle(
  props: React.ThHTMLAttributes<HTMLTableCellElement> & {
    width?: number;
    onResize?: (width: number) => void;
    isLast?: boolean;
  },
) {
  const { onResize, width, isLast, children, style, ...restProps } = props;
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
    };
  }, []);

  if (!width || !onResize) {
    return (
      <th {...restProps} style={style}>
        {children}
      </th>
    );
  }

  const handlePointerDown = (e: React.PointerEvent<HTMLSpanElement>) => {
    e.preventDefault();
    e.stopPropagation();
    cleanupRef.current?.();
    const startX = e.clientX;
    const startWidth = width;
    const onMove = (ev: PointerEvent) => {
      onResize(Math.max(48, Math.round(startWidth + (ev.clientX - startX))));
    };
    const onEnd = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      document.body.style.cursor = "";
      cleanupRef.current = null;
    };
    cleanupRef.current = onEnd;
    document.body.style.cursor = "col-resize";
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
  };

  return (
    <th {...restProps} style={{ ...style, position: "relative" }}>
      {children}
      <span
        onPointerDown={handlePointerDown}
        onClick={(e) => e.stopPropagation()}
        style={{
          position: "absolute",
          right: isLast ? 0 : -4,
          top: 0,
          bottom: 0,
          width: isLast ? 6 : 8,
          cursor: "col-resize",
          userSelect: "none",
          zIndex: 1,
        }}
      />
    </th>
  );
}

export default function AnalyticsPage() {
  const { usageLogs, agents, reload } = useSnapshot();
  const toast = useToast();
  const { modal } = AntApp.useApp();
  const { token } = theme.useToken();
  const iconColor = toHex(token.colorText, token.colorBgBase);
  const isDarkBg = useMemo(() => {
    const hex = toHex(token.colorBgBase, "#ffffff").replace("#", "");
    if (hex.length !== 6) return false;
    const r = parseInt(hex.slice(0, 2), 16);
    const g = parseInt(hex.slice(2, 4), 16);
    const b = parseInt(hex.slice(4, 6), 16);
    return (r * 299 + g * 587 + b * 114) / 1000 < 128;
  }, [token.colorBgBase]);
  const [range, setRange] = useState("today");
  const [agentFilter, setAgentFilter] = useState("all");
  const [sourceFilter, setSourceFilter] = useState("all");
  const [metricIdx, setMetricIdx] = useState(0);
  const [syncing, setSyncing] = useState(false);
  const [syncSeq, setSyncSeq] = useState(0);
  const [chartState, setChartState] = useState<{ data: Analytics | null; key: string }>({
    data: null,
    key: "",
  });
  const data = chartState.data;
  const [errorBody, setErrorBody] = useState("");
  const initialSyncRef = useRef(false);

  useEffect(() => {
    if (initialSyncRef.current) return;
    initialSyncRef.current = true;
    api
      .syncLocalUsage(false)
      .then(async (report) => {
        if (report && !report.skippedBusy && report.totalInserted + report.totalUpdated > 0) {
          setSyncSeq((s) => s + 1);
          await reload();
        }
      })
      .catch(() => {});
  }, [reload]);

  useEffect(() => {
    let cancelled = false;
    api
      .analytics(agentFilter, metricIdx, range, sourceFilter)
      .then((res) => {
        if (!cancelled) {
          setChartState({ data: res, key: `${range}-${metricIdx}-${agentFilter}-${sourceFilter}` });
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [agentFilter, metricIdx, range, sourceFilter, syncSeq, usageLogs.length, usageLogs[0]?.id]);

  const [page, setPage] = useState(1);
  const [logItems, setLogItems] = useState<UsageLog[]>([]);
  const [logTotal, setLogTotal] = useState(0);
  const [logsLoading, setLogsLoading] = useState(false);

  useEffect(() => {
    setPage(1);
  }, [agentFilter, range, sourceFilter]);

  useEffect(() => {
    let cancelled = false;
    setLogsLoading(true);
    api
      .logsPage(agentFilter, range, page, 20, sourceFilter)
      .then((res) => {
        if (!cancelled) {
          setLogItems(res?.items ?? []);
          setLogTotal(res?.total ?? 0);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setLogsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [agentFilter, range, sourceFilter, page, syncSeq, usageLogs.length, usageLogs[0]?.id]);

  const agentIndex = useMemo(() => {
    const byKey = new Map<string, { id: string; name: string; glyph?: string }>();
    for (const a of agents) {
      const info = { id: a.id, name: a.name, glyph: a.glyph };
      byKey.set(a.id.toLowerCase(), info);
      byKey.set(a.name.toLowerCase(), info);
    }
    return byKey;
  }, [agents]);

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

  const selectedAgent = useMemo(
    () =>
      agentFilter === "all"
        ? undefined
        : agents.find(
            (a) =>
              a.id.toLowerCase() === agentFilter.toLowerCase() ||
              a.name.toLowerCase() === agentFilter.toLowerCase(),
          ),
    [agents, agentFilter],
  );
  const showLocalCapabilityAlert =
    agentFilter !== "all" &&
    sourceFilter !== "gateway" &&
    !!selectedAgent &&
    selectedAgent.localUsageSupport !== "full" &&
    !!selectedAgent.localUsageNote;

  const handleSyncLocal = async (resetCursors: boolean) => {
    if (syncing) return;
    setSyncing(true);
    try {
      const report = await api.syncLocalUsage(resetCursors);
      if (report.skippedBusy) {
        toast("⚠ 本地用量正在同步中，请稍后再试");
        return;
      }
      const changed = report.totalInserted + report.totalUpdated;
      if (changed > 0) {
        const parts: string[] = [];
        if (report.totalInserted > 0) parts.push(`新增 ${report.totalInserted} 条`);
        if (report.totalUpdated > 0) parts.push(`更新 ${report.totalUpdated} 条`);
        toast(`✓ 本地用量同步完成：${parts.join("，")}`);
      } else {
        toast(resetCursors ? "✓ 近 30 天本地用量已重新扫描，暂无新增或更新" : "✓ 本地用量已是最新");
      }
      setSyncSeq((s) => s + 1);
      await reload();
    } catch (e: unknown) {
      const msg = e instanceof Error ? e.message : String(e);
      toast(`同步本地用量失败：${msg}`);
    } finally {
      setSyncing(false);
    }
  };

  const clearLogs = () => {
    const count = Math.max(logTotal, usageLogs.length);
    modal.confirm({
      title: "确认清空统计数据？",
      content: `将永久删除本地保存的全部请求日志与用量统计（共 ${count} 条），此操作不可恢复。`,
      okText: "确认清空",
      okButtonProps: { danger: true },
      cancelText: "取消",
      onOk: async () => {
        const msg = await api.clearLogs();
        if (msg) toast(msg);
        setSyncSeq((s) => s + 1);
        await reload();
      },
    });
  };

  const costStat = parseStatValue(data?.totalCost, "$0.00");
  const reqStat = parseStatValue(data?.totalRequests, "0");
  const tokenStat = parseStatValue(data?.totalTokens, "0");
  const cacheStat = parseStatValue(data?.avgCachePct, "0.0%");

  const [colWidths, setColWidths] = useState<Record<string, number>>({
    time: 112,
    agent: 104,
    sub: 92,
    model: 140,
    cost: 70,
    io: 110,
    cache: 118,
    status: 88,
    speed: 84,
    ttft: 58,
  });

  const baseLogColumns = [
    {
      key: "time",
      title: "时间",
      dataIndex: "time",
      ellipsis: true,
      render: (_: unknown, r: UsageLog) =>
        range === "today" || !r.date
          ? r.time
          : `${String(r.date).slice(5).replace("-", "/")} ${r.time}`,
    },
    {
      key: "agent",
      title: "Agent",
      dataIndex: "agent",
      ellipsis: true,
      render: (v: string) => agentIndex.get(v?.toLowerCase())?.name ?? v,
    },
    { key: "sub", title: "订阅", dataIndex: "sub", ellipsis: true },
    { key: "model", title: "模型", dataIndex: "model", ellipsis: true },
    { key: "cost", title: "成本", dataIndex: "cost", align: "right" as const },
    {
      key: "io",
      title: "输入/输出",
      align: "right" as const,
      ellipsis: true,
      render: (_: unknown, r: UsageLog) => `${formatCompactNumber(r.input)} / ${formatCompactNumber(r.output)}`,
    },
    {
      key: "cache",
      title: "缓存命中",
      align: "right" as const,
      ellipsis: true,
      render: (_: unknown, r: UsageLog) => <Text type="success">{formatCompactNumber(r.cache)} ({r.cachePct})</Text>,
    },
    {
      key: "status",
      title: "状态",
      dataIndex: "status",
      align: "right" as const,
      render: (v: number, r: UsageLog) => {
        if (r.source === "local") {
          if (v >= 400) {
            return r.errorBody ? (
              <Tooltip title="点击查看错误详情">
                <Tag
                  color="error"
                  style={{ marginInlineEnd: 0, cursor: "pointer" }}
                  onClick={() => setErrorBody(r.errorBody)}
                >
                  本地失败
                </Tag>
              </Tooltip>
            ) : (
              <Tag color="error" style={{ marginInlineEnd: 0 }}>
                本地失败
              </Tag>
            );
          }
          return (
            <Tag color="processing" style={{ marginInlineEnd: 0 }}>
              本地
            </Tag>
          );
        }
        return v >= 400 ? (
          <Button type="link" size="small" danger onClick={() => setErrorBody(r.errorBody || "（无内容）")}>
            HTTP {v}
          </Button>
        ) : (
          <Text type="success">HTTP {v}</Text>
        );
      },
    },
    {
      key: "speed",
      title: "速度",
      dataIndex: "speed",
      align: "right" as const,
      render: (v: string) => v || "—",
    },
    {
      key: "ttft",
      title: "首字",
      dataIndex: "ttft",
      align: "right" as const,
      render: (v: string) => v || "—",
    },
  ];

  const logColumns = baseLogColumns.map((col, idx) => ({
    ...col,
    width: colWidths[col.key],
    onHeaderCell: () => ({
      width: colWidths[col.key],
      isLast: idx === baseLogColumns.length - 1,
      onResize: (w: number) => setColWidths((prev) => ({ ...prev, [col.key]: w })),
    }),
  }));

  const logTableWidth = useMemo(
    () => Object.values(colWidths).reduce((sum, w) => sum + w, 0),
    [colWidths],
  );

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
          onChange={(v) => {
            setRange(String(v));
            setPage(1);
          }}
          options={[
            { label: "今日", value: "today" },
            { label: "7 天", value: "7" },
            { label: "30 天", value: "30" },
          ]}
        />
        <Segmented
          value={sourceFilter}
          onChange={(v) => {
            setSourceFilter(String(v));
            setPage(1);
          }}
          options={[
            { label: "全部来源", value: "all" },
            {
              value: "gateway",
              label: (
                <Tooltip title="本地路由">
                  <span
                    aria-label="本地路由"
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      justifyContent: "center",
                      padding: "0 2px",
                      verticalAlign: "middle",
                    }}
                  >
                    <ApiOutlined style={{ fontSize: 15 }} />
                  </span>
                </Tooltip>
              ),
            },
            {
              value: "local",
              label: (
                <Tooltip title="本地读取">
                  <span
                    aria-label="本地读取"
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      justifyContent: "center",
                      padding: "0 2px",
                      verticalAlign: "middle",
                    }}
                  >
                    <FileTextOutlined style={{ fontSize: 15 }} />
                  </span>
                </Tooltip>
              ),
            },
          ]}
        />
        <Segmented
          value={agentFilter}
          onChange={(v) => {
            setAgentFilter(String(v));
            setPage(1);
          }}
          options={agentOptions}
        />
        <div style={{ flex: 1 }} />
        <Space.Compact>
          <Button
            icon={<SyncOutlined />}
            loading={syncing}
            onClick={() => handleSyncLocal(false)}
          >
            同步本地用量
          </Button>
          <Dropdown
            trigger={["click"]}
            disabled={syncing}
            menu={{
              items: [
                {
                  key: "rescan-30d",
                  icon: <ReloadOutlined />,
                  label: "重新扫描近 30 天",
                  onClick: () => handleSyncLocal(true),
                },
              ],
            }}
          >
            <Button icon={<DownOutlined />} disabled={syncing} aria-label="更多同步选项" />
          </Dropdown>
        </Space.Compact>
        <Button onClick={clearLogs}>清空统计</Button>
      </Flex>

      {showLocalCapabilityAlert && (
        <Alert
          type="info"
          showIcon
          title={selectedAgent.localUsageNote}
          style={{ paddingBlock: 8 }}
        />
      )}

      <Row gutter={12}>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title="总成本"
              value={costStat.value}
              formatter={makeCountUpFormatter(costStat.prefix, costStat.decimals, costStat.suffix)}
              suffix={<Text type="secondary" style={{ fontSize: 12 }}>估算</Text>}
            />
          </SurfaceCard>
        </Col>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title="总请求数"
              value={reqStat.value}
              formatter={makeCountUpFormatter(reqStat.prefix, reqStat.decimals, reqStat.suffix)}
            />
          </SurfaceCard>
        </Col>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title="真实消耗 Tokens"
              value={tokenStat.value}
              formatter={makeCountUpFormatter(tokenStat.prefix, tokenStat.decimals, tokenStat.suffix)}
              valueStyle={{ color: "#1677ff" }}
            />
          </SurfaceCard>
        </Col>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title="平均缓存命中率"
              value={cacheStat.value}
              formatter={makeCountUpFormatter(cacheStat.prefix, cacheStat.decimals, cacheStat.suffix)}
            />
          </SurfaceCard>
        </Col>
      </Row>

      <SurfaceCard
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
      </SurfaceCard>

      <SurfaceCard>
        <Tabs
          defaultActiveKey="logs"
          items={[
            {
              key: "logs",
              label: `请求日志 (${logTotal})`,
              children: (
                <Table
                  size="small"
                  rowKey="id"
                  loading={logsLoading}
                  dataSource={logItems}
                  columns={logColumns}
                  components={{ header: { cell: ResizableTitle } }}
                  scroll={{ x: logTableWidth }}
                  pagination={{
                    current: page,
                    pageSize: 20,
                    total: logTotal,
                    showSizeChanger: false,
                    onChange: (p) => setPage(p),
                  }}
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
      </SurfaceCard>

      <Modal open={!!errorBody} title="错误响应" onCancel={() => setErrorBody("")} footer={null} width={640}>
        <pre style={{ margin: 0, fontFamily: "Menlo, monospace", fontSize: 12, whiteSpace: "pre-wrap", wordBreak: "break-all", maxHeight: "50vh", overflow: "auto" }}>
          {errorBody}
        </pre>
      </Modal>
    </Flex>
  );
}


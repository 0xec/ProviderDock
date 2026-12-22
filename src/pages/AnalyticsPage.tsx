import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  App as AntApp,
  Button,
  Col,
  Flex,
  Modal,
  Row,
  Segmented,
  Statistic,
  type StatisticProps,
  Table,
  Tabs,
  Tag,
  Tooltip,
  Typography,
  theme,
} from "antd";
import CountUpPkg from "react-countup";
import { Column } from "@ant-design/charts";
import { useSnapshot, useToast } from "../store";
import { api, type Analytics, type UsageLog } from "../api";
import { Icon } from "../components/Icon";
import { SurfaceCard, toHex } from "../components/ui";
import { uiMotionEnabled } from "../theme";

const CountUp =
  ((CountUpPkg as unknown as { default?: typeof CountUpPkg }).default ?? CountUpPkg) as typeof CountUpPkg;

const { Text } = Typography;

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
  duration: number,
): StatisticProps["formatter"] {
  return (value) => (
    <CountUp
      end={Number(value)}
      decimals={decimals}
      prefix={prefix}
      suffix={suffix}
      separator=","
      duration={duration}
      preserveValue
    />
  );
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
  const { t, i18n } = useTranslation();
  const { settings, usageLogs, agents, reload } = useSnapshot();
  const metrics = useMemo(
    () => [
      { label: t("analytics.metricTokens"), value: 2 },
      { label: t("analytics.metricRequests"), value: 1 },
      { label: t("analytics.metricCost"), value: 0 },
    ],
    [t]
  );
  const motion = uiMotionEnabled(settings);
  const countUpDuration = motion ? 0.8 : 0;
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
  const [metricIdx, setMetricIdx] = useState(2);
  const currentMetricLabel = metrics.find((m) => m.value === metricIdx)?.label ?? t("analytics.metricTokens");
  const [syncSeq, setSyncSeq] = useState(0);
  const [chartState, setChartState] = useState<{ data: Analytics | null; key: string }>({
    data: null,
    key: "",
  });
  const data = chartState.data;
  const [errorDetail, setErrorDetail] = useState<{
    id: number;
    status: number;
    sub: string;
    requestBody: string;
    errorBody: string;
    loading: boolean;
  } | null>(null);

  useEffect(() => {
    if (!errorDetail || !errorDetail.loading) return;
    const detailId = errorDetail.id;
    let cancelled = false;
    api
      .usageLogDetail(detailId)
      .then((res) => {
        if (cancelled) return;
        setErrorDetail((cur) =>
          cur && cur.id === detailId
            ? {
                ...cur,
                requestBody: res.requestBody || t("analytics.noRecord"),
                errorBody: res.errorBody || t("analytics.noContent"),
                loading: false,
              }
            : cur
        );
      })
      .catch((e) => {
        if (cancelled) return;
        setErrorDetail((cur) =>
          cur && cur.id === detailId
            ? {
                ...cur,
                requestBody: t("analytics.loadDetailFailed", { error: String(e) }),
                errorBody: t("analytics.loadDetailFailed", { error: String(e) }),
                loading: false,
              }
            : cur
        );
      });
    return () => {
      cancelled = true;
    };
  }, [errorDetail, t]);

  useEffect(() => {
    if (
      agentFilter !== "all" &&
      agents.length > 0 &&
      !agents.some((a) => a.id === agentFilter || a.name === agentFilter) &&
      !usageLogs.some((l) => l.agent === agentFilter)
    ) {
      setAgentFilter("all");
    }
  }, [agents, usageLogs, agentFilter]);

  useEffect(() => {
    let cancelled = false;
    api
      .analytics(agentFilter, metricIdx, range)
      .then((res) => {
        if (!cancelled) {
          setChartState({ data: res, key: `${range}-${metricIdx}-${agentFilter}` });
        }
      })
      .catch((e) => {
        if (!cancelled) toast(t("analytics.loadStatsFailed", { error: String(e) }));
      });
    return () => {
      cancelled = true;
    };
  }, [agentFilter, metricIdx, range, syncSeq, usageLogs.length, usageLogs[0]?.id, toast, t]);

  const [page, setPage] = useState(1);
  const [logItems, setLogItems] = useState<UsageLog[]>([]);
  const [logTotal, setLogTotal] = useState(0);
  const [logsLoading, setLogsLoading] = useState(false);

  useEffect(() => {
    setPage(1);
  }, [agentFilter, range]);

  useEffect(() => {
    let cancelled = false;
    setLogsLoading(true);
    api
      .logsPage(agentFilter, range, page, 20)
      .then((res) => {
        if (!cancelled) {
          setLogItems(res?.items ?? []);
          setLogTotal(res?.total ?? 0);
        }
      })
      .catch((e) => {
        if (!cancelled) toast(t("analytics.loadLogsFailed", { error: String(e) }));
      })
      .finally(() => {
        if (!cancelled) setLogsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [agentFilter, range, page, syncSeq, usageLogs.length, usageLogs[0]?.id, toast, t]);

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
      { label: t("analytics.allAgents"), value: "all" },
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
  }, [agents, usageLogs, agentIndex, iconColor, t]);

  const clearLogs = () => {
    const count = Math.max(logTotal, usageLogs.length);
    modal.confirm({
      title: t("analytics.clearConfirmTitle"),
      content: t("analytics.clearConfirmContent", { count }),
      okText: t("analytics.clearConfirmOk"),
      okButtonProps: { danger: true },
      cancelText: t("common.cancel"),
      onOk: async () => {
        const msg = await api.clearLogs();
        if (msg) toast(msg);
        setPage(1);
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
    sub: 124,
    model: 140,
    effort: 110,
    io: 110,
    cache: 118,
    speed: 84,
    ttft: 58,
    session: 180,
  });

  const baseLogColumns = [
    {
      key: "time",
      title: t("analytics.colTime"),
      dataIndex: "time",
      ellipsis: true,
      render: (_: unknown, r: UsageLog) =>
        range === "today" || !r.date
          ? r.time
          : `${String(r.date).slice(5).replace("-", "/")} ${r.time}`,
    },
    {
      key: "agent",
      title: t("analytics.colAgent"),
      dataIndex: "agent",
      ellipsis: true,
      render: (v: string) => agentIndex.get(v?.toLowerCase())?.name ?? v,
    },
    {
      key: "sub",
      title: t("analytics.colSub"),
      dataIndex: "sub",
      ellipsis: true,
      render: (v: string, r: UsageLog) => {
        if (r.status === 200) return v;
        return (
          <Flex align="center" gap={6} style={{ minWidth: 0 }}>
            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{v}</span>
            <Tag
              color={r.status >= 500 ? "error" : "warning"}
              variant="solid"
              style={{ marginInlineEnd: 0, cursor: "pointer", flexShrink: 0 }}
              onClick={() =>
                setErrorDetail({
                  id: r.id,
                  status: r.status,
                  sub: v,
                  requestBody: t("common.loading"),
                  errorBody: t("common.loading"),
                  loading: true,
                })
              }
            >
              {r.status}
            </Tag>
          </Flex>
        );
      },
    },
    { key: "model", title: t("analytics.colModel"), dataIndex: "model", ellipsis: true },
    {
      key: "effort",
      title: t("analytics.colEffort"),
      dataIndex: "effort",
      ellipsis: true,
      render: (v: string | undefined) => {
        const effort = (v ?? "").trim();
        return effort || <Text type="secondary">—</Text>;
      },
    },
    {
      key: "io",
      title: t("analytics.colIo"),
      align: "right" as const,
      ellipsis: true,
      render: (_: unknown, r: UsageLog) => `${formatCompactNumber(r.input)} / ${formatCompactNumber(r.output)}`,
    },
    {
      key: "cache",
      title: t("analytics.colCache"),
      align: "right" as const,
      ellipsis: true,
      render: (_: unknown, r: UsageLog) => <Text type="success">{formatCompactNumber(r.cache)} ({r.cachePct})</Text>,
    },
    {
      key: "speed",
      title: t("analytics.colSpeed"),
      dataIndex: "speed",
      align: "right" as const,
      render: (v: string) => v || "—",
    },
    {
      key: "ttft",
      title: t("analytics.colTtft"),
      dataIndex: "ttft",
      align: "right" as const,
      render: (v: string) => v || "—",
    },
    {
      key: "session",
      title: t("analytics.colSession"),
      dataIndex: "sessionId",
      ellipsis: true,
      render: (v: string | undefined) => {
        const id = (v ?? "").trim();
        if (!id) return <Text type="secondary">—</Text>;
        return (
          <Tooltip title={t("analytics.sessionCopyTooltip", { id })}>
            <Text
              className="ui-session-id"
              style={{ cursor: "pointer", fontFamily: "Menlo, monospace", fontSize: 12 }}
              onClick={() => {
                if (!navigator.clipboard?.writeText) {
                  toast(t("common.clipboardUnsupported"));
                  return;
                }
                void navigator.clipboard
                  .writeText(id)
                  .then(() => toast(t("analytics.sessionCopied")))
                  .catch(() => toast(t("analytics.copyFailed")));
              }}
            >
              {id}
            </Text>
          </Tooltip>
        );
      },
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
    { title: t("analytics.colName"), dataIndex: "name", ellipsis: true },
    { title: t("analytics.colRequests"), dataIndex: "requests", width: 100, align: "right" as const },
    { title: t("analytics.colTotalTokens"), dataIndex: "tokens", width: 120, align: "right" as const },
    { title: t("analytics.colCachePct"), dataIndex: "cachePct", width: 110, align: "right" as const },
    { title: t("analytics.colEstCost"), dataIndex: "cost", width: 100, align: "right" as const },
  ];

  return (
    <Flex
      vertical
      gap={16}
      style={{ flex: 1, overflow: "auto", padding: 16 }}
    >
      <Flex gap={12} align="center" wrap>
        <Segmented
          value={range}
          onChange={(v) => {
            setRange(String(v));
            setPage(1);
          }}
          options={[
            { label: t("analytics.rangeToday"), value: "today" },
            { label: t("analytics.range7d"), value: "7" },
            { label: t("analytics.range30d"), value: "30" },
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
        <Button onClick={clearLogs}>{t("analytics.clearStats")}</Button>
      </Flex>

      <Row gutter={12} key={`${range}-${agentFilter}`} className="ui-page">
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title={t("analytics.kpiTokens")}
              value={tokenStat.value}
              formatter={makeCountUpFormatter(tokenStat.prefix, tokenStat.decimals, tokenStat.suffix, countUpDuration)}
              valueStyle={{ color: "#1677ff" }}
            />
          </SurfaceCard>
        </Col>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title={t("analytics.kpiRequests")}
              value={reqStat.value}
              formatter={makeCountUpFormatter(reqStat.prefix, reqStat.decimals, reqStat.suffix, countUpDuration)}
            />
          </SurfaceCard>
        </Col>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title={t("analytics.kpiCache")}
              value={cacheStat.value}
              formatter={makeCountUpFormatter(cacheStat.prefix, cacheStat.decimals, cacheStat.suffix, countUpDuration)}
            />
          </SurfaceCard>
        </Col>
        <Col span={6}>
          <SurfaceCard>
            <Statistic
              title={t("analytics.kpiCost")}
              value={costStat.value}
              formatter={makeCountUpFormatter(costStat.prefix, costStat.decimals, costStat.suffix, countUpDuration)}
              suffix={<Text type="secondary" style={{ fontSize: 12 }}>{t("analytics.estimated")}</Text>}
            />
          </SurfaceCard>
        </Col>
      </Row>

      <SurfaceCard
        key={chartState.key || "initial"}
        className="ui-fade-in"
        title={`${currentMetricLabel} · ${range === "today" ? t("analytics.chartByHour") : t("analytics.chartByDay")}`}
        extra={
          <Segmented
            value={metricIdx}
            onChange={(v) => setMetricIdx(Number(v))}
            options={metrics.map((m) => ({ label: m.label, value: m.value }))}
          />
        }
      >
        <div style={{ height: 168, minHeight: 168 }}>
          {data && data.bars.length > 0 ? (
            <Column
              key={`${chartState.key}-${i18n.language}`}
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
              interaction={{
                tooltip: { shared: true },
                elementHighlight: { background: false },
              }}
              state={{
                active: { fill: token.colorPrimaryHover },
                inactive: { opacity: 1 },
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
                    name: currentMetricLabel,
                    value: d.hasData ? d.value : "0",
                  }),
                ],
              }}
              animate={{
                enter: {
                  type: "growInY",
                  duration: motion ? 600 : 0,
                  easing: "cubic-bezier(0.22, 1, 0.36, 1)",
                },
                update: false,
              }}
            />
          ) : (
            <Flex align="center" justify="center" style={{ height: 168 }}>
              <Text type="secondary">{t("analytics.noData")}</Text>
            </Flex>
          )}
        </div>
      </SurfaceCard>

      <SurfaceCard>
        <Tabs
          defaultActiveKey="logs"
          destroyOnHidden
          items={[
            {
              key: "logs",
              label: t("analytics.tabLogs", { count: logTotal }),
              children: (
                <div key={`${range}-${agentFilter}-${page}`} className="ui-fade-in">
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
                </div>
              ),
            },
            {
              key: "sub",
              label: t("analytics.tabBySub"),
              children: (
                <div key={`sub-${range}-${agentFilter}`} className="ui-fade-in">
                  <Table size="small" rowKey="name" dataSource={data?.bySub ?? []} columns={aggColumns} pagination={false} />
                </div>
              ),
            },
            {
              key: "model",
              label: t("analytics.tabByModel"),
              children: (
                <div key={`model-${range}-${agentFilter}`} className="ui-fade-in">
                  <Table size="small" rowKey="name" dataSource={data?.byModel ?? []} columns={aggColumns} pagination={false} />
                </div>
              ),
            },
          ]}
        />
      </SurfaceCard>

      <Modal
        open={!!errorDetail}
        title={
          errorDetail
            ? t("analytics.errorDetailTitleWithMeta", {
                sub: errorDetail.sub,
                status: errorDetail.status,
              })
            : t("analytics.errorDetailTitle")
        }
        onCancel={() => setErrorDetail(null)}
        footer={null}
        width={720}
      >
        {errorDetail && (
          <Flex vertical gap={12}>
            <div>
              <Text type="secondary" style={{ display: "block", marginBottom: 4, fontSize: 12 }}>
                {t("analytics.rawRequest")}
              </Text>
              <pre
                style={{
                  margin: 0,
                  padding: 10,
                  borderRadius: 6,
                  background: token.colorFillAlter,
                  fontFamily: "Menlo, monospace",
                  fontSize: 12,
                  whiteSpace: "pre-wrap",
                  wordBreak: "break-all",
                  maxHeight: "30vh",
                  overflow: "auto",
                }}
              >
                {errorDetail.requestBody}
              </pre>
            </div>
            <div>
              <Text type="secondary" style={{ display: "block", marginBottom: 4, fontSize: 12 }}>
                {t("analytics.rawResponse")}
              </Text>
              <pre
                style={{
                  margin: 0,
                  padding: 10,
                  borderRadius: 6,
                  background: token.colorFillAlter,
                  fontFamily: "Menlo, monospace",
                  fontSize: 12,
                  whiteSpace: "pre-wrap",
                  wordBreak: "break-all",
                  maxHeight: "30vh",
                  overflow: "auto",
                }}
              >
                {errorDetail.errorBody}
              </pre>
            </div>
          </Flex>
        )}
      </Modal>
    </Flex>
  );
}


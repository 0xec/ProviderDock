import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Checkbox,
  Empty,
  Flex,
  Input,
  Popconfirm,
  Space,
  Spin,
  Tooltip,
  Typography,
  theme,
} from "antd";
import { CloseOutlined, CloudDownloadOutlined, DeleteOutlined, SearchOutlined } from "@ant-design/icons";
import { useSnapshot, useToast } from "../store";
import { api, type SkillSearchResult } from "../api";
import { Icon } from "../components/Icon";
import { Collapsible, Pill, staggerDelay, toHex } from "../components/ui";
import { cardSurface, isDarkMode } from "../theme";

const { Text, Title } = Typography;

export default function SkillsPage() {
  const { t } = useTranslation();
  const { token } = theme.useToken();
  const offIconColor = toHex(token.colorTextSecondary, token.colorBgBase);
  const { settings, skills, skillAgents, centralSkillsDir, run, reload } = useSnapshot();
  const toast = useToast();
  const surface = cardSurface(isDarkMode(settings), !!settings.highContrast, token);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<SkillSearchResult[]>([]);
  const [searching, setSearching] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [searched, setSearched] = useState(false);

  const installedIds = useMemo(
    () => new Set(skills.flatMap((s) => [s.id.toLowerCase(), s.name.toLowerCase()])),
    [skills]
  );
  const isInstalled = (r: SkillSearchResult) =>
    installedIds.has(r.skillId.toLowerCase()) || installedIds.has(r.name.toLowerCase());

  const updatable = skills.filter((s) => s.updateAvailable).length;
  const selectedCount = results.filter((r) => !isInstalled(r) && selected.has(r.id)).length;

  const searchSeqRef = useRef(0);
  useEffect(() => {
    return () => {
      searchSeqRef.current += 1;
    };
  }, []);

  const closeSearch = () => {
    searchSeqRef.current += 1;
    setSearching(false);
    setSearched(false);
    setResults([]);
    setSelected(new Set());
  };

  const doSearch = async () => {
    if (!query.trim()) {
      closeSearch();
      return;
    }
    const reqId = ++searchSeqRef.current;
    setSearching(true);
    setSearched(true);
    setSelected(new Set());
    try {
      const r = await api.searchSkills(query.trim());
      if (reqId !== searchSeqRef.current) return;
      if (!r.ok) {
        toast(t("skills.searchFailed", { error: r.error ?? "" }));
        setResults([]);
        return;
      }
      setResults(r.results);
    } catch (e) {
      if (reqId !== searchSeqRef.current) return;
      toast(t("skills.searchFailed", { error: String(e) }));
      setResults([]);
    } finally {
      if (reqId === searchSeqRef.current) {
        setSearching(false);
      }
    }
  };

  const installSelected = async () => {
    const items = results.filter((r) => !isInstalled(r) && selected.has(r.id));
    if (items.length === 0) return;
    setInstalling(true);
    try {
      toast(await api.installSkills(items));
      setSelected(new Set());
      await reload();
    } catch (e) {
      toast(t("skills.installFailed", { error: String(e) }));
    } finally {
      setInstalling(false);
    }
  };

  const formatInstalls = (n: number) => {
    if (n >= 1000000) return t("skills.installsM", { value: (n / 1000000).toFixed(1) });
    if (n >= 1000) return t("skills.installsK", { value: (n / 1000).toFixed(1) });
    return t("skills.installs", { count: n });
  };

  return (
    <div
      style={{ flex: 1, minWidth: 0, height: "100%", overflow: "auto", padding: "16px 20px" }}
    >
      <Flex vertical gap={16}>
      <Flex align="center" gap={8}>
        <Flex vertical flex={1} gap={2}>
          <Title level={4} style={{ margin: 0, fontWeight: 600 }}>{t("skills.title")}</Title>
          <Text type="secondary" style={{ fontSize: 12 }}>
            {t("skills.subtitlePrefix")}
            <Text code style={{ fontSize: 12 }}>{centralSkillsDir}</Text>
            {t("skills.subtitleSuffix")}
          </Text>
        </Flex>
        {updatable > 0 && (
          <Button type="primary" onClick={() => run(() => api.updateAllSkills())}>
            {t("skills.updateAll", { count: updatable })}
          </Button>
        )}
        <Button onClick={() => run(() => api.checkSkillUpdates())}>{t("skills.checkUpdates")}</Button>
        <Button type={updatable === 0 ? "primary" : "default"} onClick={() => run(() => api.scanSkills())}>
          {t("skills.scanLocal")}
        </Button>
      </Flex>

      <Flex vertical>
        <Flex
          align="center"
          gap={8}
          style={{
            background: token.colorFillTertiary,
            borderRadius: 10,
            padding: "4px 4px 4px 8px",
          }}
        >
          <Input
            variant="borderless"
            allowClear
            prefix={<SearchOutlined style={{ color: token.colorTextTertiary }} />}
            placeholder={t("skills.searchPlaceholder")}
            value={query}
            onChange={(e) => {
              const v = e.target.value;
              setQuery(v);
              if (!v.trim()) closeSearch();
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") closeSearch();
            }}
            onPressEnter={doSearch}
          />
          <Button
            type="primary"
            loading={searching}
            onClick={doSearch}
            style={{ borderRadius: 7, flexShrink: 0 }}
          >
            {t("skills.searchButton")}
          </Button>
        </Flex>

        <Collapsible
          open={searched}
          style={{
            marginTop: searched ? 10 : 0,
            transition: "margin-top var(--ui-motion-base) var(--ui-motion-ease)",
          }}
        >
          <div
            style={{
              ...surface,
              padding: "12px 16px",
            }}
          >
            <Spin spinning={searching}>
              <Flex
                justify="space-between"
                align="center"
                style={{ marginBottom: 8 }}
              >
                <Text type="secondary" style={{ fontSize: 12 }}>
                  {searching ? t("skills.searching") : t("skills.resultCount", { count: results.length })}
                </Text>
                <Space size={6}>
                  {selectedCount > 0 && (
                    <Button type="primary" size="small" loading={installing} onClick={installSelected}>
                      {t("skills.installSelected", { count: selectedCount })}
                    </Button>
                  )}
                  <Button
                    type="text"
                    size="small"
                    icon={<CloseOutlined />}
                    onClick={closeSearch}
                  >
                    {t("common.close")}
                  </Button>
                </Space>
              </Flex>

              {results.length === 0 && !searching ? (
                <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("skills.noResults")} />
              ) : (
                <div
                  style={{
                    maxHeight: 320,
                    overflowY: "auto",
                    borderTop: `1px solid ${token.colorSplit}`,
                  }}
                >
                  {results.map((r, idx) => {
                    const installed = isInstalled(r);
                    const checked = selected.has(r.id);
                    return (
                      <Flex
                        key={r.id}
                        className="ui-list-item"
                        align="center"
                        justify="space-between"
                        gap={12}
                        onClick={() => {
                          if (!installed) {
                            setSelected((p) => {
                              const next = new Set(p);
                              if (next.has(r.id)) next.delete(r.id);
                              else next.add(r.id);
                              return next;
                            });
                          }
                        }}
                        style={{
                          padding: "10px 4px",
                          borderTop: idx > 0 ? `1px solid ${token.colorSplit}` : undefined,
                          cursor: installed ? "default" : "pointer",
                          ...staggerDelay(idx),
                        }}
                      >
                        <Flex align="center" gap={10} style={{ minWidth: 0, flex: 1 }}>
                          <Checkbox
                            disabled={installed}
                            checked={checked}
                            onClick={(e) => e.stopPropagation()}
                            onChange={(e) => {
                              const nextChecked = e.target.checked;
                              setSelected((prev) => {
                                const next = new Set(prev);
                                if (nextChecked) {
                                  next.add(r.id);
                                } else {
                                  next.delete(r.id);
                                }
                                return next;
                              });
                            }}
                          />
                          <Flex vertical style={{ minWidth: 0 }}>
                            <Flex align="center" gap={6} style={{ minWidth: 0 }}>
                              <Text strong ellipsis style={{ fontSize: 13 }}>
                                {r.name || r.skillId}
                              </Text>
                              {installed && (
                                <span
                                  style={{
                                    display: "inline-flex",
                                    alignItems: "center",
                                    padding: "1px 8px",
                                    borderRadius: 999,
                                    fontSize: 11,
                                    fontWeight: 500,
                                    lineHeight: "16px",
                                    flexShrink: 0,
                                    background: token.colorSuccessBg,
                                    color: token.colorSuccess,
                                  }}
                                >
                                  {t("skills.installedBadge")}
                                </span>
                              )}
                            </Flex>
                            <div
                              style={{
                                fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
                                fontSize: 11,
                                color: token.colorTextTertiary,
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                              }}
                            >
                              {r.source}
                            </div>
                          </Flex>
                        </Flex>

                        {installed ? (
                          <span
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              padding: "1px 8px",
                              borderRadius: 999,
                              fontSize: 11,
                              fontWeight: 500,
                              flexShrink: 0,
                              background: token.colorSuccessBg,
                              color: token.colorSuccess,
                            }}
                          >
                            {t("skills.installedBadge")}
                          </span>
                        ) : (
                          <Text type="secondary" style={{ fontSize: 12, flexShrink: 0 }}>
                            {formatInstalls(r.installs)}
                          </Text>
                        )}
                      </Flex>
                    );
                  })}
                </div>
              )}
            </Spin>
          </div>
        </Collapsible>
      </Flex>

      {skills.length === 0 ? (
        <div
          style={{
            ...surface,
            padding: "20px 16px",
          }}
        >
          <Flex align="center" gap={16}>
            <Flex vertical flex={1} gap={2}>
              <Text strong>{t("skills.emptyTitle")}</Text>
              <Text type="secondary" style={{ fontSize: 12 }}>
                {t("skills.emptyDesc")}
              </Text>
            </Flex>
            <Button type="primary" onClick={() => run(() => api.scanSkills())}>{t("skills.scanNow")}</Button>
          </Flex>
        </div>
      ) : (
        <div
          style={{
            ...surface,
            overflow: "hidden",
          }}
        >
          {skills.map((s, idx) => (
            <div
              key={s.id}
              className="ui-list-item"
              style={{
                padding: "14px 16px",
                borderTop: idx > 0 ? `1px solid ${token.colorSplit}` : undefined,
                ...staggerDelay(idx),
              }}
            >
              <Flex vertical gap={6}>
                <Flex align="center" justify="space-between" gap={12}>
                  <Flex align="center" gap={8} wrap style={{ minWidth: 0, flex: 1 }}>
                    <Text strong ellipsis style={{ fontSize: 14, lineHeight: "20px" }}>{s.name}</Text>
                    {s.version && (
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          padding: "1px 7px",
                          borderRadius: 999,
                          fontSize: 11,
                          fontWeight: 500,
                          lineHeight: "18px",
                          fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
                          flexShrink: 0,
                          background: token.colorFillSecondary,
                          color: token.colorTextSecondary,
                        }}
                      >
                        {/^\d+\.\d+/.test(s.version) ? `v${s.version}` : s.version}
                      </span>
                    )}
                    {s.source && !s.source.startsWith("local") && (
                      <Tooltip title={s.source} mouseEnterDelay={0.4}>
                        <span style={{ display: "inline-flex", minWidth: 0, maxWidth: "100%" }}>
                          <Pill
                            tone="accent"
                            style={{
                              fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
                              maxWidth: "100%",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              display: "inline-block",
                            }}
                          >
                            {s.source}
                          </Pill>
                        </span>
                      </Tooltip>
                    )}
                    {s.updateAvailable && (
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 4,
                          padding: "1px 8px",
                          borderRadius: 999,
                          fontSize: 11,
                          fontWeight: 600,
                          lineHeight: "18px",
                          flexShrink: 0,
                          background: token.colorPrimary,
                          color: "#ffffff",
                        }}
                      >
                        {t("skills.updateAvailable")}
                      </span>
                    )}
                  </Flex>

                  <Space size={4} style={{ flexShrink: 0 }}>
                    {s.updateAvailable && (
                      <Button
                        type="primary"
                        size="small"
                        icon={<CloudDownloadOutlined />}
                        onClick={() => run(() => api.updateSkill(s.id))}
                      >
                        {t("skills.update")}
                      </Button>
                    )}
                    <Popconfirm
                      title={t("skills.deleteConfirmTitle", { name: s.name })}
                      okText={t("common.delete")}
                      cancelText={t("common.cancel")}
                      okButtonProps={{ danger: true }}
                      onConfirm={() => run(() => api.deleteSkill(s.id))}
                    >
                      <Button type="text" size="small" danger icon={<DeleteOutlined />}>
                        {t("common.delete")}
                      </Button>
                    </Popconfirm>
                  </Space>
                </Flex>

                {s.desc && (
                  <Tooltip title={s.desc} placement="topLeft" mouseEnterDelay={0.4}>
                    <div
                      style={{
                        fontSize: 12,
                        lineHeight: "18px",
                        color: token.colorTextSecondary,
                        display: "-webkit-box",
                        WebkitLineClamp: 2,
                        WebkitBoxOrient: "vertical",
                        overflow: "hidden",
                      }}
                    >
                      {s.desc}
                    </div>
                  </Tooltip>
                )}

                <Flex align="center" gap={6} wrap style={{ marginTop: 4 }}>
                  {skillAgents.map((a) => {
                    const on = !!s.targets?.[a.id];
                    return (
                      <Tooltip
                        key={a.id}
                        title={on ? t("skills.syncedTooltip", { name: a.name }) : t("skills.unsyncedTooltip", { name: a.name })}
                        mouseEnterDelay={0.15}
                      >
                        <button
                          type="button"
                          aria-label={a.name}
                          className="ui-toggle-chip"
                          onClick={() => run(() => api.toggleSkillTarget(s.id, a.id))}
                          style={{
                            display: "inline-flex",
                            alignItems: "center",
                            justifyContent: "center",
                            width: 30,
                            height: 30,
                            padding: 0,
                            borderRadius: 7,
                            border: "none",
                            cursor: "pointer",
                            background: on ? token.colorPrimary : token.colorFillTertiary,
                            opacity: on ? 1 : 0.7,
                          }}
                        >
                          <Icon
                            name={a.id}
                            glyph={a.name.slice(0, 1)}
                            color={on ? "#ffffff" : offIconColor}
                            size={16}
                          />
                        </button>
                      </Tooltip>
                    );
                  })}
                </Flex>
              </Flex>
            </div>
          ))}
        </div>
      )}
      </Flex>
    </div>
  );
}


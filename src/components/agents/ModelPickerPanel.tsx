import { useEffect, useMemo, useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { Button, Empty, Flex, Input, Tooltip, Typography, theme as antdTheme } from "antd";
import { CheckOutlined, ControlOutlined, PlusOutlined, SearchOutlined } from "@ant-design/icons";
import type { BindingKey, ModelSpec, Subscription } from "../../api";
import { useSnapshot } from "../../store";
import { CARD_DARK_BORDER, CARD_LIGHT_BORDER, cardSurface, isDarkMode } from "../../theme";
import { renderHighlightedText } from "./highlight";
import { formatContextLimit, getModelCapabilityTags } from "./modelMeta";

const { Text } = Typography;

export interface ModelPickerPanelProps {
  agentId: string;
  subscriptions: Subscription[];
  bindingIndexMap: Map<BindingKey, number>;
  onToggleModel: (subId: string, modelId: string) => void;
  onToggleAllForSub: (subId: string) => void;
  onOpenPool: () => void;
}

export function ModelPickerPanel({
  agentId,
  subscriptions,
  bindingIndexMap,
  onToggleModel,
  onToggleAllForSub,
  onOpenPool,
}: ModelPickerPanelProps) {
  const { t } = useTranslation();
  const { settings } = useSnapshot();
  const { token } = antdTheme.useToken();
  const dark = isDarkMode(settings);
  const borderColor = dark ? CARD_DARK_BORDER : CARD_LIGHT_BORDER;
  const groupHeaderBg = dark ? "rgba(255, 255, 255, 0.03)" : "rgba(0, 0, 0, 0.025)";
  const [search, setSearch] = useState("");
  const [subFilter, setSubFilter] = useState<string>("__all__");

  useEffect(() => {
    setSearch("");
    setSubFilter("__all__");
  }, [agentId]);

  useEffect(() => {
    if (subFilter !== "__all__" && !subscriptions.some((s) => s.id === subFilter)) {
      setSubFilter("__all__");
    }
  }, [subFilter, subscriptions]);

  const trimmedSearch = search.trim();
  const isSearching = trimmedSearch.length > 0;
  const highlightStyle: CSSProperties = {
    backgroundColor: dark ? "rgba(250, 173, 20, 0.32)" : "#ffe58f",
    color: "inherit",
    padding: "0 2px",
    borderRadius: 3,
  };

  const groups = useMemo(() => {
    const q = trimmedSearch.toLowerCase();
    return subscriptions
      .filter((s) => subFilter === "__all__" || s.id === subFilter)
      .map((sub) => {
        const subNameMatch = isSearching && sub.name.toLowerCase().includes(q);
        const visibleModels = isSearching && !subNameMatch
          ? sub.models.filter((m) => {
              const display = (m.displayName || m.id).toLowerCase();
              return display.includes(q) || m.id.toLowerCase().includes(q);
            })
          : sub.models;
        const boundCount = sub.models.reduce(
          (acc, m) => (bindingIndexMap.has(`${sub.id}::${m.id}`) ? acc + 1 : acc),
          0
        );
        return {
          sub,
          visibleModels,
          boundCount,
          totalCount: sub.models.length,
        };
      })
      .filter((g) => !isSearching || g.visibleModels.length > 0);
  }, [subscriptions, subFilter, isSearching, trimmedSearch, bindingIndexMap]);

  const renderModelRow = (sub: Subscription, model: ModelSpec, isLast: boolean) => {
    const key: BindingKey = `${sub.id}::${model.id}`;
    const orderIdx = bindingIndexMap.get(key);
    const selected = orderIdx !== undefined;
    const displayLabel = model.displayName || model.id;
    const ctxText = formatContextLimit(model.contextLimitK);
    const capTags = getModelCapabilityTags(model, t);
    const hasCustomName = Boolean(model.displayName && model.displayName !== model.id);

    return (
      <div
        key={model.id}
        className="agents-picker-row"
        style={{
          borderBottom: isLast ? "none" : `1px solid ${borderColor}`,
          background: selected
            ? dark
              ? "rgba(255, 255, 255, 0.015)"
              : "rgba(0, 0, 0, 0.008)"
            : "transparent",
        }}
      >
        <Flex align="center" justify="space-between" gap={12} style={{ width: "100%", minWidth: 0 }}>
          <Flex vertical gap={4} style={{ flex: 1, minWidth: 0 }}>
            <Flex align="baseline" gap={6} style={{ minWidth: 0 }}>
              <Tooltip title={hasCustomName ? t("agents.modelIdTooltip", { id: model.id }) : undefined}>
                <Text
                  strong
                  ellipsis
                  style={{
                    fontSize: 13,
                    lineHeight: "18px",
                    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                    fontWeight: 600,
                    minWidth: 0,
                  }}
                >
                  {isSearching
                    ? renderHighlightedText(displayLabel, trimmedSearch, highlightStyle)
                    : displayLabel}
                </Text>
              </Tooltip>
              {ctxText && (
                <Text
                  type="secondary"
                  style={{ fontSize: 11, lineHeight: "16px", flexShrink: 0 }}
                >
                  {ctxText}
                </Text>
              )}
            </Flex>
            {capTags.length > 0 && (
              <Flex gap={4} wrap>
                {capTags.map((tag) => {
                  const chip = (
                    <span
                      key={tag.label}
                      style={{
                        fontSize: 11,
                        lineHeight: "18px",
                        padding: "0 6px",
                        borderRadius: 4,
                        background: token.colorFillTertiary,
                        color: token.colorTextSecondary,
                        whiteSpace: "nowrap",
                      }}
                    >
                      {tag.label}
                    </span>
                  );
                  return tag.tooltip ? (
                    <Tooltip key={tag.label} title={tag.tooltip}>
                      {chip}
                    </Tooltip>
                  ) : (
                    chip
                  );
                })}
              </Flex>
            )}
          </Flex>

          <button
            type="button"
            onClick={() => onToggleModel(sub.id, model.id)}
            className={selected ? "agents-picker-btn agents-picker-btn-selected" : "agents-picker-btn"}
            style={{
              background: selected ? token.colorPrimary : "transparent",
              borderColor: selected ? token.colorPrimary : token.colorBorder,
              color: selected ? "#FFFFFF" : token.colorTextSecondary,
            }}
            aria-label={
              selected
                ? t("agents.picker.removeAria", { name: displayLabel })
                : t("agents.picker.addAria", { name: displayLabel })
            }
          >
            {selected ? (
              <>
                <CheckOutlined style={{ fontSize: 10 }} />
                <span>{t("agents.picker.orderBadge", { order: orderIdx + 1 })}</span>
              </>
            ) : (
              <>
                <PlusOutlined style={{ fontSize: 10 }} />
                <span>{t("agents.picker.add")}</span>
              </>
            )}
          </button>
        </Flex>
      </div>
    );
  };

  return (
    <div
      className="agents-panel"
      style={{
        ...cardSurface(dark, !!settings.highContrast, token),
        overflow: "hidden",
      }}
    >
      {/* Header + search + subscription chips */}
      <Flex
        vertical
        gap={10}
        style={{
          padding: "14px 16px 12px",
          borderBottom: `1px solid ${borderColor}`,
          flexShrink: 0,
        }}
      >
        <Flex align="flex-start" justify="space-between" gap={12}>
          <Flex vertical gap={2} style={{ minWidth: 0 }}>
            <Text strong style={{ fontSize: 14, lineHeight: "20px" }}>
              {t("agents.picker.title")}
            </Text>
            <Text type="secondary" style={{ fontSize: 12, lineHeight: "17px" }}>
              {t("agents.picker.subtitle")}
            </Text>
          </Flex>
          <Button
            type="text"
            size="small"
            icon={<ControlOutlined />}
            onClick={onOpenPool}
            style={{
              color: token.colorTextSecondary,
              fontSize: 12,
              flexShrink: 0,
              paddingInline: 6,
            }}
          >
            {t("agents.picker.managePool")}
          </Button>
        </Flex>

        {subscriptions.length > 0 && (
          <>
            <Input
              allowClear
              prefix={<SearchOutlined style={{ color: token.colorTextTertiary }} />}
              placeholder={t("agents.picker.searchPlaceholder")}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              style={{ borderRadius: 8 }}
            />
            <Flex gap={6} wrap>
              <button
                type="button"
                className="agents-filter-chip"
                onClick={() => setSubFilter("__all__")}
                style={{
                  background: subFilter === "__all__" ? token.colorPrimary : "transparent",
                  borderColor: subFilter === "__all__" ? token.colorPrimary : token.colorBorderSecondary,
                  color: subFilter === "__all__" ? "#FFFFFF" : token.colorTextSecondary,
                }}
              >
                {t("agents.picker.allSubs")}
              </button>
              {subscriptions.map((s) => {
                const active = subFilter === s.id;
                return (
                  <button
                    key={s.id}
                    type="button"
                    className="agents-filter-chip"
                    onClick={() => setSubFilter(active ? "__all__" : s.id)}
                    style={{
                      background: active ? token.colorPrimary : "transparent",
                      borderColor: active ? token.colorPrimary : token.colorBorderSecondary,
                      color: active ? "#FFFFFF" : token.colorTextSecondary,
                    }}
                  >
                    {s.name}
                  </button>
                );
              })}
            </Flex>
          </>
        )}
      </Flex>

      {/* Scrollable grouped model list */}
      <div style={{ flex: 1, minHeight: 0, overflowY: "auto" }}>
        {subscriptions.length === 0 ? (
          <Flex vertical align="center" justify="center" gap={12} style={{ height: "100%", padding: 24 }}>
            <Empty
              image={Empty.PRESENTED_IMAGE_SIMPLE}
              description={t("agents.picker.emptySubs")}
            />
            <Button type="primary" onClick={onOpenPool}>
              {t("agents.picker.goToPool")}
            </Button>
          </Flex>
        ) : groups.length === 0 ? (
          <Flex align="center" justify="center" style={{ height: "100%", padding: 24 }}>
            <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("agents.picker.noMatches")} />
          </Flex>
        ) : (
          groups.map(({ sub, visibleModels, boundCount, totalCount }, groupIdx) => {
            const allSelected = totalCount > 0 && boundCount >= totalCount;
            return (
              <div
                key={sub.id}
                style={{
                  borderTop: groupIdx === 0 ? "none" : `1px solid ${borderColor}`,
                }}
              >
                <Flex
                  align="center"
                  justify="space-between"
                  gap={8}
                  style={{
                    padding: "7px 16px",
                    background: groupHeaderBg,
                    borderBottom: `1px solid ${borderColor}`,
                  }}
                >
                  <Flex align="center" gap={8} style={{ minWidth: 0 }}>
                    <Text strong ellipsis style={{ fontSize: 12 }}>
                      {isSearching
                        ? renderHighlightedText(sub.name, trimmedSearch, highlightStyle)
                        : sub.name}
                    </Text>
                    <Text
                      type="secondary"
                      style={{
                        fontSize: 11,
                        fontVariantNumeric: "tabular-nums",
                        flexShrink: 0,
                      }}
                    >
                      {boundCount}/{totalCount}
                    </Text>
                  </Flex>
                  {totalCount > 0 && !isSearching && (
                    <Button
                      type="link"
                      size="small"
                      onClick={() => onToggleAllForSub(sub.id)}
                      style={{
                        height: 20,
                        paddingInline: 4,
                        fontSize: 12,
                        color: allSelected ? token.colorTextSecondary : token.colorPrimary,
                      }}
                    >
                      {allSelected ? t("agents.picker.removeAll") : t("agents.picker.addAll")}
                    </Button>
                  )}
                </Flex>

                {visibleModels.length === 0 ? (
                  <div style={{ padding: "10px 16px" }}>
                    <Text type="secondary" style={{ fontSize: 12 }}>
                      {t("agents.picker.noModels")}
                    </Text>
                  </div>
                ) : (
                  visibleModels.map((model, idx) =>
                    renderModelRow(sub, model, idx === visibleModels.length - 1)
                  )
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

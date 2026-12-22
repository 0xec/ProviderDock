import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Empty, Flex, Tooltip, Typography, theme as antdTheme } from "antd";
import {
  ArrowDownOutlined,
  ArrowUpOutlined,
  CloseOutlined,
  HolderOutlined,
  StarFilled,
  StarOutlined,
} from "@ant-design/icons";
import type { Binding } from "../../api";
import { useSnapshot } from "../../store";
import { CARD_DARK_BORDER, CARD_LIGHT_BORDER, cardSurface, isDarkMode } from "../../theme";

const { Text } = Typography;

export interface CallOrderPanelProps {
  agentId: string;
  enabled: boolean;
  routeMode: string;
  bindings: Binding[];
  onMove: (fromIndex: number, toIndex: number) => void;
  onSetDefault: (subId: string, modelId: string) => void;
  onRemove: (subId: string, modelId: string) => void;
}

export function CallOrderPanel({
  agentId,
  enabled,
  routeMode,
  bindings,
  onMove,
  onSetDefault,
  onRemove,
}: CallOrderPanelProps) {
  const { t } = useTranslation();
  const { settings } = useSnapshot();
  const { token } = antdTheme.useToken();
  const dark = isDarkMode(settings);
  const borderColor = dark ? CARD_DARK_BORDER : CARD_LIGHT_BORDER;

  // Enabled-model ordering is the gateway's routing priority, so rows are
  // reorderable by drag without pulling in an external DnD dependency.
  const dragFrom = useRef(-1);
  const dragOver = useRef(-1);
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  const dragCleanup = useRef<(() => void) | null>(null);
  const [draggingIdx, setDraggingIdx] = useState(-1);
  const [dragOverIdx, setDragOverIdx] = useState(-1);

  useEffect(() => () => dragCleanup.current?.(), []);
  useEffect(() => {
    dragCleanup.current?.();
    rowRefs.current = [];
  }, [agentId]);

  const defaultBinding = bindings.find((b) => b.isDefault) ?? null;
  const subtitle = !enabled
    ? t("agents.order.subtitleDisabled")
    : routeMode === "proxy"
    ? t("agents.order.subtitleProxy")
    : t("agents.order.subtitleDirect");

  const defaultBadgeStyle = dark
    ? { background: "rgba(250, 173, 20, 0.16)", color: "#FBBF24" }
    : { background: "rgba(245, 158, 11, 0.14)", color: "#B45309" };

  return (
    <div
      className="agents-panel"
      style={{
        ...cardSurface(dark, !!settings.highContrast, token),
        overflow: "hidden",
      }}
    >
      {/* Header */}
      <Flex
        vertical
        gap={4}
        style={{
          padding: "14px 16px 12px",
          borderBottom: `1px solid ${borderColor}`,
          flexShrink: 0,
        }}
      >
        <Flex align="center" justify="space-between" gap={8}>
          <Flex align="center" gap={8} style={{ minWidth: 0 }}>
            <Text strong style={{ fontSize: 14, lineHeight: "20px" }}>
              {t("agents.order.title")}
            </Text>
            <span
              style={{
                fontSize: 11,
                fontWeight: 600,
                lineHeight: "18px",
                padding: "0 7px",
                borderRadius: 999,
                fontVariantNumeric: "tabular-nums",
                background: bindings.length > 0 ? token.colorPrimaryBg : token.colorFillSecondary,
                color: bindings.length > 0 ? token.colorPrimary : token.colorTextSecondary,
              }}
            >
              {bindings.length}
            </span>
          </Flex>
          <Text type="secondary" style={{ fontSize: 11, whiteSpace: "nowrap", flexShrink: 0 }}>
            {t("agents.order.legend")}
          </Text>
        </Flex>
        <Text type="secondary" style={{ fontSize: 12, lineHeight: "17px" }}>
          {subtitle}
        </Text>
      </Flex>

      {/* Scrollable reorderable queue */}
      <div style={{ flex: 1, minHeight: 0, overflowY: "auto" }}>
        {bindings.length === 0 ? (
          <Flex align="center" justify="center" style={{ height: "100%", padding: 24 }}>
            <Empty
              image={Empty.PRESENTED_IMAGE_SIMPLE}
              description={t("agents.order.empty")}
            />
          </Flex>
        ) : (
          bindings.map((b, index) => {
            const isDragging = draggingIdx === index;
            const showTopLine = draggingIdx >= 0 && dragOverIdx === index && draggingIdx > index;
            const showBottomLine = draggingIdx >= 0 && dragOverIdx === index && draggingIdx < index;
            const modelLabel = b.modelDisplayName || b.modelId;
            const hasCustomName = Boolean(b.modelDisplayName && b.modelDisplayName !== b.modelId);
            const canDrag = bindings.length >= 2;

            return (
              <div
                key={`${b.subId}::${b.modelId}`}
                ref={(el) => {
                  rowRefs.current[index] = el;
                }}
                onMouseDown={(e) => {
                  if (e.button !== 0 || !canDrag) return;
                  if ((e.target as HTMLElement).closest("button, a, input, [role='button']")) return;
                  e.preventDefault();
                  const startY = e.clientY;
                  let active = false;
                  dragCleanup.current?.();

                  const findTargetIndex = (clientY: number) => {
                    const count = bindings.length;
                    for (let i = 0; i < count; i++) {
                      const el = rowRefs.current[i];
                      if (!el) continue;
                      const rect = el.getBoundingClientRect();
                      if (clientY <= rect.bottom) {
                        return i;
                      }
                    }
                    return count - 1;
                  };

                  const onMoveEvent = (ev: MouseEvent) => {
                    if (!active) {
                      if (Math.abs(ev.clientY - startY) <= 4) return;
                      active = true;
                      dragFrom.current = index;
                      dragOver.current = index;
                      setDraggingIdx(index);
                      setDragOverIdx(index);
                    }
                    const nextIdx = findTargetIndex(ev.clientY);
                    if (dragOver.current !== nextIdx) {
                      dragOver.current = nextIdx;
                      setDragOverIdx(nextIdx);
                    }
                  };

                  const teardown = (commit: boolean) => {
                    window.removeEventListener("mousemove", onMoveEvent);
                    window.removeEventListener("mouseup", onUp);
                    dragCleanup.current = null;
                    if (active) {
                      const from = dragFrom.current;
                      const to = dragOver.current;
                      setDraggingIdx(-1);
                      setDragOverIdx(-1);
                      dragFrom.current = -1;
                      dragOver.current = -1;
                      if (commit && from >= 0 && to >= 0 && from !== to) {
                        onMove(from, to);
                      }
                    }
                  };
                  const onUp = () => teardown(true);

                  dragCleanup.current = () => teardown(false);
                  window.addEventListener("mousemove", onMoveEvent);
                  window.addEventListener("mouseup", onUp);
                }}
                className="agents-order-row"
                style={{
                  cursor: !canDrag ? "default" : draggingIdx >= 0 ? "grabbing" : "grab",
                  userSelect: "none",
                  WebkitUserSelect: "none",
                  opacity: isDragging ? 0.45 : 1,
                  borderBottom: index === bindings.length - 1 ? "none" : `1px solid ${borderColor}`,
                  boxShadow: showTopLine
                    ? `inset 0 2px 0 0 ${token.colorPrimary}`
                    : showBottomLine
                    ? `inset 0 -2px 0 0 ${token.colorPrimary}`
                    : undefined,
                }}
              >
                <Flex align="center" gap={8} style={{ width: "100%", minWidth: 0 }}>
                  <HolderOutlined
                    style={{
                      color: canDrag ? token.colorTextQuaternary : "transparent",
                      fontSize: 12,
                      flexShrink: 0,
                    }}
                  />
                  <Text
                    type="secondary"
                    style={{
                      fontSize: 11,
                      fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                      fontVariantNumeric: "tabular-nums",
                      minWidth: 26,
                      flexShrink: 0,
                    }}
                  >
                    #{index + 1}
                  </Text>
                  <Flex vertical style={{ flex: 1, minWidth: 0 }}>
                    <Flex align="center" gap={6} style={{ minWidth: 0 }}>
                      <Tooltip title={hasCustomName ? t("agents.modelIdTooltip", { id: b.modelId }) : undefined}>
                        <Text
                          ellipsis
                          style={{
                            fontSize: 12.5,
                            lineHeight: "17px",
                            fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                            fontWeight: b.isDefault ? 600 : 500,
                            minWidth: 0,
                          }}
                        >
                          {modelLabel}
                        </Text>
                      </Tooltip>
                      {b.isDefault && (
                        <span
                          style={{
                            fontSize: 10,
                            fontWeight: 600,
                            lineHeight: "16px",
                            padding: "0 5px",
                            borderRadius: 4,
                            flexShrink: 0,
                            ...defaultBadgeStyle,
                          }}
                        >
                          {t("agents.order.defaultBadge")}
                        </span>
                      )}
                    </Flex>
                    <Text
                      type="secondary"
                      ellipsis
                      style={{ fontSize: 11, lineHeight: "15px" }}
                    >
                      {b.subName}
                    </Text>
                  </Flex>

                  <Flex align="center" gap={1} style={{ flexShrink: 0 }}>
                    <Tooltip title={b.isDefault ? t("agents.order.defaultModel") : t("agents.order.setDefault")}>
                      <Button
                        type="text"
                        size="small"
                        className="agents-order-action"
                        icon={
                          b.isDefault ? (
                            <StarFilled style={{ color: "#faad14", fontSize: 12 }} />
                          ) : (
                            <StarOutlined style={{ fontSize: 12, color: token.colorTextTertiary }} />
                          )
                        }
                        onClick={() => onSetDefault(b.subId, b.modelId)}
                      />
                    </Tooltip>
                    <Tooltip title={t("common.moveUp")}>
                      <Button
                        type="text"
                        size="small"
                        className="agents-order-action"
                        disabled={index === 0}
                        icon={<ArrowUpOutlined style={{ fontSize: 11 }} />}
                        onClick={() => onMove(index, index - 1)}
                      />
                    </Tooltip>
                    <Tooltip title={t("common.moveDown")}>
                      <Button
                        type="text"
                        size="small"
                        className="agents-order-action"
                        disabled={index === bindings.length - 1}
                        icon={<ArrowDownOutlined style={{ fontSize: 11 }} />}
                        onClick={() => onMove(index, index + 1)}
                      />
                    </Tooltip>
                    <Tooltip title={t("common.remove")}>
                      <Button
                        type="text"
                        size="small"
                        danger
                        className="agents-order-action"
                        icon={<CloseOutlined style={{ fontSize: 11 }} />}
                        onClick={() => onRemove(b.subId, b.modelId)}
                      />
                    </Tooltip>
                  </Flex>
                </Flex>
              </div>
            );
          })
        )}
      </div>

      {/* Footer: current default entry model */}
      <Flex
        align="center"
        justify="space-between"
        gap={10}
        style={{
          padding: "10px 16px",
          borderTop: `1px solid ${borderColor}`,
          background: dark ? "rgba(255, 255, 255, 0.02)" : "rgba(0, 0, 0, 0.015)",
          flexShrink: 0,
        }}
      >
        <Text type="secondary" style={{ fontSize: 11, flexShrink: 0 }}>
          {t("agents.order.defaultEntry")}
        </Text>
        {defaultBinding ? (
          <Tooltip
            title={`${defaultBinding.subName} / ${defaultBinding.modelDisplayName || defaultBinding.modelId}`}
          >
            <Text
              ellipsis
              style={{
                fontSize: 11.5,
                fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                minWidth: 0,
              }}
            >
              {defaultBinding.subName} / {defaultBinding.modelDisplayName || defaultBinding.modelId}
            </Text>
          </Tooltip>
        ) : (
          <Text type="secondary" style={{ fontSize: 11.5 }}>
            {t("agents.order.unset")}
          </Text>
        )}
      </Flex>
    </div>
  );
}
